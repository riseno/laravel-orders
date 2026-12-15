//! Placing an order from the app's own lines: what it keeps, how it's numbered on any number of
//! servers, how long it waits for payment, and the event it writes.

mod common;

use std::sync::atomic::{AtomicU64, Ordering};

use common::{Cluster, cluster, cluster_of, error, usd};
use laravel::time::{SignedDuration, tz::TimeZone};
use laravel_orders::prelude::*;
use laravel_orders::{OrderPlaced, Outbox};

/// `n` servers with `env` set and the provider `provider` makes.
async fn cluster_with(
    n: usize,
    env: &'static [(&'static str, &'static str)],
    provider: fn() -> OrdersServiceProvider,
) -> Cluster {
    cluster_of(n, |app| {
        app.with_envs(env.iter().copied())
            .with_providers(|providers| {
                providers.add(provider());
            })
    })
    .await
}

fn shirt() -> NewLine {
    NewLine::new("Shirt", usd("19.00"))
}

async fn place() -> Order {
    Order::place(NewOrder::new().customer(42).line(shirt()))
        .await
        .unwrap()
}

/// How long `order` waits for payment, `None` when it never expires.
fn waits(order: &Order) -> Option<SignedDuration> {
    order
        .expires_at
        .map(|expires_at| expires_at.duration_since(order.created_at))
}

/// Whether `waited` is `expected`, give or take the seconds between the app's clock and the
/// database's.
fn about(waited: Option<SignedDuration>, expected: SignedDuration) -> bool {
    waited.is_some_and(|waited| (waited - expected).abs() < SignedDuration::from_secs(60))
}

#[tokio::test]
async fn an_order_keeps_its_lines_and_totals_as_they_were() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let home = Address::new("GB").name("Ada Lovelace").city("London");
            let order = Order::place(
                NewOrder::new()
                    .customer(42)
                    .email("ada@example.com")
                    .line(
                        shirt()
                            .quantity(2)
                            .sku("SHIRT-M")
                            .buyable("inventory_variants", 7)
                            .option("size", "M")
                            .discount(usd("3.80")),
                    )
                    .line(NewLine::new("Mug", usd("8.50")))
                    .shipping(ShippingMethod::new("Standard", usd("4.00")).carrier("Royal Mail"))
                    .ship_to(home.clone())
                    .bill_to(home.clone()),
            )
            .await
            .unwrap();

            assert_eq!(order.number, "#1001");
            assert_eq!(order.customer_id.as_deref(), Some("42"));
            assert_eq!(order.email.as_deref(), Some("ada@example.com"));
            assert_eq!(order.currency.code(), "USD");
            assert_eq!(order.shipping_address.as_deref(), Some(&home));
            assert_eq!(order.billing_address.as_deref(), Some(&home));
            assert_eq!(
                order.shipping_method.as_deref(),
                Some(&ShippingMethod::new("Standard", usd("4.00")).carrier("Royal Mail"))
            );
            assert_eq!(
                (
                    order.subtotal,
                    order.discount,
                    order.shipping,
                    order.paid,
                    order.refunded
                ),
                (
                    usd("46.50"),
                    usd("3.80"),
                    usd("4.00"),
                    usd("0.00"),
                    usd("0.00")
                )
            );
            order
                .assert_total(usd("46.70"))
                .assert_payment(PaymentStatus::Pending)
                .assert_fulfilment(FulfilmentStatus::Unfulfilled)
                .assert_history(&[OrderAction::Placed])
                .await;
            assert!(!order.is_cancelled() && !order.is_expired());

            let [shirts, mug] = &order.lines[..] else {
                panic!("two lines, in order: {:?}", order.lines);
            };
            assert_eq!(
                (
                    shirts.title.as_str(),
                    shirts.sku.as_deref(),
                    shirts.quantity
                ),
                ("Shirt", Some("SHIRT-M"), 2)
            );
            assert_eq!(
                (shirts.buyable_type.as_deref(), shirts.buyable_id.as_deref()),
                (Some("inventory_variants"), Some("7"))
            );
            assert_eq!(shirts.options.get("size").map(String::as_str), Some("M"));
            assert_eq!(
                (shirts.unit_price, shirts.discount, shirts.total),
                (usd("19.00"), usd("3.80"), usd("34.20"))
            );
            assert_eq!(
                (mug.title.as_str(), mug.buyable_type.as_deref(), mug.total),
                ("Mug", None, usd("8.50"))
            );
            assert_eq!(order.line(mug.id).map(|line| line.id), Some(mug.id));
            assert_eq!(
                (
                    shirts.fulfilled_quantity,
                    shirts.refunded_quantity,
                    shirts.restocked_quantity
                ),
                (0, 0, 0)
            );
        })
        .await;
}

#[tokio::test]
async fn placing_writes_its_event_to_the_outbox() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let order = place().await;
            assert_eq!(Outbox::pending().await.unwrap(), 1);
            let event: OrderPlaced = laravel::db::table("orders_outbox")
                .value::<String>("payload")
                .await
                .unwrap()
                .map(|payload| serde_json::from_str(&payload).unwrap())
                .unwrap();
            assert_eq!(
                (
                    event.order_id,
                    event.organization_id,
                    event.number,
                    event.total
                ),
                (order.id, 0, order.number, usd("19.00"))
            );
        })
        .await;
}

#[tokio::test]
async fn orders_are_numbered_in_turn_with_no_gaps_on_every_server() {
    let cluster = cluster(3).await;
    let orders = cluster.race(12, |_| Box::pin(place())).await;
    let mut numbers: Vec<_> = orders.iter().map(|order| order.number.clone()).collect();
    numbers.sort_by_key(|number| number[1..].parse::<u64>().unwrap());
    let expected: Vec<_> = (1001..=1012).map(|n| format!("#{n}")).collect();
    assert_eq!(numbers, expected);
}

#[tokio::test]
async fn an_order_that_isnt_placed_gives_its_number_back() {
    static CALLS: AtomicU64 = AtomicU64::new(0);
    // The second order is given the first's number, which another order has.
    let cluster = cluster_with(1, &[], || {
        OrdersServiceProvider::new().numbers(|n| match CALLS.fetch_add(1, Ordering::Relaxed) {
            1 => "#1001".to_owned(),
            _ => format!("#{}", n.sequence),
        })
    })
    .await;
    cluster
        .on(0, async || {
            assert_eq!(place().await.number, "#1001");
            let taken = Order::place(NewOrder::new().line(shirt()))
                .await
                .unwrap_err();
            assert!(taken.is_orders_misconfigured());
            assert!(
                error(&taken)
                    .to_string()
                    .contains("another order in the shop has")
            );
            assert_eq!(place().await.number, "#1002", "no gap");
        })
        .await;
}

#[tokio::test]
async fn orders_are_numbered_as_the_app_says() {
    let started = cluster_with(
        1,
        &[
            ("ORDERS_NUMBER_PREFIX", "WEB-"),
            ("ORDERS_NUMBER_START", "5"),
        ],
        OrdersServiceProvider::new,
    )
    .await;
    started
        .on(0, async || assert_eq!(place().await.number, "WEB-5"))
        .await;

    let random = cluster_with(
        1,
        &[("ORDERS_NUMBER_FORMAT", "random")],
        OrdersServiceProvider::new,
    )
    .await;
    random
        .on(0, async || {
            let number = place().await.number;
            assert_eq!(number.len(), 12, "{number}");
            assert!(number.starts_with("ORD-"), "{number}");
            assert!(
                number[4..]
                    .chars()
                    .all(|c| c.is_ascii_digit() || (c.is_ascii_uppercase() && !"ILOU".contains(c))),
                "{number}"
            );
        })
        .await;

    let dated = cluster_with(
        1,
        &[("ORDERS_NUMBER_FORMAT", "dated")],
        OrdersServiceProvider::new,
    )
    .await;
    let year = dated
        .on(0, async || {
            let year = laravel::now().with_time_zone(TimeZone::UTC).year();
            assert_eq!(place().await.number, format!("{year}-000001"));
            assert_eq!(place().await.number, format!("{year}-000002"));
            year
        })
        .await;

    let custom = cluster_with(1, &[], || {
        OrdersServiceProvider::new().numbers(|n| format!("WEB-{}-{:05}", n.year, n.sequence))
    })
    .await;
    custom
        .on(0, async || {
            assert_eq!(place().await.number, format!("WEB-{year}-01001"))
        })
        .await;

    let empty = cluster_with(1, &[], || {
        OrdersServiceProvider::new().numbers(|_| String::new())
    })
    .await;
    empty
        .on(0, async || {
            let refused = Order::place(NewOrder::new().line(shirt()))
                .await
                .unwrap_err();
            assert!(refused.is_orders_misconfigured());
            assert_eq!(error(&refused).message(), "Orders aren't set up yet.");
        })
        .await;
}

#[tokio::test]
async fn an_order_waits_for_payment_as_long_as_its_told() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let line = || NewOrder::new().line(shirt());
            assert!(about(waits(&place().await), SignedDuration::from_mins(30)));
            let order = Order::place(line()).pay_within(2.hours()).await.unwrap();
            assert!(about(waits(&order), SignedDuration::from_hours(2)));
            assert_eq!(
                waits(&Order::place(line()).never_expires().await.unwrap()),
                None
            );

            let refused = Order::place(line())
                .pay_within(720.hours())
                .await
                .unwrap_err();
            assert!(refused.is_invalid_argument());
            assert_eq!(
                error(&refused).message(),
                "This order can't wait that long for payment."
            );
            assert_eq!(
                Outbox::pending().await.unwrap(),
                3,
                "the refused one placed nothing"
            );
        })
        .await;

    let never = cluster_with(
        1,
        &[("ORDERS_PAY_WITHIN_MINUTES", "0")],
        OrdersServiceProvider::new,
    )
    .await;
    never
        .on(0, async || assert_eq!(waits(&place().await), None))
        .await;
}

#[tokio::test]
async fn placing_without_the_provider_says_to_register_it() {
    let cluster = cluster_of(1, |app| app).await;
    cluster
        .on(0, async || {
            let refused = Order::place(NewOrder::new().line(shirt())).await.unwrap_err();
            assert_eq!(
                error(&refused),
                Error::Config {
                    setting: "OrdersServiceProvider".to_owned(),
                    message: "isn't registered: add providers.add(OrdersServiceProvider::new()) to the application".to_owned(),
                }
            );
        })
        .await;
}
