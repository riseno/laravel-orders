use std::future::{Future, IntoFuture};
use std::pin::Pin;

use laravel::model::update;

use crate::events::outbox;
use crate::integrations::organization::current_organization;
use crate::{
    Error, FulfilmentStatus, Order, OrderAction, OrderFulfilled, OrderHistory, OrderLine,
    PaymentStatus,
};

impl Order {
    /// Ships more of its lines, or all that's left, in one transaction under the order's lock:
    /// `Partial`, then `Fulfilled` with `fulfilled_at` once every unit not refunded has shipped,
    /// with a `Fulfilled` history row and [`OrderFulfilled`]. Awaited, to the order as it's
    /// saved, which `self` is too.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # async fn example(mut order: Order, line: i64) -> laravel::Result<()> {
    /// order.fulfil().line(line, 1).await?;
    /// let order = order.fulfil().all().await?;
    /// assert_eq!(order.fulfilment_status, FulfilmentStatus::Fulfilled);
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Awaited, [`Error::Cancelled`] once it's cancelled, [`Error::NotPaid`] unless it's paid or
    /// partly refunded, [`Error::LineNotFound`] for a line of another order, [`Error::Invalid`]
    /// for more of a line than is left to ship, for nothing to ship, or for both `.line(..)` and
    /// `.all()`, and [`Error::NotFound`] for another shop's order.
    pub fn fulfil(&mut self) -> PendingFulfilment<'_> {
        PendingFulfilment {
            order: self,
            lines: Vec::new(),
            all: false,
        }
    }
}

/// Lines shipping, when it's awaited: to the [`Order`]. [`Order::fulfil`] starts one.
#[derive(Debug)]
#[must_use = "nothing ships until it's awaited"]
pub struct PendingFulfilment<'a> {
    order: &'a mut Order,
    lines: Vec<(i64, i64)>,
    all: bool,
}

impl PendingFulfilment<'_> {
    /// Ships `quantity` more of `line`, one of `order.lines`' ids. Repeatable: a line given
    /// twice ships both quantities.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # async fn example(mut order: Order) -> laravel::Result<()> {
    /// let (shirt, mug) = (order.lines[0].id, order.lines[1].id);
    /// order.fulfil().line(shirt, 2).line(mug, 1).await?;
    /// # Ok(()) }
    /// ```
    pub fn line(mut self, line: i64, quantity: i64) -> Self {
        self.lines.push((line, quantity));
        self
    }

    /// Ships every unit of every line that hasn't shipped or been refunded.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # async fn example(mut order: Order) -> laravel::Result<()> {
    /// order.fulfil().all().await?;
    /// assert!(order.fulfilled_at.is_some());
    /// # Ok(()) }
    /// ```
    pub fn all(mut self) -> Self {
        self.all = true;
        self
    }

    async fn fulfil(self) -> laravel::Result<Order> {
        let Self { order, lines, all } = self;
        if all != lines.is_empty() {
            return Err(Error::invalid(
                "Choose what to ship.",
                "order.fulfil() needs .line(line, quantity) or .all(), and not both",
            )
            .into());
        }
        // Each line once, in the order they were given.
        let mut shipping: Vec<(i64, i64)> = Vec::new();
        for (line, quantity) in lines {
            if quantity < 1 {
                return Err(Error::invalid(
                    "A quantity to ship must be at least 1.",
                    format!(
                        "order.fulfil().line({line}, {quantity}): give a quantity of 1 or more"
                    ),
                )
                .into());
            }
            match shipping.iter_mut().find(|(id, _)| *id == line) {
                Some((_, total)) => *total = total.saturating_add(quantity),
                None => shipping.push((line, quantity)),
            }
        }
        order
            .change(async move |mut now: Order| {
                if now.is_cancelled() {
                    return Err(Error::Cancelled.into());
                }
                if !matches!(
                    now.payment_status,
                    PaymentStatus::Paid | PaymentStatus::PartlyRefunded
                ) {
                    return Err(Error::NotPaid.into());
                }
                if all {
                    shipping = now
                        .lines
                        .iter()
                        .map(|line| (line.id, left(line)))
                        .filter(|(_, left)| *left > 0)
                        .collect();
                    if shipping.is_empty() {
                        return Err(Error::invalid(
                            "Everything in this order has shipped.",
                            "order.fulfil().all() has nothing left to ship: every line has shipped or been refunded",
                        )
                        .into());
                    }
                }
                let organization_id = current_organization();
                for &(id, quantity) in &shipping {
                    let line = now
                        .lines
                        .iter_mut()
                        .find(|line| line.id == id)
                        .ok_or(Error::LineNotFound { line: id })?;
                    let left = left(line);
                    if quantity > left {
                        let reason = if left == 0 {
                            format!("No more of {} can ship.", line.title)
                        } else {
                            format!("Only {left} of {} can ship.", line.title)
                        };
                        return Err(Error::invalid(
                            reason,
                            format!(
                                "order.fulfil().line({id}, {quantity}) is more than the {left} left to ship: ship {left} at most, the line's quantity less what's refunded and shipped"
                            ),
                        )
                        .into());
                    }
                    update!(OrderLine::query().filter(
                        OrderLine::id.eq(id)
                            & OrderLine::order_id.eq(now.id)
                            & OrderLine::organization_id.eq(organization_id)
                    ) {
                        fulfilled_quantity += quantity,
                    })
                    .await?;
                    line.fulfilled_quantity += quantity;
                }
                let fulfilled = now.lines.iter().all(|line| left(line) == 0);
                now.fulfilment_status = if fulfilled {
                    FulfilmentStatus::Fulfilled
                } else {
                    FulfilmentStatus::Partial
                };
                update!(Order::query().filter(
                    Order::id.eq(now.id) & Order::organization_id.eq(organization_id)
                ) {
                    fulfilment_status: now.fulfilment_status,
                    fulfilled_at: fulfilled.then(laravel::now),
                })
                .await?;
                OrderHistory::record(&now, OrderAction::Fulfilled, None).await?;
                outbox::record(&OrderFulfilled {
                    id: outbox::id(),
                    order_id: now.id,
                    organization_id,
                    number: now.number,
                    lines: shipping,
                    fulfilled,
                })
                .await
            })
            .await?;
        Ok(order.clone())
    }
}

/// What's left of `line` to ship: the units not refunded or shipped.
fn left(line: &OrderLine) -> i64 {
    line.quantity - line.refunded_quantity - line.fulfilled_quantity
}

impl<'a> IntoFuture for PendingFulfilment<'a> {
    type Output = laravel::Result<Order>;
    type IntoFuture = Pin<Box<dyn Future<Output = Self::Output> + Send + 'a>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.fulfil())
    }
}
