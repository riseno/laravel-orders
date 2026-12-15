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
/// (`order.commit_discounts()`). A sibling whose provider isn't registered holds nothing.
pub(crate) async fn paid(order: &Order) -> laravel::Result<()> {
    #[cfg(not(any(feature = "inventory", feature = "discount")))]
    let _ = order;
    #[cfg(feature = "inventory")]
    inventory::commit(order).await?;
    #[cfg(feature = "discount")]
    discount::commit(order).await?;
    Ok(())
}

/// What the sibling packages do when unpaid `order` is cancelled or expires, in its
/// transaction: with `inventory` its holds are released (`order.release()`), with `discount` its
/// code reservations (`order.release_discounts()`). A sibling whose provider isn't registered
/// holds nothing.
#[allow(dead_code, reason = "step 4 calls it from cancel and orders:expire")]
pub(crate) async fn released(order: &Order) -> laravel::Result<()> {
    #[cfg(not(any(feature = "inventory", feature = "discount")))]
    let _ = order;
    #[cfg(feature = "inventory")]
    inventory::release(order).await?;
    #[cfg(feature = "discount")]
    discount::release(order).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::{cluster, usd};
    use crate::{NewLine, NewOrder};

    async fn placed() -> Order {
        Order::place(
            NewOrder::new()
                .customer(42)
                .line(NewLine::new("Shirt", usd("19.00")).quantity(2)),
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn without_the_siblings_providers_releasing_does_nothing() {
        let cluster = cluster(1).await;
        cluster
            .on(0, async || released(&placed().await).await.unwrap())
            .await;
    }

    #[cfg(feature = "inventory")]
    #[tokio::test]
    async fn releasing_gives_back_the_holds() {
        use laravel_inventory::{HoldsStock, InventoryServiceProvider, testing};

        let cluster = crate::common::cluster_of(1, |app| {
            app.with_providers(|providers| {
                providers.add(InventoryServiceProvider::new());
                providers.add(crate::OrdersServiceProvider::new());
            })
        })
        .await;
        cluster
            .on(0, async || {
                let variant = testing::variant(10).await;
                let order = placed().await;
                order.hold(&variant, 2).await.unwrap();
                testing::assert_held(&variant, 2).await;
                released(&order).await.unwrap();
                testing::assert_held(&variant, 0).await;
                testing::assert_available(&variant, 10).await;
            })
            .await;
    }

    #[cfg(feature = "discount")]
    #[tokio::test]
    async fn releasing_gives_back_the_codes() {
        use laravel_discount::{Discount, DiscountServiceProvider, RedeemsDiscounts, testing};

        let cluster = crate::common::cluster_of(1, |app| {
            app.with_providers(|providers| {
                providers.add(DiscountServiceProvider::new());
                providers.add(crate::OrdersServiceProvider::new());
            })
        })
        .await;
        cluster
            .on(0, async || {
                let discount = Discount::code("SUMMER10").percent(10).await.unwrap();
                let pricing =
                    Discount::price(testing::basket([("TSHIRT", 2, "19.00")]).code("summer10"))
                        .await
                        .unwrap();
                let order = placed().await;
                order.reserve_discounts(&pricing).await.unwrap();
                testing::assert_uses(&discount, 1).await;
                released(&order).await.unwrap();
                testing::assert_uses(&discount, 0).await;
            })
            .await;
    }
}
