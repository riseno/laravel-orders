//! The `inventory` feature: an order holds stock, taken over from its cart at checkout, sold when
//! it's paid and given back when it's cancelled.

use laravel_inventory::{HoldsStock, InventoryConfig};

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

/// Sells `order`'s holds; without laravel-inventory's provider it holds none.
pub(super) async fn commit(order: &Order) -> laravel::Result<()> {
    if registered() {
        order.commit().await?;
    }
    Ok(())
}

/// Gives back `order`'s holds; without laravel-inventory's provider it holds none.
pub(super) async fn release(order: &Order) -> laravel::Result<()> {
    if registered() {
        order.release().await?;
    }
    Ok(())
}

/// Whether laravel-inventory's provider is registered, with its tables.
fn registered() -> bool {
    laravel::config().get::<InventoryConfig>().is_some()
}
