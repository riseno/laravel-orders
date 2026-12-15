use std::future::{Future, IntoFuture};
use std::pin::Pin;

use laravel::db::{self, Json, col, values};
use laravel::model::create;
use laravel::time::ExactDuration;
use laravel_currency::Money;

use super::clock;
use super::numbers::Numbers;
use super::order::ATTEMPTS;
use crate::events::outbox;
use crate::integrations::organization::current_organization;
use crate::service_provider::MOST_PAY_MINUTES;
use crate::{
    Error, FulfilmentStatus, NewOrder, Order, OrderAction, OrderHistory, OrderLine, OrderPlaced,
    OrdersConfig, PaymentStatus,
};

impl Order {
    /// Places an order from `order`: the app's own [`NewOrder`], or, with the `cart` feature,
    /// laravel-cart's `Checkout`. The order, its lines, its number, its history and
    /// [`OrderPlaced`] are written in one transaction, so it's placed whole or not at all. It
    /// waits `ORDERS_PAY_WITHIN_MINUTES` for payment, unless it's told otherwise.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// let order = Order::place(
    ///     NewOrder::new().customer(42).line(NewLine::new("Shirt", Money::of("19.00", "USD")?).quantity(2)),
    /// )
    /// .await?;
    /// assert_eq!(order.total, Money::of("38.00", "USD")?);
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] for an order without lines or a line out of range, or a second order
    /// from one cart, [`Error::Money`] for lines in two currencies, and [`Error::Config`]
    /// without the provider, for a number another order has, or for a checkout with a discount
    /// or shipping that laravel-orders' features leave out. From a checkout, also the siblings':
    /// laravel-inventory's when a hold has expired, and laravel-shipping-calculator's when the
    /// chosen option's price has changed or it's gone.
    pub fn place(order: impl Into<NewOrder>) -> PendingPlace {
        PendingPlace {
            order: order.into(),
            pay_within: None,
        }
    }
}

/// An order being placed, when it's awaited: to the [`Order`]. [`Order::place`] starts one.
#[derive(Debug)]
#[must_use = "an order isn't placed until it's awaited"]
pub struct PendingPlace {
    order: NewOrder,
    pay_within: Option<ExactDuration>,
}

impl PendingPlace {
    /// Waits `time` for payment, in place of `ORDERS_PAY_WITHIN_MINUTES`: under 30 days, and
    /// zero never expires.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # async fn example(order: NewOrder) -> laravel::Result<()> {
    /// let order = Order::place(order).pay_within(2.hours()).await?;
    /// # Ok(()) }
    /// ```
    pub fn pay_within(mut self, time: impl Into<ExactDuration>) -> Self {
        self.pay_within = Some(time.into());
        self
    }

    /// Waits for payment as long as it takes: the order never expires.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # async fn example(order: NewOrder) -> laravel::Result<()> {
    /// let order = Order::place(order).never_expires().await?;
    /// assert!(order.expires_at.is_none());
    /// # Ok(()) }
    /// ```
    pub fn never_expires(self) -> Self {
        self.pay_within(ExactDuration::default())
    }

    async fn place(self) -> laravel::Result<Order> {
        let Self { order, pay_within } = self;
        // First, as the config is the provider's too.
        let numbers = Numbers::resolve().await?;
        #[cfg(feature = "cart")]
        crate::integrations::cart::check(&order)?;
        // Before the totals, which are the confirmed price's. In the cart's checkout, so an
        // option that's gone or repriced rolls it back.
        #[cfg(all(feature = "cart", feature = "shipping"))]
        let order = crate::integrations::shipping::confirm(order).await?;
        let totals = order.totals()?;
        let pay_within = pay_within.unwrap_or_else(|| OrdersConfig::current().pay_within);
        let seconds = pay_within.as_millis().div_ceil(1000);
        if seconds > u128::from(MOST_PAY_MINUTES * 60) {
            return Err(Error::invalid(
                "This order can't wait that long for payment.",
                format!("Order::place(..).pay_within({pay_within}) is 30 days or more: give less, or .never_expires()"),
            )
            .into());
        }
        let seconds = i64::try_from(seconds)?;
        db::transaction_with_attempts(ATTEMPTS, async move |_| {
            let organization_id = current_organization();
            let currency = totals.total.currency;
            let placed = create!(Order {
                organization_id,
                // Unique until the number is taken, last, so its counter is locked for as
                // little as can be.
                number: outbox::id(),
                cart_id: order.cart_id,
                customer_id: order.customer_id.as_deref(),
                email: order.email.as_deref(),
                currency,
                shipping_address: order.ship_to.clone().map(Json),
                billing_address: order.bill_to.clone().map(Json),
                shipping_method: order.shipping.clone().map(Json),
                subtotal: totals.subtotal,
                discount: totals.discount,
                shipping: totals.shipping,
                total: totals.total,
                paid: Money::zero(currency)?,
                refunded: Money::zero(currency)?,
                payment_status: PaymentStatus::Pending,
                fulfilment_status: FulfilmentStatus::Unfulfilled,
                paid_at: None,
                fulfilled_at: None,
                refunded_at: None,
                cancelled_at: None,
                expired_at: None,
                expires_at: None,
                cancel_reason: None,
            })
            .await
            .map_err(|error| match order.cart_id {
                Some(cart) if db::is_unique_violation(&error) => Error::invalid(
                    "This cart has already been ordered.",
                    format!("Order::place(checkout) was called twice for cart {cart}: a cart becomes one order, so place it once per checkout"),
                )
                .into(),
                _ => error,
            })?;
            for (line, total) in order.lines.iter().zip(&totals.lines) {
                let (buyable_type, buyable_id) = line.buyable.clone().unzip();
                create!(OrderLine {
                    order_id: placed.id,
                    organization_id,
                    buyable_type,
                    buyable_id,
                    sku: line.sku.as_deref(),
                    title: &line.title,
                    options: Json(line.options.clone()),
                    quantity: line.quantity,
                    unit_price: line.unit_price,
                    discount: line.discount.unwrap_or(Money::zero(currency)?),
                    total: *total,
                    fulfilled_quantity: 0,
                    refunded_quantity: 0,
                    restocked_quantity: 0,
                })
                .await?;
            }
            if seconds > 0 {
                db::table("orders")
                    .filter(col("id").eq(placed.id) & col("organization_id").eq(organization_id))
                    .update(values! { expires_at: clock::later(seconds)? })
                    .await?;
            }
            #[cfg(all(feature = "cart", any(feature = "inventory", feature = "discount")))]
            if let Some(checkout) = &order.checkout {
                crate::integrations::cart::hand_over(checkout, &placed, seconds).await?;
            }
            let number = numbers.assign(placed.id, organization_id).await?;
            let mut placed = Order::query()
                .filter(Order::id.eq(placed.id) & Order::organization_id.eq(organization_id))
                .first()
                .await?
                .ok_or(Error::NotFound)?;
            placed.load_lines().await?;
            OrderHistory::record(&placed, OrderAction::Placed, None).await?;
            outbox::record(&OrderPlaced {
                id: outbox::id(),
                order_id: placed.id,
                organization_id,
                number,
                total: placed.total,
            })
            .await?;
            Ok(placed)
        })
        .await
    }
}

impl IntoFuture for PendingPlace {
    type Output = laravel::Result<Order>;
    type IntoFuture = Pin<Box<dyn Future<Output = Self::Output> + Send>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.place())
    }
}
