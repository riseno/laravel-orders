//! A shop with every sibling: carts with stock, a code and shipping become orders, and one is paid,
//! shipped, then refunded with its stock back, one is cancelled, and one is left to expire, each
//! giving back its stock and code.

#![cfg(all(
    feature = "cart",
    feature = "inventory",
    feature = "discount",
    feature = "shipping"
))]

mod common;

use common::{Cluster, cluster_of, past, usd};
use laravel::testing::prelude::*;
use laravel_cart::{Cart, CartServiceProvider, Checkout};
use laravel_discount::{Discount, DiscountServiceProvider};
use laravel_inventory::{InventoryServiceProvider, MovementReason, Variant, testing};
use laravel_orders::prelude::*;
use laravel_shipping_calculator::ShippingServiceProvider;

/// A server with the package and its siblings, shipping by the `fake` driver: Standard at 5.00
/// and Express at 15.00.
async fn shop() -> Cluster {
    cluster_of(1, |app| {
        app.with_envs([
            ("SHIPPING_DRIVER", "fake"),
            ("SHIPPING_FALLBACK", "none"),
            ("SHIPPING_CACHE_MINUTES", "0"),
        ])
        .with_providers(|providers| {
            providers.add(InventoryServiceProvider::new());
            providers.add(DiscountServiceProvider::new());
            providers.add(ShippingServiceProvider::new());
            providers.add(OrdersServiceProvider::new());
            providers.add(CartServiceProvider::new());
        })
    })
    .await
}

/// `customer`'s cart of two `shirt`s at 10.00, with SUMMER10 and Express shipping, checked out.
async fn check_out(customer: i64, shirt: &Variant) -> Order {
    let mut cart = Cart::for_user(customer).await.unwrap();
    cart.add(shirt, 2).await.unwrap();
    cart.apply_code("summer10").await.unwrap();
    cart.ship_to(laravel_shipping_calculator::Address::new("GB").city("London"))
        .await
        .unwrap();
    let express = cart.shipping_options().await.unwrap().options[1].clone();
    cart.choose_shipping(&express.id).await.unwrap();
    cart.checkout(async |checkout: Checkout| Order::place(checkout).await)
        .await
        .unwrap()
}

#[tokio::test]
async fn orders_are_sold_shipped_refunded_cancelled_and_expired_with_their_stock_and_codes() {
    let cluster = shop().await;
    let (shirt, summer, unpaid) = cluster
        .on(0, async || {
            let shirt = testing::variant(10).await;
            let summer = Discount::code("SUMMER10").percent(10).await.unwrap();

            let mut sold = check_out(1, &shirt).await;
            assert_eq!(
                (sold.subtotal, sold.discount, sold.shipping, sold.total),
                (usd("20.00"), usd("2.00"), usd("15.00"), usd("33.00"))
            );
            testing::assert_held(&shirt, 2).await;
            sold.mark_paid(Payment::new("stripe", "pi_1", sold.total))
                .await
                .unwrap();
            testing::assert_held(&shirt, 0).await;
            testing::assert_available(&shirt, 8).await;
            laravel_discount::testing::assert_redeemed(&sold, &["SUMMER10"]).await;
            sold.fulfil().all().await.unwrap();
            sold.refund("re_1")
                .all()
                .restock()
                .because("Returned")
                .await
                .unwrap();
            sold.assert_payment(PaymentStatus::Refunded)
                .assert_fulfilment(FulfilmentStatus::Fulfilled)
                .assert_history(&[
                    OrderAction::Placed,
                    OrderAction::Paid,
                    OrderAction::Fulfilled,
                    OrderAction::Refunded,
                ])
                .await;
            assert_eq!(sold.refunded, usd("33.00"), "shipping too");
            testing::assert_moved(&shirt, MovementReason::Return, 2).await;
            testing::assert_available(&shirt, 10).await;

            let mut cancelled = check_out(2, &shirt).await;
            testing::assert_held(&shirt, 2).await;
            laravel_discount::testing::assert_uses(&summer, 2).await;
            cancelled.cancel().because("Changed my mind").await.unwrap();
            testing::assert_held(&shirt, 0).await;
            laravel_discount::testing::assert_uses(&summer, 1).await;

            let unpaid = check_out(3, &shirt).await;
            testing::assert_held(&shirt, 2).await;
            past(&unpaid).await;
            (shirt, summer, unpaid)
        })
        .await;
    cluster.apps[0]
        .command("orders:expire")
        .await
        .assert_successful();
    cluster
        .on(0, async || {
            let unpaid = Order::find_by_number(&unpaid.number).await.unwrap();
            assert!(unpaid.is_expired());
            unpaid
                .assert_history(&[OrderAction::Placed, OrderAction::Expired])
                .await;
            testing::assert_held(&shirt, 0).await;
            testing::assert_available(&shirt, 10).await;
            laravel_discount::testing::assert_uses(&summer, 1).await;
            laravel_discount::testing::assert_redeemed(&unpaid, &[]).await;
        })
        .await;
}
