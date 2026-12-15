use laravel::model::{create, model, update};
use laravel::time::Timestamp;
use laravel_currency::Money;

use crate::events::outbox;
use crate::integrations::{self, organization::current_organization};
use crate::models::clock;
use crate::{
    Error, LatePaymentReceived, Order, OrderAction, OrderHistory, OrderPaid, PaymentStatus,
};

const LONGEST_GATEWAY: usize = 64;
const LONGEST_REFERENCE: usize = 191;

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

    /// Whether the gateway and reference fit their columns.
    fn check(&self) -> Result<(), Error> {
        let gateway = self.gateway.chars().count();
        if !(1..=LONGEST_GATEWAY).contains(&gateway) {
            return Err(Error::invalid(
                "That payment can't be recorded.",
                format!(
                    "Payment::new(gateway, ..) has a gateway of {gateway} characters: give 1 to {LONGEST_GATEWAY}, such as \"stripe\""
                ),
            ));
        }
        let reference = self.reference.chars().count();
        if !(1..=LONGEST_REFERENCE).contains(&reference) {
            return Err(Error::invalid(
                "That payment can't be recorded.",
                format!(
                    "Payment::new(.., reference, ..) has a reference of {reference} characters: give the gateway's id for it, of 1 to {LONGEST_REFERENCE}"
                ),
            ));
        }
        Ok(())
    }
}

impl Order {
    /// Records `payment`, which the app took its own way, in one transaction under the order's
    /// lock: the order is paid and stops waiting to expire, with `inventory` its holds are sold
    /// and with `discount` its codes redeemed, and a `Paid` history row and [`OrderPaid`] are
    /// written. Returns the payment recorded, and `self` is the order as it's saved.
    ///
    /// The same gateway and reference again returns the payment recorded and changes nothing, so
    /// a webhook sent twice records one payment. A payment that comes late, when the order was
    /// cancelled or expired, is past its `expires_at` though `orders:expire` hasn't run yet, or
    /// was paid by another payment, is recorded with `applied: false`, a `LatePayment` history
    /// row and [`LatePaymentReceived`], whatever its amount, and nothing else changes: it's
    /// `Ok`, so the webhook answers 200, and it's the app's to refund through the gateway.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # async fn example(mut order: Order) -> laravel::Result<()> {
    /// let payment = order.mark_paid(Payment::new("stripe", "pi_3N4x", order.total)).await?;
    /// if payment.applied {
    ///     assert_eq!(order.payment_status, PaymentStatus::Paid);
    /// }
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::AmountMismatch`] when the amount isn't the order's total, [`Error::Invalid`] for
    /// a gateway that isn't 1 to 64 characters or a reference that isn't 1 to 191, and
    /// [`Error::NotFound`] for another shop's order. A sibling's error passes through, such as
    /// laravel-inventory's `HoldExpired` when one of the order's holds ran out of time.
    pub async fn mark_paid(&mut self, payment: Payment) -> laravel::Result<OrderPayment> {
        payment.check()?;
        self.change(async move |mut order: Self| {
            let organization_id = current_organization();
            let recorded = OrderPayment::query()
                .filter(
                    OrderPayment::organization_id.eq(organization_id)
                        & OrderPayment::gateway.eq(payment.gateway.as_str())
                        & OrderPayment::reference.eq(payment.reference.as_str()),
                )
                .first()
                .await?;
            if let Some(recorded) = recorded {
                return Ok(recorded);
            }
            let row = Self::id.eq(order.id) & Self::organization_id.eq(organization_id);
            let late = order.is_cancelled()
                || order.payment_status != PaymentStatus::Pending
                || Self::query()
                    .filter(row.clone() & Self::expires_at.expr().le(clock::now()?))
                    .exists()
                    .await?;
            if !late && payment.amount != order.total {
                return Err(Error::AmountMismatch {
                    expected: order.total,
                    given: payment.amount,
                }
                .into());
            }
            let recorded = create!(OrderPayment {
                order_id: order.id,
                gateway: &payment.gateway,
                reference: &payment.reference,
                amount: payment.amount,
                applied: !late,
            })
            .await?;
            let Payment {
                gateway,
                reference,
                amount,
            } = payment;
            let (id, order_id, number) = (outbox::id(), order.id, order.number.clone());
            if late {
                OrderHistory::record(&order, OrderAction::LatePayment, None).await?;
                outbox::record(&LatePaymentReceived {
                    id,
                    order_id,
                    organization_id,
                    number,
                    gateway,
                    reference,
                    amount,
                })
                .await?;
            } else {
                update!(Self::query().filter(row) {
                    paid: amount,
                    payment_status: PaymentStatus::Paid,
                    paid_at: laravel::now(),
                    expires_at: None,
                })
                .await?;
                integrations::paid(&order).await?;
                order.payment_status = PaymentStatus::Paid;
                OrderHistory::record(&order, OrderAction::Paid, None).await?;
                outbox::record(&OrderPaid {
                    id,
                    order_id,
                    organization_id,
                    number,
                    gateway,
                    reference,
                    amount,
                })
                .await?;
            }
            Ok(recorded)
        })
        .await
    }

    /// Its payments, oldest first, late ones too.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # async fn example(order: Order) -> laravel::Result<()> {
    /// for payment in order.payments().await? {
    ///     println!("{} {} through {}", payment.amount, payment.reference, payment.gateway);
    /// }
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// The database's, when it can't be reached.
    pub async fn payments(&self) -> laravel::Result<Vec<OrderPayment>> {
        OrderPayment::query()
            .filter(
                OrderPayment::order_id.eq(self.id)
                    & OrderPayment::organization_id.eq(current_organization()),
            )
            .order_by(OrderPayment::id.asc())
            .get()
            .await
    }
}

/// A payment recorded for an order. Read an order's with `order.payments()`.
///
/// ```no_run
/// use laravel_orders::prelude::*;
///
/// # fn example(payment: &OrderPayment) {
/// if !payment.applied {
///     println!("refund {} through {}: it came late", payment.reference, payment.gateway);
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
    /// Whether it paid the order: `false` for one that came late, after the order was cancelled,
    /// expired or paid, which is the app's to refund.
    pub applied: bool,
    pub created_at: Timestamp,
}
