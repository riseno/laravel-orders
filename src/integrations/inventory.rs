//! The `inventory` feature: an order holds stock, taken over from its cart at checkout, sold when
//! it's paid and given back when it's cancelled.

use laravel_inventory::HoldsStock;

use crate::Order;

/// An order holds stock as a cart does, under its own id, so the cart's holds move to it in the
/// checkout's transaction.
///
/// ```no_run
/// use laravel_inventory::HoldsStock;
/// use laravel_orders::prelude::*;
///
/// # async fn example(order: Order) -> laravel::Result<()> {
/// let sold = order.commit().await?;   // its holds, sold
/// # Ok(()) }
/// ```
impl HoldsStock for Order {}
