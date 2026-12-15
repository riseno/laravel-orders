//! The `inventory` feature: an order holds stock, taken over from its cart at checkout, sold when
//! it's paid and given back when it's cancelled.

use std::collections::HashSet;

use laravel::model::Model;
use laravel_inventory::{Hold, HoldStatus, HoldsStock, InventoryConfig, InventoryError};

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

/// Sells `order`'s holds, each that's still active, and returns those that ran out first, as
/// `(variant_id, quantity)`: the payment is recorded all the same. The latest hold of a variant
/// is what the order keeps of it; one of a variant that isn't tracked kept nothing. Without
/// laravel-inventory's provider it holds none.
pub(super) async fn commit(order: &Order) -> laravel::Result<Vec<(i64, i64)>> {
    if !registered() {
        return Ok(vec![]);
    }
    let holds = Hold::query()
        .filter(Hold::owner_type.eq(Order::META.table) & Hold::owner_id.eq(order.id))
        .order_by(Hold::id.desc())
        .get()
        .await?;
    let mut variants = HashSet::new();
    let mut latest: Vec<_> = holds
        .into_iter()
        .filter(|hold| variants.insert(hold.variant_id))
        .collect();
    // Stock rows locked in one order, as laravel-inventory locks them, so two payments can't
    // deadlock.
    latest.sort_by_key(|hold| hold.stock_level_id);
    let mut lapsed = Vec::new();
    for hold in latest {
        let ran_out = match hold.status {
            HoldStatus::Active => match hold.commit().await {
                Ok(_) => false,
                Err(error) if error.is_hold_expired() => true,
                Err(error) => return Err(error),
            },
            status => status == HoldStatus::Expired,
        };
        if ran_out && hold.counted {
            lapsed.push((hold.variant_id, hold.quantity));
        }
    }
    lapsed.sort_unstable();
    Ok(lapsed)
}

/// How many of `variant` `order`'s sold holds took off the shelf: the most a refund can put back.
pub(crate) async fn sold(order: &Order, variant: i64) -> laravel::Result<i64> {
    let holds = Hold::query()
        .filter(
            Hold::owner_type.eq(Order::META.table)
                & Hold::owner_id.eq(order.id)
                & Hold::variant_id.eq(variant)
                & Hold::status.eq(HoldStatus::Committed)
                & Hold::counted.eq(true),
        )
        .get()
        .await?;
    Ok(holds.iter().map(|hold| hold.quantity).sum())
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
