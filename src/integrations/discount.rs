//! The `discount` feature: an order reserves its cart's codes when it's placed, redeems them when
//! it's paid and gives them back when it's cancelled.

use laravel_discount::RedeemsDiscounts;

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
