use std::cmp::Ordering;
use std::future::{Future, IntoFuture};
use std::pin::Pin;

use laravel::model::{create, model, update};
use laravel::time::Timestamp;
use laravel_currency::Money;

use crate::events::outbox;
use crate::integrations::organization::current_organization;
use crate::{
    Error, FulfilmentStatus, Order, OrderAction, OrderHistory, OrderLine, OrderRefunded,
    PaymentStatus,
};

/// The longest reference, as the unique index has it.
const LONGEST_REFERENCE: usize = 191;

/// The longest reason, a refund's or a cancellation's, as its column has it.
const LONGEST_REASON: usize = 255;

/// laravel-inventory's variants, as a line's `buyable_type` names them.
#[cfg(feature = "inventory")]
const VARIANTS: &str = "inventory_variants";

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
    /// Whether it asked for its lines' stock back; each line's `restocked_quantity` says what
    /// went.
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

impl Order {
    /// Records a refund the app made through its gateway as `reference`: of lines, an amount,
    /// or all that's left. It's recorded once: the same reference again returns the refund
    /// recorded and changes nothing, on any number of servers. The order is `PartlyRefunded`,
    /// then `Refunded` with `refunded_at` once all that was paid is, and [`OrderRefunded`] goes
    /// out.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # async fn example(mut order: Order, line: i64) -> laravel::Result<()> {
    /// let refund = order.refund("re_3N4x").line(line, 1).restock().because("Too small").await?;
    /// println!("{} back, {} left", refund.amount, order.refundable()?);
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::NotPaid`] for an unpaid order, [`Error::RefundTooLarge`] for more than
    /// [`refundable`](Self::refundable), [`Error::LineNotFound`] for another order's line,
    /// [`Error::Invalid`] for a reference or reason out of range, a refund of nothing, or more of
    /// a line than is left, and [`Error::NotFound`] for another shop's order.
    pub fn refund(&mut self, reference: impl Into<String>) -> PendingRefund<'_> {
        PendingRefund {
            order: self,
            refund: Refund {
                reference: reference.into(),
                ..Refund::default()
            },
        }
    }

    /// Its refunds, oldest first.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # async fn example(order: Order) -> laravel::Result<()> {
    /// for refund in order.refunds().await? {
    ///     println!("{}: {} as {}", refund.created_at, refund.amount, refund.reference);
    /// }
    /// # Ok(()) }
    /// ```
    pub async fn refunds(&self) -> laravel::Result<Vec<OrderRefund>> {
        OrderRefund::query()
            .filter(
                OrderRefund::order_id.eq(self.id)
                    & OrderRefund::organization_id.eq(current_organization()),
            )
            .order_by(OrderRefund::id.asc())
            .get()
            .await
    }
}

/// A refund being recorded, when it's awaited: to the [`OrderRefund`]. [`Order::refund`] starts
/// one; say what it refunds with [`line`](Self::line), [`amount`](Self::amount) or
/// [`all`](Self::all).
#[derive(Debug)]
#[must_use = "a refund isn't recorded until it's awaited"]
pub struct PendingRefund<'a> {
    order: &'a mut Order,
    refund: Refund,
}

impl PendingRefund<'_> {
    /// Refunds `quantity` units of line `line`, each its share of the line's total, the
    /// remainder on the line's last unit, so a line refunded a unit at a time adds up to its
    /// total. Give it once per line; a line given twice refunds both quantities. A shipped unit
    /// can be refunded, as after a return.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # async fn example(mut order: Order, shirt: i64, mug: i64) -> laravel::Result<()> {
    /// order.refund("re_3N4x").line(shirt, 2).line(mug, 1).await?;
    /// # Ok(()) }
    /// ```
    pub fn line(mut self, line: i64, quantity: i64) -> Self {
        self.refund.lines.push((line, quantity));
        self
    }

    /// Refunds `amount`, not tied to lines, such as a goodwill credit. It takes no lines.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # async fn example(mut order: Order) -> laravel::Result<()> {
    /// order.refund("re_3N4x").amount(Money::of("5.00", "USD")?).because("Late delivery").await?;
    /// # Ok(()) }
    /// ```
    pub fn amount(mut self, amount: Money) -> Self {
        self.refund.amount = Some(amount);
        self
    }

    /// Refunds all that's left, shipping included, and every unit not refunded yet. It takes
    /// no lines or amount.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # async fn example(mut order: Order) -> laravel::Result<()> {
    /// order.refund("re_3N4x").all().restock().await?;
    /// assert_eq!(order.payment_status, PaymentStatus::Refunded);
    /// # Ok(()) }
    /// ```
    pub fn all(mut self) -> Self {
        self.refund.all = true;
        self
    }

    /// Puts the refunded lines' units back in stock, once, through laravel-inventory, for each
    /// line whose buyable is its variant: at most what the order's sold holds took off the shelf,
    /// so an order paid after its hold ran out, or that held nothing, puts nothing back. Each
    /// line's `restocked_quantity` says what went back. Without it nothing goes back, as the goods
    /// may not have come back. Without the `inventory` feature it's recorded, and no stock moves.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # async fn example(mut order: Order, line: i64) -> laravel::Result<()> {
    /// order.refund("re_3N4x").line(line, 1).restock().await?;
    /// # Ok(()) }
    /// ```
    pub fn restock(mut self) -> Self {
        self.refund.restock = true;
        self
    }

    /// Why, up to 255 characters: the refund and its history row keep it.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # async fn example(mut order: Order) -> laravel::Result<()> {
    /// order.refund("re_3N4x").all().because("Customer asked").await?;
    /// # Ok(()) }
    /// ```
    pub fn because(mut self, reason: impl Into<String>) -> Self {
        self.refund.reason = Some(reason.into());
        self
    }
}

impl<'a> IntoFuture for PendingRefund<'a> {
    type Output = laravel::Result<OrderRefund>;
    type IntoFuture = Pin<Box<dyn Future<Output = Self::Output> + Send + 'a>>;

    fn into_future(self) -> Self::IntoFuture {
        let Self { order, mut refund } = self;
        Box::pin(async move {
            refund.check()?;
            order.change(move |now| refund.record(now)).await
        })
    }
}

/// What a refund is to record, shared by [`PendingRefund`] and `cancel`, which records one in
/// its own change.
#[derive(Clone, Debug, Default)]
pub(crate) struct Refund {
    reference: String,
    /// Each line and how many of it.
    lines: Vec<(i64, i64)>,
    amount: Option<Money>,
    all: bool,
    restock: bool,
    reason: Option<String>,
}

impl Refund {
    /// All that's left of an order, restocked, as cancelling a paid order refunds it.
    pub(crate) fn everything(reference: String, reason: Option<String>) -> Self {
        Self {
            reference,
            all: true,
            restock: true,
            reason,
            ..Self::default()
        }
    }

    /// Refuses what can't be right whatever the order, and adds up a line given twice.
    pub(crate) fn check(&mut self) -> Result<(), Error> {
        let reference = &self.reference;
        if reference.trim().is_empty() || reference.chars().count() > LONGEST_REFERENCE {
            return Err(Error::invalid(
                "A refund needs its reference from the payment gateway.",
                format!(
                    "The refund's reference `{reference}` is blank or over {LONGEST_REFERENCE} characters: give the gateway's refund id, such as \"re_3N4x\""
                ),
            ));
        }
        reason_fits(self.reason.as_deref())?;
        if let Some((line, quantity)) = self.lines.iter().find(|(_, quantity)| *quantity < 1) {
            return Err(Error::invalid(
                "A quantity must be 1 or more.",
                format!(
                    "order.refund(..).line({line}, {quantity}) refunds fewer than one: give 1 or more, up to what's left of the line"
                ),
            ));
        }
        if let Some(amount) = self.amount
            && !amount.is_positive()
        {
            return Err(Error::invalid(
                "A refund must be more than zero.",
                format!(
                    "order.refund(..).amount({amount}) is zero or less: give the amount the gateway refunded"
                ),
            ));
        }
        let lines = !self.lines.is_empty();
        if lines && self.amount.is_some() {
            return Err(Error::invalid(
                "Refund items or an amount, not both.",
                "order.refund(..) has .line(..) and .amount(..): a refund of lines is what they cost, so give one or the other",
            ));
        }
        if self.all && (lines || self.amount.is_some()) {
            return Err(Error::invalid(
                "Refund everything, or say what, not both.",
                "order.refund(..).all() refunds all that's left, so it takes no .line(..) or .amount(..): drop one",
            ));
        }
        if !self.all && !lines && self.amount.is_none() {
            return Err(Error::invalid(
                "Say what to refund.",
                "order.refund(..) refunds nothing: add .line(line, quantity), .amount(money) or .all()",
            ));
        }
        if self.restock && !self.all && !lines {
            return Err(Error::invalid(
                "Only refunded items can go back to stock.",
                "order.refund(..).restock() puts refunded lines back in stock, and an amount has none: refund .line(line, quantity) or .all(), or drop .restock()",
            ));
        }
        self.lines.sort_by_key(|(line, _)| *line);
        self.lines.dedup_by(|(line, quantity), (kept, total)| {
            let same = line == kept;
            if same {
                *total = total.saturating_add(*quantity);
            }
            same
        });
        Ok(())
    }

    /// The refund `order` already has with this reference.
    pub(crate) async fn recorded(&self, order: &Order) -> laravel::Result<Option<OrderRefund>> {
        OrderRefund::query()
            .filter(
                OrderRefund::order_id.eq(order.id)
                    & OrderRefund::organization_id.eq(current_organization())
                    & OrderRefund::reference.eq(self.reference.clone()),
            )
            .first()
            .await
    }

    /// Records the refund of `order`, as it is now under its lock: its lines, their stock, the
    /// order's statuses, a `Refunded` history row and [`OrderRefunded`]. A refund already
    /// recorded with the reference is returned as it is.
    pub(crate) async fn record(self, mut order: Order) -> laravel::Result<OrderRefund> {
        if let Some(refund) = self.recorded(&order).await? {
            return Ok(refund);
        }
        let (amount, lines) = self.amounts(&order)?;
        let refund = create!(OrderRefund {
            order_id: order.id,
            reference: &self.reference,
            amount,
            restock: self.restock,
            reason: self.reason.as_deref(),
        })
        .await?;
        for &(line, quantity, share) in &lines {
            let refunded = create!(OrderRefundLine {
                refund_id: refund.id,
                order_id: order.id,
                order_line_id: line.id,
                quantity,
                amount: share,
            })
            .await?;
            update!(OrderLine::query().filter(
                OrderLine::id.eq(line.id) & OrderLine::organization_id.eq(current_organization())
            ) {
                refunded_quantity += quantity,
            })
            .await?;
            #[cfg(feature = "inventory")]
            if self.restock {
                restock(&order, line, quantity, refunded.id).await?;
            }
            #[cfg(not(feature = "inventory"))]
            let _ = refunded;
        }
        let refunding: Vec<_> = lines
            .iter()
            .map(|&(line, quantity, _)| (line.id, quantity))
            .collect();
        for line in order.lines.iter_mut() {
            if let Some((_, quantity)) = refunding.iter().find(|(id, _)| *id == line.id) {
                line.refunded_quantity += quantity;
            }
        }

        let refunded = order.refunded.add(amount).map_err(Error::Money)?;
        let fully = refunded == order.paid;
        let shipped = order.fulfilment_status == FulfilmentStatus::Partial && order.all_shipped();
        let row = Order::id.eq(order.id) & Order::organization_id.eq(current_organization());
        order.payment_status = if fully {
            PaymentStatus::Refunded
        } else {
            PaymentStatus::PartlyRefunded
        };
        update!(Order::query().filter(row.clone()) {
            refunded: refunded,
            payment_status: order.payment_status,
            refunded_at: fully.then(laravel::now),
        })
        .await?;
        if shipped {
            order.fulfilment_status = FulfilmentStatus::Fulfilled;
            update!(Order::query().filter(row) {
                fulfilment_status: FulfilmentStatus::Fulfilled,
                fulfilled_at: Some(laravel::now()),
            })
            .await?;
        }
        OrderHistory::record(&order, OrderAction::Refunded, self.reason.as_deref()).await?;
        outbox::record(&OrderRefunded {
            id: outbox::id(),
            order_id: order.id,
            organization_id: order.organization_id,
            number: order.number.clone(),
            refund_id: refund.id,
            amount,
            restocked: self.restock,
        })
        .await?;
        Ok(refund)
    }

    /// What the refund comes to, and each line it refunds with how many and their share, checked
    /// against `order` as it is now.
    fn amounts<'o>(&self, order: &'o Order) -> Result<(Money, Vec<Refunding<'o>>), Error> {
        if order.payment_status == PaymentStatus::Pending {
            return Err(Error::NotPaid);
        }
        let refundable = order.refundable()?;
        let left = |line: &OrderLine| line.quantity - line.refunded_quantity;
        let mut lines = Vec::new();
        if self.all {
            if !refundable.is_positive() {
                return Err(Error::invalid(
                    "This order has nothing left to refund.",
                    "order.refund(..).all() has nothing to refund: order.refundable() is zero",
                ));
            }
            for line in order.lines.iter().filter(|line| left(line) > 0) {
                lines.push((line, left(line), share(line, left(line))?));
            }
        }
        for &(id, quantity) in &self.lines {
            let line = order.line(id).ok_or(Error::LineNotFound { line: id })?;
            if quantity > left(line) {
                let left = left(line);
                return Err(Error::invalid(
                    "That's more of an item than is left to refund.",
                    format!(
                        "order.refund(..).line({id}, {quantity}) is more than the {left} of line {id} left to refund: give {left} at most, as line.quantity - line.refunded_quantity says"
                    ),
                ));
            }
            lines.push((line, quantity, share(line, quantity)?));
        }
        let amount = match self.amount {
            Some(amount) => amount,
            None if self.all => refundable,
            None => Money::sum(lines.iter().map(|(_, _, share)| *share))?,
        };
        if amount.compare(refundable)? == Ordering::Greater {
            return Err(Error::RefundTooLarge { refundable });
        }
        Ok((amount, lines))
    }
}

/// A line a refund takes in, how many of it, and what they cost.
type Refunding<'o> = (&'o OrderLine, i64, Money);

/// What the next `quantity` units of `line` cost: each its share of the line's total, the
/// remainder on the line's last unit.
fn share(line: &OrderLine, quantity: i64) -> Result<Money, Error> {
    let total = line.total.amount;
    let last = if line.refunded_quantity + quantity == line.quantity {
        total % line.quantity
    } else {
        0
    };
    Ok(Money::of_minor(
        total / line.quantity * quantity + last,
        line.total.currency,
    )?)
}

/// Refuses a reason, a refund's or a cancellation's, too long for its column.
pub(crate) fn reason_fits(reason: Option<&str>) -> Result<(), Error> {
    match reason {
        Some(reason) if reason.chars().count() > LONGEST_REASON => Err(Error::invalid(
            format!("A reason can have up to {LONGEST_REASON} characters."),
            format!(
                "The reason given .because(..) is over {LONGEST_REASON} characters: shorten it"
            ),
        )),
        _ => Ok(()),
    }
}

/// The laravel-inventory variant `line` is of, if it's one.
#[cfg(feature = "inventory")]
fn variant_of(line: &OrderLine) -> Option<i64> {
    line.buyable_id
        .as_deref()
        .filter(|_| line.buyable_type.as_deref() == Some(VARIANTS))
        .and_then(|id| id.parse().ok())
}

/// Puts `quantity` of `line` back in stock when its buyable is laravel-inventory's variant, keyed
/// by the refund line `refunded`, so it happens once: at most what the order's sold holds of the
/// variant took off the shelf, less what its lines put back already, so stock that never left
/// isn't added. A variant that's gone moves nothing.
#[cfg(feature = "inventory")]
async fn restock(
    order: &Order,
    line: &OrderLine,
    quantity: i64,
    refunded: i64,
) -> laravel::Result<()> {
    use laravel_inventory::{Inventory, Variant};

    let Some(id) = variant_of(line) else {
        return Ok(());
    };
    let Some(variant) = Variant::query()
        .filter(Variant::id.eq(id) & Variant::organization_id.eq(current_organization()))
        .first()
        .await?
    else {
        return Ok(());
    };
    // Read again, as this refund may have put the variant back on another of the lines.
    let restocked: i64 = OrderLine::query()
        .filter(
            OrderLine::order_id.eq(order.id)
                & OrderLine::organization_id.eq(current_organization()),
        )
        .get()
        .await?
        .iter()
        .filter(|line| variant_of(line) == Some(id))
        .map(|line| line.restocked_quantity)
        .sum();
    let quantity = quantity.min(crate::integrations::inventory::sold(order, id).await? - restocked);
    if quantity < 1 {
        return Ok(());
    }
    Inventory::returned(&variant, quantity)
        .reference(order)
        .key(format!("order-refund-line:{refunded}"))
        .await?;
    update!(OrderLine::query().filter(
        OrderLine::id.eq(line.id) & OrderLine::organization_id.eq(current_organization())
    ) {
        restocked_quantity += quantity,
    })
    .await?;
    Ok(())
}
