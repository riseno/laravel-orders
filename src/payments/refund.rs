use laravel::model::model;
use laravel::time::Timestamp;
use laravel_currency::Money;

/// A refund recorded for an order, by an amount or by lines. Read an order's with
/// `order.refunds()`.
///
/// ```no_run
/// use laravel_orders::prelude::*;
///
/// # fn example(refund: &OrderRefund) {
/// println!("{} refunded as {}: {:?}", refund.amount, refund.reference, refund.reason);
/// # }
/// ```
#[cfg_attr(
    feature = "organization",
    laravel_organization::belongs_to_organization
)]
#[model(table = "order_refunds", hooks)]
#[non_exhaustive]
pub struct OrderRefund {
    pub id: i64,
    pub order_id: i64,
    /// The organization it belongs to, its order's; `0` without the `organization` feature.
    #[default]
    pub organization_id: i64,
    /// The gateway's reference, unique in the order, so a refund recorded twice is one.
    pub reference: String,
    #[embed]
    pub amount: Money,
    /// Whether its lines' stock went back.
    pub restock: bool,
    pub reason: Option<String>,
    pub created_at: Timestamp,
}

/// How many of a line a refund by lines refunded, and what they cost.
///
/// ```no_run
/// use laravel_orders::prelude::*;
///
/// # fn example(refunded: &OrderRefundLine) {
/// println!("{} of line {} for {}", refunded.quantity, refunded.order_line_id, refunded.amount);
/// # }
/// ```
#[cfg_attr(
    feature = "organization",
    laravel_organization::belongs_to_organization
)]
#[model(table = "order_refund_lines", hooks)]
#[non_exhaustive]
pub struct OrderRefundLine {
    pub id: i64,
    pub refund_id: i64,
    pub order_id: i64,
    pub order_line_id: i64,
    /// The organization it belongs to, its order's; `0` without the `organization` feature.
    #[default]
    pub organization_id: i64,
    pub quantity: i64,
    /// Each unit's share of the line's total, with the remainder on the line's last unit.
    #[embed]
    pub amount: Money,
}
