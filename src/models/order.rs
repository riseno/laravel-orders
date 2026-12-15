use std::future::Future;

use laravel::db::{self, Json};
use laravel::model::{HasMany, Relation, model, update};
use laravel::time::Timestamp;
use laravel_currency::{Currency, Money};

use crate::error::not_found;
use crate::integrations::organization::current_organization;
use crate::{
    Address, Error, FulfilmentStatus, OrderHistory, OrderLine, PaymentStatus, ShippingMethod,
};

pub(crate) const ATTEMPTS: u32 = 5;

/// One customer's order: its number, lines, totals and addresses, as they were when it was
/// placed, and what's been paid, shipped, refunded and cancelled since. Place one with
/// [`Order::place`]; `order.lines` is loaded by every call here, in the order they were placed.
///
/// ```no_run
/// use laravel_orders::prelude::*;
///
/// # async fn example(line: NewLine) -> laravel::Result<()> {
/// let order = Order::place(NewOrder::new().customer(42).line(line)).await?;
/// println!("{}: {} items, {}", order.number, order.lines.len(), order.total);
/// # Ok(()) }
/// ```
///
/// With the `organization` feature, an order belongs to the organization that was current when
/// it was placed, and the package's calls find the current organization's only.
/// laravel-organization refuses an app's own read without its scope: read them with
/// `Order::scoped()`.
#[cfg_attr(
    feature = "organization",
    laravel_organization::belongs_to_organization
)]
#[model(table = "orders", hooks)]
#[non_exhaustive]
pub struct Order {
    pub id: i64,
    /// The organization it belongs to, `0` without the `organization` feature.
    #[default]
    pub organization_id: i64,
    /// What the customer sees, such as `#1001`: unique in its organization.
    pub number: String,
    /// The laravel-cart cart it came from; unique in its organization, so a cart is one order.
    pub cart_id: Option<i64>,
    /// The customer it's for, such as a user's id; `None` for a guest's.
    pub customer_id: Option<String>,
    pub email: Option<String>,
    /// The currency of every amount.
    pub currency: Currency,
    pub shipping_address: Option<Json<Address>>,
    pub billing_address: Option<Json<Address>>,
    pub shipping_method: Option<Json<ShippingMethod>>,
    /// The lines' unit prices times their quantities.
    #[embed]
    pub subtotal: Money,
    /// What came off the lines.
    #[embed]
    pub discount: Money,
    /// The shipping method's price.
    #[embed]
    pub shipping: Money,
    /// What the customer pays: the subtotal less the discount, plus shipping.
    #[embed]
    pub total: Money,
    /// What its payments came to.
    #[embed]
    pub paid: Money,
    /// What its refunds came to.
    #[embed]
    pub refunded: Money,
    pub payment_status: PaymentStatus,
    pub fulfilment_status: FulfilmentStatus,
    pub paid_at: Option<Timestamp>,
    /// When its last line shipped.
    pub fulfilled_at: Option<Timestamp>,
    /// When all that was paid was refunded.
    pub refunded_at: Option<Timestamp>,
    /// When it was cancelled, or expired.
    pub cancelled_at: Option<Timestamp>,
    /// When it expired unpaid.
    pub expired_at: Option<Timestamp>,
    /// When it expires unpaid, by the database's clock; `None` once paid, or when it never
    /// expires.
    pub expires_at: Option<Timestamp>,
    /// Why it was cancelled.
    pub cancel_reason: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Its lines, in the order they were placed.
    #[has_many(foreign_key = "order_id")]
    pub lines: HasMany<OrderLine>,
}

impl Order {
    /// The line `id`, if the order has it.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # fn example(order: &Order, line: i64) {
    /// if let Some(line) = order.line(line) {
    ///     println!("{} × {}", line.quantity, line.title);
    /// }
    /// # }
    /// ```
    #[must_use]
    pub fn line(&self, id: i64) -> Option<&OrderLine> {
        self.lines.iter().find(|line| line.id == id)
    }

    /// What's left to refund: what was paid less what was refunded.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # fn example(order: &Order) -> Result<(), laravel_orders::Error> {
    /// println!("up to {} can be refunded", order.refundable()?);
    /// # Ok(()) }
    /// ```
    pub fn refundable(&self) -> Result<Money, Error> {
        Ok(self.paid.subtract(self.refunded)?)
    }

    /// Whether it was cancelled, or expired unpaid.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # fn example(order: &Order) {
    /// if order.is_cancelled() {
    ///     println!("cancelled: {:?}", order.cancel_reason);
    /// }
    /// # }
    /// ```
    #[must_use]
    pub const fn is_cancelled(&self) -> bool {
        self.cancelled_at.is_some()
    }

    /// Whether it expired unpaid, which cancelled it.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # fn example(order: &Order) {
    /// assert!(!order.is_expired() || order.is_cancelled());
    /// # }
    /// ```
    #[must_use]
    pub const fn is_expired(&self) -> bool {
        self.expired_at.is_some()
    }

    /// Its changes, oldest first: placed, paid, shipped, refunded, cancelled.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # async fn example(order: Order) -> laravel::Result<()> {
    /// for change in order.history().await? {
    ///     println!("{}: {:?}", change.created_at, change.action);
    /// }
    /// # Ok(()) }
    /// ```
    pub async fn history(&self) -> laravel::Result<Vec<OrderHistory>> {
        OrderHistory::query()
            .filter(
                OrderHistory::order_id.eq(self.id)
                    & OrderHistory::organization_id.eq(current_organization()),
            )
            .order_by(OrderHistory::id.asc())
            .get()
            .await
    }

    /// Whether every unit not refunded has shipped: what makes it `Fulfilled`.
    pub(crate) fn all_shipped(&self) -> bool {
        self.lines.iter().all(|line| line.left_to_ship() == 0)
    }

    /// Loads the lines again, in the order they were placed.
    pub(crate) async fn load_lines(&mut self) -> laravel::Result<()> {
        let organization_id = current_organization();
        self.load(Self::lines.query(|lines| {
            lines
                .filter(OrderLine::organization_id.eq(organization_id))
                .order_by(OrderLine::id.asc())
        }))
        .await
    }

    /// Runs `work`, given the order as it is now, in one transaction whose first statement
    /// locks the order's row, so changes to one order take turns on every server and each sees
    /// the last one's work. The order is read again after, with its lines, so it's what's saved.
    /// Another organization's order locks no row: [`Error::NotFound`], or [`Error::NoShop`] when
    /// no shop is current.
    pub(crate) async fn change<T, F, W>(&mut self, work: W) -> laravel::Result<T>
    where
        T: Send,
        F: Future<Output = laravel::Result<T>> + Send,
        W: FnOnce(Self) -> F + Clone + Send,
    {
        let id = self.id;
        let (order, value) = db::transaction_with_attempts(ATTEMPTS, async move |_| {
            let row = Self::id.eq(id) & Self::organization_id.eq(current_organization());
            let locked = update!(Self::query().filter(row.clone()) {
                updated_at: laravel::now(),
            })
            .await?;
            if !found(locked, Self::query().filter(row.clone())).await? {
                return Err(not_found().into());
            }
            let value = work(Self::read(row.clone()).await?).await?;
            Ok((Self::read(row).await?, value))
        })
        .await?;
        *self = order;
        Ok(value)
    }

    /// The order `row` finds, with its lines: [`Error::NotFound`] when it finds none, or
    /// [`Error::NoShop`] when no shop is current.
    pub(crate) async fn read(row: db::Condition) -> laravel::Result<Self> {
        let mut order = Self::query()
            .filter(row)
            .first()
            .await?
            .ok_or_else(not_found)?;
        order.load_lines().await?;
        Ok(order)
    }
}

/// Whether an update that counted `changed` rows found any of `rows`. MySQL counts the rows an
/// update changed, not the rows it matched, so one that writes what's there, as a clock that
/// hasn't moved since the last change does, counts 0, though it locks the rows all the same.
pub(crate) async fn found<M>(changed: u64, rows: db::Builder<M>) -> laravel::Result<bool> {
    Ok(changed > 0 || rows.exists().await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::{cluster, error, usd};
    use crate::{NewLine, NewOrder};

    async fn placed() -> Order {
        Order::place(
            NewOrder::new()
                .customer(42)
                .line(NewLine::new("Shirt", usd("19.00"))),
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn changes_to_one_order_take_turns_on_every_server() {
        let cluster = cluster(2).await;
        let order = cluster.on(0, placed).await;
        let changed = cluster
            .race(8, |i| {
                let mut order = order.clone();
                Box::pin(async move {
                    order
                        .change(async move |now: Order| {
                            // A read, then a write of what was read: lost without the lock.
                            let note = format!("{}{i},", now.cancel_reason.unwrap_or_default());
                            update!(Order::query().filter(Order::id.eq(now.id)) {
                                cancel_reason: Some(note),
                            })
                            .await?;
                            Ok(())
                        })
                        .await
                        .unwrap();
                    order
                })
            })
            .await;
        let last = changed
            .iter()
            .map(|order| order.cancel_reason.clone().unwrap_or_default())
            .max_by_key(String::len)
            .unwrap();
        assert_eq!(last.matches(',').count(), 8, "every change kept: {last}");
        assert!(
            changed.iter().all(|order| order.lines.len() == 1),
            "read with its lines"
        );
    }

    #[tokio::test]
    async fn changing_an_order_that_isnt_there_is_not_found() {
        let cluster = cluster(1).await;
        cluster
            .on(0, async || {
                let mut order = placed().await;
                order.id += 1;
                let missing = order.change(async |_| Ok(())).await.unwrap_err();
                assert_eq!(error(&missing), not_found());
            })
            .await;
    }
}
