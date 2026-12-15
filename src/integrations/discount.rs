//! The `discount` feature: an order reserves its cart's codes when it's placed, redeems them when
//! it's paid and gives them back when it's cancelled.

use std::collections::HashSet;

use laravel::model::Model;
use laravel_discount::{
    DiscountConfig, DiscountError, RedeemsDiscounts, Redemption, RedemptionStatus,
};

use crate::Order;

/// An order redeems codes as laravel-discount's sources do, under its own id.
///
/// ```no_run
/// use laravel_discount::RedeemsDiscounts;
/// use laravel_orders::prelude::*;
///
/// # async fn example(order: Order) -> laravel::Result<()> {
/// let redeemed = order.commit_discounts().await?;
/// # Ok(()) }
/// ```
impl RedeemsDiscounts for Order {}

/// Redeems `order`'s codes, and returns those whose reservation ran out first: the payment is
/// recorded all the same. laravel-discount redeems an order's codes all or none, so one that ran
/// out leaves the rest reserved until they run out too, and names them all. Without
/// laravel-discount's provider it reserves none.
pub(super) async fn commit(order: &Order) -> laravel::Result<Vec<String>> {
    if !registered() {
        return Ok(vec![]);
    }
    if let Err(error) = order.commit_discounts().await
        && !error.is_reservation_expired()
    {
        return Err(error);
    }
    let redemptions = Redemption::query()
        .filter(Redemption::source_type.eq(Order::META.table) & Redemption::source_id.eq(order.id))
        .order_by(Redemption::id.desc())
        .get()
        .await?;
    // The latest redemption of a discount is what the order has of it.
    let mut discounts = HashSet::new();
    let mut lapsed: Vec<_> = redemptions
        .into_iter()
        .filter(|redemption| discounts.insert(redemption.discount_id))
        .filter(|redemption| {
            matches!(
                redemption.status,
                RedemptionStatus::Reserved | RedemptionStatus::Expired
            )
        })
        .filter_map(|redemption| redemption.code)
        .collect();
    lapsed.sort_unstable();
    Ok(lapsed)
}

/// Gives back `order`'s code reservations; without laravel-discount's provider it reserves none.
pub(super) async fn release(order: &Order) -> laravel::Result<()> {
    if registered() {
        order.release_discounts().await?;
    }
    Ok(())
}

/// Whether laravel-discount's provider is registered, with its tables.
fn registered() -> bool {
    laravel::config().get::<DiscountConfig>().is_some()
}
