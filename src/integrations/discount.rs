//! The `discount` feature: an order reserves its cart's codes when it's placed, redeems them when
//! it's paid and gives them back when it's cancelled.

use laravel_discount::{DiscountConfig, RedeemsDiscounts};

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

/// Redeems `order`'s codes; without laravel-discount's provider it reserves none.
pub(super) async fn commit(order: &Order) -> laravel::Result<()> {
    if registered() {
        order.commit_discounts().await?;
    }
    Ok(())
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
