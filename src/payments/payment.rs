use laravel::model::model;
use laravel::time::Timestamp;
use laravel_currency::Money;

/// A payment the app took for an order, its own way, to record with `order.mark_paid(..)`: the
/// gateway that took it, the gateway's reference, and the amount, which is the order's total.
///
/// ```
/// use laravel_orders::prelude::*;
///
/// let payment = Payment::new("stripe", "pi_3N4x", Money::of("38.00", "USD")?);
/// assert_eq!(payment.reference, "pi_3N4x");
/// # Ok::<(), laravel_currency::Error>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Payment {
    /// The gateway that took it, such as `stripe`: 1 to 64 characters.
    pub gateway: String,
    /// The gateway's reference, such as a payment intent's id: 1 to 191 characters, and unique
    /// per gateway in the shop, so a webhook that comes twice records one payment.
    pub reference: String,
    pub amount: Money,
}

impl Payment {
    /// `amount`, taken by `gateway` as `reference`.
    ///
    /// ```
    /// use laravel_orders::prelude::*;
    ///
    /// let payment = Payment::new("bank-transfer", "INV-1001", Money::of("38.00", "USD")?);
    /// # Ok::<(), laravel_currency::Error>(())
    /// ```
    #[must_use]
    pub fn new(gateway: impl Into<String>, reference: impl Into<String>, amount: Money) -> Self {
        Self {
            gateway: gateway.into(),
            reference: reference.into(),
            amount,
        }
    }
}

/// A payment recorded for an order. Read an order's with `order.payments()`.
///
/// ```no_run
/// use laravel_orders::prelude::*;
///
/// # fn example(payment: &OrderPayment) {
/// if !payment.applied {
///     println!("refund {} through {}: the order was cancelled", payment.reference, payment.gateway);
/// }
/// # }
/// ```
#[cfg_attr(
    feature = "organization",
    laravel_organization::belongs_to_organization
)]
#[model(table = "order_payments", hooks)]
#[non_exhaustive]
pub struct OrderPayment {
    pub id: i64,
    pub order_id: i64,
    /// The organization it belongs to, its order's; `0` without the `organization` feature.
    #[default]
    pub organization_id: i64,
    pub gateway: String,
    pub reference: String,
    #[embed]
    pub amount: Money,
    /// Whether it paid the order: `false` for one that came after the order was cancelled or
    /// expired, which is the app's to refund.
    pub applied: bool,
    pub created_at: Timestamp,
}
