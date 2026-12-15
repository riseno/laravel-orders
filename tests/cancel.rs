//! Cancelling an order before it ships: an unpaid one gives its holds and codes back, a paid one
//! is refunded in full. And `orders:expire`, cancelling the unpaid orders whose time ran out,
//! each once however many servers run it.

mod common;

use common::{Cluster, cluster_of, error, events, past, usd};
use laravel::db::{self, col, values};
use laravel::foundation::Providers;
use laravel::testing::prelude::*;
use laravel::time::SignedDuration;
use laravel_orders::prelude::*;
use laravel_orders::{OrderCancelled, PendingCancel};

/// The package's provider, after those of the siblings its features take, as an app has them, so
/// cancelling and expiring release what the siblings keep.
fn providers(providers: &mut Providers) {
    #[cfg(feature = "inventory")]
    providers.add(laravel_inventory::InventoryServiceProvider::new());
    #[cfg(feature = "discount")]
    providers.add(laravel_discount::DiscountServiceProvider::new());
    providers.add(OrdersServiceProvider::new());
}

/// `n` servers with [`providers`] on a new database.
async fn cluster(n: usize) -> Cluster {
    cluster_of(n, |app| app.with_providers(providers)).await
}

fn shirt() -> NewLine {
    NewLine::new("Shirt", usd("19.00"))
}

/// An unpaid order of two shirts, 38.00.
async fn placed() -> Order {
    Order::place(NewOrder::new().line(shirt().quantity(2)))
        .await
        .unwrap()
}

/// `order`'s total, through Stripe.
fn stripe(order: &Order) -> Payment {
    Payment::new("stripe", format!("pi_{}", order.id), order.total)
}

/// `order` as it's saved now, with its lines.
async fn reread(order: &Order) -> Order {
    Order::find_by_number(&order.number).await.unwrap()
}

/// The customer's message of the `Error::Invalid` `cancel` is refused with.
async fn invalid(cancel: PendingCancel<'_>) -> String {
    let refused = error(&cancel.await.unwrap_err());
    assert!(matches!(refused, Error::Invalid { .. }), "{refused:?}");
    refused.message()
}

/// How many orders `orders:expire` said it expired (on stderr, as a success), run on `app`.
async fn expire(app: Application) -> u64 {
    let run = app.command("orders:expire").await;
    run.assert_successful();
    let output = run.error_output();
    output
        .split_once("Expired ")
        .and_then(|(_, expired)| expired.split_whitespace().next())
        .and_then(|expired| expired.parse().ok())
        .unwrap_or_else(|| panic!("no count in {output:?}"))
}

/// The `OrderCancelled` events, as `(order, expired, reason)`.
async fn cancelled() -> Vec<(i64, bool, Option<String>)> {
    events::<OrderCancelled>()
        .await
        .into_iter()
        .map(|event| (event.order_id, event.expired, event.reason))
        .collect()
}

#[tokio::test]
async fn cancelling_an_unpaid_order_cancels_it() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let mut order = placed().await;
            let cancelled_order = order.cancel().because("Customer asked").await.unwrap();
            assert_eq!(cancelled_order.cancelled_at, order.cancelled_at);
            order
                .assert_cancelled()
                .assert_payment(PaymentStatus::Pending);
            assert_eq!(
                (order.cancel_reason.as_deref(), order.is_expired()),
                (Some("Customer asked"), false)
            );
            let history = order.history().await.unwrap();
            assert_eq!(
                history
                    .iter()
                    .map(|change| (change.action, change.note.as_deref()))
                    .collect::<Vec<_>>(),
                [
                    (OrderAction::Placed, None),
                    (OrderAction::Cancelled, Some("Customer asked"))
                ]
            );
            assert_eq!(
                cancelled().await,
                [(order.id, false, Some("Customer asked".to_owned()))]
            );
        })
        .await;
}

#[tokio::test]
async fn two_servers_cancelling_at_once_cancel_it_once() {
    let cluster = cluster(2).await;
    let order = cluster.on(0, placed).await;
    let cancels = cluster
        .race(2, |_| {
            let mut order = order.clone();
            Box::pin(async move { order.cancel().await.map(|_| ()) })
        })
        .await;
    let refused: Vec<_> = cancels
        .iter()
        .filter_map(|cancel| cancel.as_ref().err())
        .map(error)
        .collect();
    assert_eq!(refused, [Error::Cancelled]);
    cluster
        .on(1, async || {
            order
                .assert_history(&[OrderAction::Placed, OrderAction::Cancelled])
                .await;
            assert_eq!(cancelled().await.len(), 1);
        })
        .await;
}

#[tokio::test]
async fn a_shipped_line_cant_be_cancelled() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let mut order = placed().await;
            order.mark_paid(stripe(&order)).await.unwrap();
            let line = order.lines[0].id;
            order.fulfil().line(line, 1).await.unwrap();
            let refused = order.cancel().refund("re_1").await.unwrap_err();
            assert_eq!(error(&refused), Error::NotCancellable);
            assert!(!reread(&order).await.is_cancelled());
            assert!(order.refunds().await.unwrap().is_empty());
        })
        .await;
}

#[tokio::test]
async fn cancelling_a_paid_order_refunds_what_was_left() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let mut order = placed().await;
            order.mark_paid(stripe(&order)).await.unwrap();
            assert_eq!(
                invalid(order.cancel()).await,
                "This order was paid, so cancelling it refunds it."
            );
            assert_eq!(
                invalid(order.cancel().refund(" ")).await,
                "A refund needs its reference from the payment gateway."
            );
            assert_eq!(
                invalid(order.cancel().refund("re_2").because("r".repeat(256))).await,
                "A reason can have up to 255 characters."
            );
            let line = order.lines[0].id;
            order.refund("re_1").line(line, 1).await.unwrap();
            assert_eq!(
                invalid(order.cancel().refund("re_1")).await,
                "That refund was already recorded."
            );
            assert!(!order.is_cancelled());

            order
                .cancel()
                .because("Out of stock")
                .refund("re_2")
                .await
                .unwrap();
            order
                .assert_cancelled()
                .assert_payment(PaymentStatus::Refunded);
            assert!(order.refunded_at.is_some());
            assert_eq!(
                (order.refunded, order.lines[0].refunded_quantity),
                (usd("38.00"), 2)
            );
            let refund = order.refunds().await.unwrap().pop().unwrap();
            assert_eq!(
                (
                    refund.reference.as_str(),
                    refund.amount,
                    refund.restock,
                    refund.reason.as_deref()
                ),
                ("re_2", usd("19.00"), true, Some("Out of stock"))
            );
            order
                .assert_history(&[
                    OrderAction::Placed,
                    OrderAction::Paid,
                    OrderAction::Refunded,
                    OrderAction::Refunded,
                    OrderAction::Cancelled,
                ])
                .await;
            assert_eq!(
                cancelled().await,
                [(order.id, false, Some("Out of stock".to_owned()))]
            );
        })
        .await;
}

#[tokio::test]
async fn expiry_runs_every_minute() {
    let cluster = cluster(1).await;
    let list = cluster.apps[0].command("schedule:list --json").await;
    list.assert_successful();
    let tasks: Vec<serde_json::Value> = serde_json::from_str(list.output()).unwrap();
    assert!(
        tasks.iter().any(|task| {
            task["command"]
                .as_str()
                .is_some_and(|command| command.ends_with("orders:expire"))
                && task["expression"] == "* * * * *"
        }),
        "{tasks:#?}"
    );
}

#[tokio::test]
async fn two_servers_expiring_at_once_expire_each_order_once() {
    let cluster = cluster(2).await;
    let orders = cluster
        .on(0, async || {
            let mut orders = Vec::new();
            for _ in 0..20 {
                let order = placed().await;
                past(&order).await;
                orders.push(order);
            }
            orders
        })
        .await;
    let runs: Vec<_> = (0..4)
        .map(|i| tokio::spawn(expire(cluster.apps[i % 2].clone())))
        .collect();
    let mut expired = 0;
    for run in runs {
        expired += run.await.unwrap();
    }
    assert_eq!(expired, 20);
    cluster
        .on(1, async || {
            for order in &orders {
                let order = reread(order).await;
                order
                    .assert_cancelled()
                    .assert_payment(PaymentStatus::Pending);
                assert!(order.is_expired());
                order
                    .assert_history(&[OrderAction::Placed, OrderAction::Expired])
                    .await;
            }
            let events = cancelled().await;
            assert_eq!(events.len(), 20);
            assert!(
                events
                    .iter()
                    .all(|(_, expired, reason)| *expired && reason.is_none())
            );
        })
        .await;
}

#[tokio::test]
async fn expiry_keeps_the_paid_the_waiting_and_the_cancelled() {
    let cluster = cluster(1).await;
    let kept = cluster
        .on(0, async || {
            // Paid as its time ran out: the payment's write came first.
            let mut paid = placed().await;
            paid.mark_paid(stripe(&paid)).await.unwrap();
            past(&paid).await;
            let waiting = placed().await;
            let mut cancelled = placed().await;
            cancelled.cancel().await.unwrap();
            past(&cancelled).await;
            let never = Order::place(NewOrder::new().line(shirt()))
                .never_expires()
                .await
                .unwrap();
            [paid, waiting, cancelled, never]
        })
        .await;
    assert_eq!(expire(cluster.apps[0].clone()).await, 0);
    cluster
        .on(0, async || {
            for order in &kept {
                assert!(!reread(order).await.is_expired());
            }
        })
        .await;
}

#[tokio::test]
async fn an_order_of_a_shop_that_pays_within_0_minutes_never_expires() {
    let cluster = cluster_of(1, |app| {
        app.with_env("ORDERS_PAY_WITHIN_MINUTES", "0")
            .with_providers(providers)
    })
    .await;
    let order = cluster.on(0, placed).await;
    assert_eq!(order.expires_at, None);
    assert_eq!(expire(cluster.apps[0].clone()).await, 0);
}

#[tokio::test]
async fn expiry_reads_past_orders_in_batches_until_none_are_left() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            for _ in 0..501 {
                placed().await;
            }
            db::table("orders")
                .filter(col("organization_id").eq(0))
                .update(values! { expires_at: laravel::now() - SignedDuration::from_hours(1) })
                .await
                .unwrap();
        })
        .await;
    assert_eq!(expire(cluster.apps[0].clone()).await, 501);
    assert_eq!(expire(cluster.apps[0].clone()).await, 0);
}

#[tokio::test]
async fn an_order_that_fails_to_expire_is_logged_and_the_rest_expire() {
    let cluster = cluster(1).await;
    let (broken, fine) = cluster
        .on(0, async || {
            let (broken, fine) = (placed().await, placed().await);
            past(&broken).await;
            past(&fine).await;
            // An address no Order reads, so expiring it fails after its update.
            db::table("orders")
                .filter(col("id").eq(broken.id))
                .update(values! { shipping_address: db::Json(serde_json::json!({})) })
                .await
                .unwrap();
            (broken, fine)
        })
        .await;
    let run = cluster.apps[0].command("orders:expire").await;
    run.assert_failed();
    let output = run.error_output();
    assert!(output.contains("Expired 1 order."), "{output}");
    assert!(output.contains("1 order couldn't expire"), "{output}");
    cluster
        .on(0, async || {
            assert!(reread(&fine).await.is_expired());
            let unexpired = db::table("orders")
                .filter(col("id").eq(broken.id) & col("expired_at").is_null())
                .value::<i64>("id")
                .await
                .unwrap();
            assert_eq!(unexpired, Some(broken.id), "its update rolled back");
        })
        .await;
}

#[cfg(feature = "testing")]
#[tokio::test]
async fn an_order_expired_now_expires_on_the_next_run() {
    let cluster = cluster(1).await;
    let (due, waiting, paid) = cluster
        .on(0, async || {
            let (due, waiting, mut paid) = (placed().await, placed().await, placed().await);
            paid.mark_paid(stripe(&paid)).await.unwrap();
            due.expire_now().await.unwrap();
            paid.expire_now().await.unwrap();
            (due, waiting, paid)
        })
        .await;
    assert_eq!(expire(cluster.apps[0].clone()).await, 1);
    cluster
        .on(0, async || {
            assert!(reread(&due).await.is_expired());
            assert!(!reread(&waiting).await.is_cancelled());
            assert_eq!(reread(&paid).await.expires_at, None, "a paid order is left");
        })
        .await;
}

#[cfg(feature = "organization")]
mod shops {
    use laravel::auth::{Authenticatable, RememberToken};
    use laravel::db::{self, values};
    use laravel::hash::PasswordHash;
    use laravel::model::model;
    use laravel_orders::prelude::*;
    use laravel_organization::prelude::*;
    use laravel_organization::{Organization, OrganizationServiceProvider};

    use super::{cancelled, common, expire, placed, reread};

    #[model]
    #[derive(Authenticatable)]
    pub struct User {
        pub id: i64,
        pub email: String,
        #[serde(skip)]
        pub password: PasswordHash,
        #[serde(skip)]
        pub remember_token: Option<RememberToken>,
    }

    impl HasOrganizations for User {}

    /// One server with laravel-organization's guard on, and the shops Bow and Leith.
    async fn shops() -> (common::Cluster, [Organization; 2]) {
        let cluster = common::cluster_of(1, |app| {
            app.with_env("ORGANIZATION_PROJECTS", "false")
                .with_providers(|providers| {
                    providers.add(OrganizationServiceProvider::<User>::new());
                    super::providers(providers);
                })
        })
        .await;
        let shops = [
            common::organization(1, "Bow"),
            common::organization(2, "Leith"),
        ];
        cluster
            .on(0, async || {
                for shop in &shops {
                    db::table("organizations")
                        .insert(values! {
                            id: shop.id,
                            owner_id: 1,
                            name: shop.name.as_str(),
                            slug: shop.slug.as_str(),
                            created_at: laravel::now(),
                            updated_at: laravel::now(),
                        })
                        .await
                        .unwrap();
                }
            })
            .await;
        (cluster, shops)
    }

    #[tokio::test]
    async fn expiry_expires_each_shops_orders_in_its_shop() {
        let (cluster, shops) = shops().await;
        let orders = cluster
            .on(0, async || {
                let mut orders = Vec::new();
                for shop in &shops {
                    let order = shop
                        .execute(|| async {
                            let order = placed().await;
                            common::past(&order).await;
                            Ok(order)
                        })
                        .await
                        .unwrap();
                    orders.push(order);
                }
                orders
            })
            .await;
        assert_eq!(expire(cluster.apps[0].clone()).await, 2);
        cluster
            .on(0, async || {
                for (shop, order) in shops.iter().zip(&orders) {
                    shop.execute(|| async {
                        let order = reread(order).await;
                        assert!(order.is_expired());
                        order
                            .assert_history(&[OrderAction::Placed, OrderAction::Expired])
                            .await;
                        Ok(())
                    })
                    .await
                    .unwrap();
                }
                assert_eq!(cancelled().await.len(), 2);
            })
            .await;
    }

    #[cfg(feature = "inventory")]
    #[tokio::test]
    async fn expiry_releases_the_holds_in_its_shop() {
        use laravel_inventory::{HoldsStock, testing};

        let (cluster, shops) = shops().await;
        let leith = &shops[1];
        let variant = cluster
            .on(0, async || {
                leith
                    .execute(|| async {
                        let variant = testing::variant(10).await;
                        let order = placed().await;
                        order.hold(&variant, 2).await?;
                        common::past(&order).await;
                        Ok(variant)
                    })
                    .await
                    .unwrap()
            })
            .await;
        assert_eq!(expire(cluster.apps[0].clone()).await, 1);
        cluster
            .on(0, async || {
                leith
                    .execute(|| async {
                        testing::assert_held(&variant, 0).await;
                        testing::assert_available(&variant, 10).await;
                        Ok(())
                    })
                    .await
                    .unwrap();
            })
            .await;
    }
}

#[cfg(feature = "inventory")]
mod stock {
    use laravel_inventory::{HoldsStock, MovementReason, testing};
    use laravel_orders::prelude::*;

    use super::{cluster, placed, shirt, stripe};

    #[tokio::test]
    async fn cancelling_a_paid_order_restocks_it() {
        let cluster = cluster(1).await;
        cluster
            .on(0, async || {
                let variant = testing::variant(10).await;
                let mut order = Order::place(
                    NewOrder::new().line(
                        shirt()
                            .quantity(3)
                            .buyable("inventory_variants", variant.id),
                    ),
                )
                .await
                .unwrap();
                order.hold(&variant, 3).await.unwrap();
                order.mark_paid(stripe(&order)).await.unwrap();
                testing::assert_available(&variant, 7).await;
                order.cancel().refund("re_1").await.unwrap();
                testing::assert_moved(&variant, MovementReason::Return, 3).await;
                testing::assert_available(&variant, 10).await;
                assert_eq!(order.lines[0].restocked_quantity, 3);
            })
            .await;
    }

    #[tokio::test]
    async fn cancelling_an_unpaid_order_releases_its_holds() {
        let cluster = cluster(1).await;
        cluster
            .on(0, async || {
                let variant = testing::variant(10).await;
                let mut order = placed().await;
                order.hold(&variant, 2).await.unwrap();
                testing::assert_held(&variant, 2).await;
                order.cancel().await.unwrap();
                testing::assert_held(&variant, 0).await;
                testing::assert_available(&variant, 10).await;
            })
            .await;
    }
}

#[cfg(feature = "discount")]
mod codes {
    use laravel_discount::{Discount, RedeemsDiscounts, testing};

    use super::{cluster, placed};

    #[tokio::test]
    async fn cancelling_an_unpaid_order_releases_its_codes() {
        let cluster = cluster(1).await;
        cluster
            .on(0, async || {
                let summer = Discount::code("SUMMER10").percent(10).await.unwrap();
                let mut order = placed().await;
                let basket = testing::basket([("TSHIRT", 2, "19.00")]).code("SUMMER10");
                let pricing = Discount::price(basket).await.unwrap();
                order.reserve_discounts(&pricing).await.unwrap();
                testing::assert_uses(&summer, 1).await;
                order.cancel().await.unwrap();
                testing::assert_uses(&summer, 0).await;
            })
            .await;
    }
}
