//! What the package takes from sibling packages: laravel-organization's current organization;
//! with `cart`, laravel-cart's checkout, which an order is placed from; with `inventory`,
//! laravel-inventory's stock holds, which an order takes over from its cart; with `discount`,
//! laravel-discount's code reservations, the same way; and with `shipping`,
//! laravel-shipping-calculator's option, which an order confirms.

#[cfg(feature = "cart")]
pub(crate) mod cart;
#[cfg(feature = "discount")]
mod discount;
#[cfg(feature = "inventory")]
mod inventory;
pub(crate) mod organization;
#[cfg(all(feature = "cart", feature = "shipping"))]
pub(crate) mod shipping;

use crate::Order;

/// What the sibling packages do when `order` is paid, in the payment's transaction: with
/// `inventory` its holds are sold (`order.commit()`), with `discount` its codes redeemed
/// (`order.commit_discounts()`).
// ponytail: a no-op until step 3 fills it in and calls it from mark_paid.
#[allow(
    dead_code,
    clippy::unused_async,
    reason = "step 3 fills it in and calls it"
)]
pub(crate) async fn paid(_order: &Order) -> laravel::Result<()> {
    Ok(())
}

/// What the sibling packages do when unpaid `order` is cancelled or expires, in its
/// transaction: with `inventory` its holds are released (`order.release()`), with `discount` its
/// code reservations (`order.release_discounts()`).
// ponytail: a no-op until step 3 fills it in; step 4 calls it from cancel and orders:expire.
#[allow(
    dead_code,
    clippy::unused_async,
    reason = "step 3 fills it in, step 4 calls it"
)]
pub(crate) async fn released(_order: &Order) -> laravel::Result<()> {
    Ok(())
}
