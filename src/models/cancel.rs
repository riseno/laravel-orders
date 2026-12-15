use std::future::{Future, IntoFuture};
use std::pin::Pin;

use laravel::model::update;

use crate::events::outbox;
use crate::integrations::{self, organization::current_organization};
use crate::payments::{Refund, reason_fits};
use crate::{Error, Order, OrderAction, OrderCancelled, OrderHistory, PaymentStatus};

impl Order {
    /// Cancels it, until a line ships. An unpaid order's stock holds and code reservations are
    /// released; a paid one is refunded in full, putting back the stock its holds took, which never
    /// left, so it needs its refund's reference from the gateway. [`OrderCancelled`] goes out.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # async fn example(mut order: Order) -> laravel::Result<()> {
    /// order.cancel().because("Customer asked").refund("re_3N4x").await?;
    /// assert!(order.is_cancelled());
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::Cancelled`] once it's cancelled, [`Error::NotCancellable`] once a line has
    /// shipped, [`Error::Invalid`] for a paid order without `.refund(reference)`, a reference
    /// already used, or a reason over 255 characters, and [`Error::NotFound`] for another shop's
    /// order.
    pub fn cancel(&mut self) -> PendingCancel<'_> {
        PendingCancel {
            order: self,
            reason: None,
            refund: None,
        }
    }
}

/// An order being cancelled, when it's awaited: to the [`Order`] cancelled. [`Order::cancel`]
/// starts one.
#[derive(Debug)]
#[must_use = "an order isn't cancelled until it's awaited"]
pub struct PendingCancel<'a> {
    order: &'a mut Order,
    reason: Option<String>,
    refund: Option<String>,
}

impl PendingCancel<'_> {
    /// Why, up to 255 characters: the order's `cancel_reason`, its history row and
    /// [`OrderCancelled`] keep it, and a paid order's refund too.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # async fn example(mut order: Order) -> laravel::Result<()> {
    /// order.cancel().because("Out of stock").await?;
    /// # Ok(()) }
    /// ```
    pub fn because(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }

    /// A paid order's refund through the gateway, as `reference`: it's recorded as a refund of
    /// all that's left, restocked. An unpaid order needs none.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # async fn example(mut order: Order) -> laravel::Result<()> {
    /// order.cancel().refund("re_3N4x").await?;
    /// assert_eq!(order.payment_status, PaymentStatus::Refunded);
    /// # Ok(()) }
    /// ```
    pub fn refund(mut self, reference: impl Into<String>) -> Self {
        self.refund = Some(reference.into());
        self
    }
}

impl<'a> IntoFuture for PendingCancel<'a> {
    type Output = laravel::Result<Order>;
    type IntoFuture = Pin<Box<dyn Future<Output = Self::Output> + Send + 'a>>;

    fn into_future(self) -> Self::IntoFuture {
        let Self {
            order,
            reason,
            refund,
        } = self;
        Box::pin(async move {
            reason_fits(reason.as_deref())?;
            let refund = refund
                .map(|reference| {
                    let mut refund = Refund::everything(reference, reason.clone());
                    refund.check().map(|()| refund)
                })
                .transpose()?;
            order.change(move |now| cancel(now, reason, refund)).await?;
            Ok(order.clone())
        })
    }
}

/// Cancels `order`, as it is now under its lock.
async fn cancel(
    mut order: Order,
    reason: Option<String>,
    refund: Option<Refund>,
) -> laravel::Result<()> {
    if order.is_cancelled() {
        return Err(Error::Cancelled.into());
    }
    if order.lines.iter().any(|line| line.fulfilled_quantity > 0) {
        return Err(Error::NotCancellable.into());
    }
    if order.payment_status == PaymentStatus::Pending {
        integrations::released(&order).await?;
    } else if order.refundable()?.is_positive() {
        let Some(refund) = refund else {
            return Err(Error::invalid(
                "This order was paid, so cancelling it refunds it.",
                "The order is paid: refund it through your gateway, then give the refund's id with order.cancel().refund(reference)",
            )
            .into());
        };
        if refund.recorded(&order).await?.is_some() {
            return Err(Error::invalid(
                "That refund was already recorded.",
                "order.cancel().refund(reference) names a refund this order already has: refund what's left through your gateway and give that refund's id",
            )
            .into());
        }
        refund.record(order.clone()).await?;
        order.payment_status = PaymentStatus::Refunded;
    }
    update!(Order::query().filter(
        Order::id.eq(order.id) & Order::organization_id.eq(current_organization())
    ) {
        cancelled_at: Some(laravel::now()),
        cancel_reason: reason.as_deref(),
    })
    .await?;
    OrderHistory::record(&order, OrderAction::Cancelled, reason.as_deref()).await?;
    outbox::record(&OrderCancelled {
        id: outbox::id(),
        order_id: order.id,
        organization_id: order.organization_id,
        number: order.number,
        expired: false,
        reason,
    })
    .await?;
    Ok(())
}
