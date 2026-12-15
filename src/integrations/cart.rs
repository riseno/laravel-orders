//! laravel-cart's checkout as an order: its lines and customer, and, in placing's transaction,
//! the cart's stock holds and discount codes taken over by the order.

use laravel::db::{self, col};
use laravel_cart::Checkout;

#[cfg(any(feature = "inventory", feature = "discount"))]
use crate::Order;
use crate::models::is_email;
use crate::{Error, NewLine, NewOrder};

impl From<Checkout> for NewOrder {
    /// The order `checkout` becomes: a line per cart line, with its title, SKU, options, unit
    /// price, quantity and buyable, for the cart's customer. With `discount`, each line carries
    /// what the codes took off it, so the order comes to the checkout's total; with `shipping`,
    /// it ships to the cart's address by the option the customer chose. Placing it takes over
    /// the cart's holds and codes, and confirms the option.
    ///
    /// ```no_run
    /// use laravel_cart::{Cart, Checkout};
    /// use laravel_orders::{NewOrder, Order};
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// let mut cart = Cart::for_user(42).await?;
    /// let order = cart
    ///     .checkout(async |checkout: Checkout| {
    ///         Order::place(NewOrder::from(checkout).email("ada@example.com")).await
    ///     })
    ///     .await?;
    /// # Ok(()) }
    /// ```
    fn from(checkout: Checkout) -> Self {
        let cart = &checkout.cart;
        let mut order = Self {
            cart_id: Some(cart.id),
            customer_id: cart.user_id.clone(),
            lines: cart
                .lines
                .iter()
                .map(|line| NewLine {
                    title: line.title.clone(),
                    unit_price: line.unit_price,
                    quantity: line.quantity,
                    sku: Some(line.sku.clone()),
                    buyable: Some((line.buyable_type.clone(), line.buyable_id.clone())),
                    options: line.options.0.clone(),
                    discount: None,
                })
                .collect(),
            ..Self::default()
        };
        // The pricing has a line per cart line, in the cart's order.
        #[cfg(feature = "discount")]
        for (line, priced) in order.lines.iter_mut().zip(&checkout.pricing.lines) {
            line.discount = Some(priced.discount);
        }
        #[cfg(feature = "shipping")]
        {
            order.ship_to = checkout
                .shipment
                .as_ref()
                .map(|shipment| super::shipping::address(&shipment.destination));
            order.shipping = checkout.shipping.clone().map(super::shipping::method);
        }
        order.checkout = Some(checkout);
        order
    }
}

/// [`Error::Config`] when `order`'s checkout priced what the order can't carry: a discount
/// without laravel-orders' `discount` feature, or shipping without its `shipping`. Cargo turns
/// laravel-cart's features on with laravel-orders', never the other way, so an app can turn on
/// laravel-cart's alone, and the order would charge more than the cart said.
pub(crate) fn check(order: &NewOrder) -> Result<(), Error> {
    let Some(checkout) = &order.checkout else {
        return Ok(());
    };
    for (feature, missed) in [
        (
            "discount",
            !checkout.totals.discount.is_zero()
                && order.lines.iter().all(|line| line.discount.is_none()),
        ),
        (
            "shipping",
            checkout.totals.shipping.is_some() && order.shipping.is_none(),
        ),
    ] {
        if missed {
            return Err(Error::config(
                &format!("laravel-orders' feature {feature:?}"),
                format!(
                    "is off while laravel-cart's is on, so the order would miss the cart's {feature}: enable laravel-orders feature {feature:?} in Cargo.toml, as in laravel-orders = {{ version = \"0.1\", features = [\"cart\", {feature:?}] }}"
                ),
            ));
        }
    }
    Ok(())
}

/// `order`, given no email, with its checkout's customer's: the `email` of the cart's user in
/// the app's `users` table, as Laravel's are, when it's an address. Read in a savepoint, so an
/// app whose users are elsewhere checks out with no email, or gives one with `.email(..)`.
pub(crate) async fn with_email(mut order: NewOrder) -> NewOrder {
    let user = order
        .checkout
        .as_ref()
        .and_then(|checkout| checkout.cart.user_id.clone());
    if let (None, Some(user)) = (&order.email, user) {
        let email = db::transaction(async move |_| {
            // Laravel's ids are numbers; another app's may be text.
            let user = match user.parse::<i64>() {
                Ok(id) => col("id").eq(id),
                Err(_) => col("id").eq(user),
            };
            db::table("users")
                .filter(user)
                .value::<Option<String>>("email")
                .await
        })
        .await;
        order.email = email
            .ok()
            .flatten()
            .flatten()
            .filter(|email| is_email(email));
    }
    order
}

/// Hands `checkout`'s holds and codes over to `order`, in placing's transaction, for `seconds`,
/// the time it waits for payment, plus a minute; 0 never expires, and gets the siblings' 30
/// days. A sibling whose provider isn't registered has nothing to hand over.
#[cfg(any(feature = "inventory", feature = "discount"))]
pub(crate) async fn hand_over(
    checkout: &Checkout,
    order: &Order,
    seconds: i64,
) -> laravel::Result<()> {
    let keep = keep(seconds);
    #[cfg(feature = "inventory")]
    if laravel::config()
        .get::<laravel_inventory::InventoryConfig>()
        .is_some()
    {
        use laravel_inventory::HoldsStock;
        checkout
            .cart
            .transfer_holds_to(order)
            .expires_in(keep)
            .await?;
    }
    // A reservation of no codes still writes a row, so there's none.
    #[cfg(feature = "discount")]
    if !checkout.pricing.applied.is_empty() {
        use laravel_discount::RedeemsDiscounts;
        order
            .reserve_discounts(&checkout.pricing)
            .expires_in(keep)
            .await?;
    }
    Ok(())
}

/// How long the holds and codes last for an order that waits `seconds` for payment.
#[cfg(any(feature = "inventory", feature = "discount"))]
fn keep(seconds: i64) -> std::time::Duration {
    // The siblings' longest, and an order's longest wait plus the minute.
    const LONGEST: u64 = 30 * 24 * 60 * 60;
    std::time::Duration::from_secs(match seconds.unsigned_abs() {
        0 => LONGEST,
        seconds => seconds + 60,
    })
}

#[cfg(all(test, any(feature = "inventory", feature = "discount")))]
mod tests {
    use super::*;
    use crate::service_provider::MOST_PAY_MINUTES;

    #[test]
    fn holds_and_codes_outlast_the_wait_by_a_minute_up_to_the_siblings_30_days() {
        assert_eq!(keep(1800).as_secs(), 1860);
        assert_eq!(keep(0).as_secs(), 30 * 24 * 60 * 60);
        let longest = i64::try_from(MOST_PAY_MINUTES * 60).unwrap();
        assert_eq!(keep(longest).as_secs(), 30 * 24 * 60 * 60);
    }
}

#[cfg(all(test, any(feature = "discount", feature = "shipping")))]
mod guard {
    use laravel_cart::{Cart, CartServiceProvider, Item};

    use super::*;
    use crate::common::{cluster_of, error, usd};
    use crate::{Order, OrdersServiceProvider};

    /// Placing the order from a checkout with a code and shipping once `miss` drops what one of
    /// the features carried, as a build with laravel-cart's feature and not laravel-orders' would.
    async fn place(miss: fn(&mut NewOrder)) -> laravel::Result<Order> {
        let cluster = cluster_of(1, |app| {
            app.with_envs([
                ("SHIPPING_DRIVER", "fake"),
                ("SHIPPING_FALLBACK", "none"),
                ("SHIPPING_CACHE_MINUTES", "0"),
            ])
            .with_providers(|providers| {
                #[cfg(feature = "inventory")]
                providers.add(laravel_inventory::InventoryServiceProvider::new());
                #[cfg(feature = "discount")]
                providers.add(laravel_discount::DiscountServiceProvider::new());
                #[cfg(feature = "shipping")]
                providers.add(laravel_shipping_calculator::ShippingServiceProvider::new());
                providers.add(OrdersServiceProvider::new());
                providers.add(CartServiceProvider::new());
            })
        })
        .await;
        cluster
            .on(0, async || {
                let shirt = Item::new("guarded-shirt", "Shirt", usd("19.00")).weight_grams(200);
                let mut cart = Cart::for_user(42).await.unwrap();
                cart.add(&shirt, 1).await.unwrap();
                #[cfg(feature = "discount")]
                {
                    laravel_discount::Discount::code("FIVE")
                        .amount(usd("5.00"))
                        .await
                        .unwrap();
                    cart.apply_code("FIVE").await.unwrap();
                }
                #[cfg(feature = "shipping")]
                {
                    cart.ship_to(laravel_shipping_calculator::Address::new("GB"))
                        .await
                        .unwrap();
                    let standard = cart.shipping_options().await.unwrap().options[0].clone();
                    cart.choose_shipping(&standard.id).await.unwrap();
                }
                cart.checkout(async |checkout: Checkout| {
                    let mut order = NewOrder::from(checkout);
                    miss(&mut order);
                    Order::place(order).await
                })
                .await
            })
            .await
    }

    #[track_caller]
    fn assert_names(refused: laravel::Result<Order>, feature: &str) {
        let refused = error(&refused.unwrap_err());
        assert!(matches!(refused, Error::Config { .. }), "{refused}");
        let enable = format!("enable laravel-orders feature {feature:?}");
        assert!(refused.to_string().contains(&enable), "{refused}");
    }

    #[cfg(feature = "discount")]
    #[tokio::test]
    async fn a_checkout_discount_the_lines_dont_carry_is_refused_naming_the_feature() {
        let refused = place(|order| {
            for line in &mut order.lines {
                line.discount = None;
            }
        })
        .await;
        assert_names(refused, "discount");
    }

    #[cfg(feature = "shipping")]
    #[tokio::test]
    async fn checkout_shipping_the_order_doesnt_carry_is_refused_naming_the_feature() {
        let refused = place(|order| order.shipping = None).await;
        assert_names(refused, "shipping");
    }
}
