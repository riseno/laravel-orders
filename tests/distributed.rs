//! Three servers working on one shop's orders at once: placing, paying, refunding, cancelling and
//! expiring them, each change made once, whichever server makes it and whatever else is running.

mod common;

use common::{Cluster, cluster_of, error, events, past, usd};
use laravel::foundation::Providers;
use laravel::testing::prelude::*;
use laravel_orders::prelude::*;
use laravel_orders::{Inbox, LatePaymentReceived, OrderCancelled, OrderPaid, OrderRefunded};

const SERVERS: usize = 3;

/// The package's provider, after laravel-inventory's when its feature is on, so the orders hold
/// stock.
fn providers(providers: &mut Providers) {
    #[cfg(feature = "inventory")]
    providers.add(laravel_inventory::InventoryServiceProvider::new());
    providers.add(OrdersServiceProvider::new());
}

async fn servers() -> Cluster {
    cluster_of(SERVERS, |app| app.with_providers(providers)).await
}

/// Two shirts: USD 38.00.
fn shirts() -> NewOrder {
    NewOrder::new()
        .customer(42)
        .line(NewLine::new("Shirt", usd("19.00")).quantity(2))
}

#[tokio::test]
async fn servers_placing_paying_refunding_cancelling_and_expiring_at_once_do_each_once() {
    let cluster = servers().await;
    let orders = cluster
        .race(30, |_| {
            Box::pin(async { Order::place(shirts()).await.unwrap() })
        })
        .await;
    let mut numbers: Vec<_> = orders.iter().map(|order| order.number.clone()).collect();
    numbers.sort();
    assert_eq!(
        numbers,
        (1001..=1030).map(|n| format!("#{n}")).collect::<Vec<_>>()
    );

    // Each holds two of one variant's 100, when there's stock to hold. A third are to be paid,
    // a third cancelled, and a third are past their time to pay.
    #[cfg(feature = "inventory")]
    let variant = cluster
        .on(0, async || {
            use laravel_inventory::HoldsStock;

            let variant = laravel_inventory::testing::variant(100).await;
            for order in &orders {
                order.hold(&variant, 2).await.unwrap();
            }
            variant
        })
        .await;
    let (paying, cancelling, expiring) = (&orders[..10], &orders[10..20], &orders[20..]);
    cluster
        .on(0, async || {
            for order in expiring {
                past(order).await;
            }
        })
        .await;

    // Every server runs `orders:expire` while webhooks pay each paying order twice and the
    // expiring ones once, and each cancelling order is cancelled twice.
    let expiry: Vec<_> = cluster
        .apps
        .iter()
        .cloned()
        .map(|app| {
            tokio::spawn(async move {
                app.command("orders:expire").await.assert_successful();
            })
        })
        .collect();
    let changes = cluster
        .race(50, |i| {
            let (mut order, cancel) = match i {
                0..20 => (paying[i / 2].clone(), false),
                20..40 => (cancelling[(i - 20) / 2].clone(), true),
                _ => (expiring[i - 40].clone(), false),
            };
            Box::pin(async move {
                if cancel {
                    return order.cancel().await.map(|_| None);
                }
                let payment = Payment::new("stripe", format!("pi_{}", order.id), order.total);
                order
                    .mark_paid(payment)
                    .await
                    .map(|paid| Some(paid.applied))
            })
        })
        .await;
    for run in expiry {
        run.await.unwrap();
    }
    let (payments, cancels) = changes.split_at(20);
    let (cancels, late) = cancels.split_at(20);
    assert!(
        payments.iter().all(|paid| matches!(paid, Ok(Some(true)))),
        "a webhook sent twice pays once, and returns the payment: {payments:?}"
    );
    let refused: Vec<_> = cancels
        .iter()
        .filter_map(|cancel| cancel.as_ref().err())
        .map(error)
        .collect();
    assert_eq!(refused, vec![Error::Cancelled; 10], "each cancelled once");
    assert!(
        late.iter().all(|paid| matches!(paid, Ok(Some(false)))),
        "past their time, they're late: {late:?}"
    );

    // Four refunds of half each paid order's total at once, one of them sent twice: two are
    // recorded, and the third is refused, as nothing's left to refund.
    let refunds = cluster
        .race(40, |i| {
            let mut order = paying[i / 4].clone();
            let reference = ["re_a", "re_a", "re_b", "re_c"][i % 4];
            Box::pin(async move { order.refund(reference).amount(usd("19.00")).await })
        })
        .await;
    for refunded in refunds.iter().filter_map(|refund| refund.as_ref().err()) {
        assert!(
            matches!(error(refunded), Error::RefundTooLarge { refundable } if refundable.is_zero()),
            "{refunded}"
        );
    }

    cluster
        .on(SERVERS - 1, async || {
            for order in paying {
                let order = Order::find_by_number(&order.number).await.unwrap();
                order
                    .assert_payment(PaymentStatus::Refunded)
                    .assert_history(&[
                        OrderAction::Placed,
                        OrderAction::Paid,
                        OrderAction::Refunded,
                        OrderAction::Refunded,
                    ])
                    .await;
                assert_eq!((order.paid, order.refunded), (usd("38.00"), usd("38.00")));
                assert_eq!(order.payments().await.unwrap().len(), 1);
                assert_eq!(order.refunds().await.unwrap().len(), 2);
            }
            for order in cancelling {
                let order = Order::find_by_number(&order.number).await.unwrap();
                assert!(order.is_cancelled() && !order.is_expired());
                order
                    .assert_history(&[OrderAction::Placed, OrderAction::Cancelled])
                    .await;
            }
            for order in expiring {
                let order = Order::find_by_number(&order.number).await.unwrap();
                assert!(order.is_expired());
                order.assert_payment(PaymentStatus::Pending);
                let mut history: Vec<_> = order
                    .history()
                    .await
                    .unwrap()
                    .iter()
                    .map(|change| change.action)
                    .collect();
                // Expired, and paid late, in either order.
                history[1..].sort_by_key(|action| *action == OrderAction::LatePayment);
                assert_eq!(
                    history,
                    [
                        OrderAction::Placed,
                        OrderAction::Expired,
                        OrderAction::LatePayment
                    ]
                );
            }
            assert_eq!(events::<OrderPaid>().await.len(), 10);
            assert_eq!(events::<LatePaymentReceived>().await.len(), 10);
            assert_eq!(events::<OrderRefunded>().await.len(), 20);
            let cancelled = events::<OrderCancelled>().await;
            assert_eq!(
                (
                    cancelled.len(),
                    cancelled.iter().filter(|event| event.expired).count()
                ),
                (20, 10)
            );
            // The paid orders' shirts are sold, and every other hold is given back.
            #[cfg(feature = "inventory")]
            {
                laravel_inventory::testing::assert_held(&variant, 0).await;
                laravel_inventory::testing::assert_available(&variant, 80).await;
            }
        })
        .await;
}

#[tokio::test]
async fn a_consumer_racing_on_every_server_runs_once() {
    let cluster = servers().await;
    let ran = cluster
        .race(6, |_| {
            Box::pin(async {
                Inbox::once("sales-report", "01JEVENT", async || Ok(()))
                    .await
                    .unwrap()
            })
        })
        .await;
    assert_eq!(ran.iter().filter(|ran| **ran).count(), 1, "{ran:?}");
}

#[tokio::test]
async fn the_inbox_refuses_a_name_its_columns_would_cut() {
    let cluster = servers().await;
    cluster
        .on(0, async || {
            let ran = std::sync::atomic::AtomicU32::new(0);
            let work = async || {
                ran.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Ok(())
            };
            let (long_consumer, long_event) = ("c".repeat(129), "e".repeat(27));
            for (consumer, event) in [
                (long_consumer.as_str(), "01JEVENT"),
                ("report", &long_event),
            ] {
                let refused = Inbox::once(consumer, event, work).await.unwrap_err();
                assert!(
                    matches!(error(&refused), Error::Invalid { .. }),
                    "{refused}"
                );
            }
            assert_eq!(ran.load(std::sync::atomic::Ordering::Relaxed), 0);
            assert!(
                Inbox::once(&"c".repeat(128), &"e".repeat(26), work)
                    .await
                    .unwrap()
            );
        })
        .await;
}
