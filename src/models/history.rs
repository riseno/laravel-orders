use laravel::model::{create, model};
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::{FulfilmentStatus, Order, PaymentStatus};

/// One change to an order, and its statuses after it, written in the change's transaction. Read
/// an order's with [`order.history()`](Order::history), oldest first.
///
/// ```no_run
/// use laravel_orders::prelude::*;
///
/// # async fn example(order: Order) -> laravel::Result<()> {
/// for change in order.history().await? {
///     println!("{}: {:?}, now {:?}", change.created_at, change.action, change.payment_status);
/// }
/// # Ok(()) }
/// ```
#[cfg_attr(
    feature = "organization",
    laravel_organization::belongs_to_organization
)]
#[model(table = "order_history", hooks)]
#[non_exhaustive]
pub struct OrderHistory {
    pub id: i64,
    pub order_id: i64,
    /// The organization it belongs to, its order's; `0` without the `organization` feature.
    #[default]
    pub organization_id: i64,
    pub action: OrderAction,
    /// The order's payment status after it.
    pub payment_status: PaymentStatus,
    /// The order's fulfilment status after it.
    pub fulfilment_status: FulfilmentStatus,
    /// Why, or what: a cancellation's reason, or a payment's reference.
    pub note: Option<String>,
    pub created_at: Timestamp,
}

/// What changed an order, as its [`OrderHistory`] says.
///
/// ```
/// use laravel_orders::OrderAction;
///
/// assert_eq!(serde_json::to_value(OrderAction::LatePayment).unwrap(), "late_payment");
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum OrderAction {
    /// It was placed.
    Placed,
    /// Its payment was recorded.
    Paid,
    /// A payment came after it was cancelled or expired, and was recorded only.
    LatePayment,
    /// More of its lines shipped.
    Fulfilled,
    /// It was cancelled.
    Cancelled,
    /// It expired unpaid.
    Expired,
    /// A refund of it was recorded.
    Refunded,
}

impl OrderHistory {
    /// Writes `action` to `order`'s history, with its statuses now and `note`.
    pub(crate) async fn record(
        order: &Order,
        action: OrderAction,
        note: Option<&str>,
    ) -> laravel::Result<()> {
        create!(Self {
            order_id: order.id,
            organization_id: order.organization_id,
            action,
            payment_status: order.payment_status,
            fulfilment_status: order.fulfilment_status,
            note,
        })
        .await?;
        Ok(())
    }
}
