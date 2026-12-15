//! Recording a payment the app took: what it changes, a webhook that comes twice, a payment that
//! comes too late, and servers paying one order at once.

mod common;

use common::{cluster, error, events, past, usd};
use laravel::testing::prelude::*;
use laravel_orders::prelude::*;
use laravel_orders::{LatePaymentReceived, OrderPaid};

/// Two shirts: USD 38.00.
fn shirts() -> NewOrder {
    NewOrder::new()
        .customer(42)
        .line(NewLine::new("Shirt", usd("19.00")).quantity(2))
}

async fn place() -> Order {
    Order::place(shirts()).await.unwrap()
}

/// The order's total, through Stripe as `reference`.
fn stripe(reference: &str) -> Payment {
    Payment::new("stripe", reference, usd("38.00"))
}

/// The order as it's saved now.
async fn saved(order: &Order) -> Order {
    Order::find_by_number(&order.number).await.unwrap()
}

/// Checks `payment` came late to `order`: recorded, not applied, with its event, and the order
/// left as it was, unpaid, with `history`.
async fn assert_late(order: &Order, payment: &OrderPayment, history: &[OrderAction]) {
    assert!(!payment.applied, "a late payment isn't applied");
    order
        .assert_payment(PaymentStatus::Pending)
        .assert_history(history)
        .await;
    assert_eq!((order.paid, order.paid_at), (usd("0.00"), None));
    assert!(events::<OrderPaid>().await.is_empty());
    let late = events::<LatePaymentReceived>().await;
    assert_eq!(late.len(), 1);
    assert_eq!(
        (
            late[0].order_id,
            late[0].gateway.as_str(),
            late[0].reference.as_str(),
            late[0].amount
        ),
        (
            order.id,
            payment.gateway.as_str(),
            payment.reference.as_str(),
            payment.amount
        )
    );
    let payments = order.payments().await.unwrap();
    assert_eq!(
        payments
            .iter()
            .map(|p| (p.id, p.applied))
            .collect::<Vec<_>>(),
        [(payment.id, false)]
    );
}

#[tokio::test]
async fn paying_an_order_records_the_payment_and_its_event() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let mut order = place().await;
            assert!(order.expires_at.is_some(), "it waits for payment");
            let payment = order.mark_paid(stripe("pi_1")).await.unwrap();
            assert!(payment.applied);
            assert_eq!(
                (
                    payment.order_id,
                    payment.gateway.as_str(),
                    payment.reference.as_str(),
                    payment.amount
                ),
                (order.id, "stripe", "pi_1", usd("38.00"))
            );
            order
                .assert_payment(PaymentStatus::Paid)
                .assert_history(&[OrderAction::Placed, OrderAction::Paid])
                .await;
            assert_eq!(order.paid, usd("38.00"));
            assert!(order.paid_at.is_some());
            assert_eq!(order.expires_at, None, "a paid order doesn't expire");

            let paid = events::<OrderPaid>().await;
            assert_eq!(paid.len(), 1);
            assert_eq!(
                (
                    paid[0].order_id,
                    paid[0].number.as_str(),
                    paid[0].gateway.as_str(),
                    paid[0].reference.as_str(),
                    paid[0].amount
                ),
                (
                    order.id,
                    order.number.as_str(),
                    "stripe",
                    "pi_1",
                    usd("38.00")
                )
            );
            let payments = order.payments().await.unwrap();
            assert_eq!(payments.len(), 1);
            assert_eq!(payments[0].id, payment.id);
        })
        .await;
}

#[tokio::test]
async fn a_webhook_sent_twice_records_one_payment() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let mut order = place().await;
            let first = order.mark_paid(stripe("pi_1")).await.unwrap();
            let again = order.mark_paid(stripe("pi_1")).await.unwrap();
            assert_eq!((again.id, again.applied), (first.id, true));
            assert_eq!(order.payments().await.unwrap().len(), 1);
            order
                .assert_history(&[OrderAction::Placed, OrderAction::Paid])
                .await;
            assert_eq!(events::<OrderPaid>().await.len(), 1);
            assert!(events::<LatePaymentReceived>().await.is_empty());
        })
        .await;
}

#[tokio::test]
async fn a_webhook_sent_to_every_server_at_once_records_one_payment() {
    let cluster = cluster(2).await;
    let order = cluster.on(0, place).await;
    let payments = cluster
        .race(4, |_| {
            let mut order = order.clone();
            Box::pin(async move { order.mark_paid(stripe("pi_1")).await.unwrap() })
        })
        .await;
    assert!(
        payments
            .iter()
            .all(|payment| payment.id == payments[0].id && payment.applied),
        "each is the one payment: {payments:?}"
    );
    cluster
        .on(1, async || {
            assert_eq!(order.payments().await.unwrap().len(), 1);
            assert_eq!(events::<OrderPaid>().await.len(), 1);
            assert!(events::<LatePaymentReceived>().await.is_empty());
        })
        .await;
}

#[tokio::test]
async fn a_payment_that_isnt_the_total_is_refused() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let mut order = place().await;
            let short = order
                .mark_paid(Payment::new("stripe", "pi_1", usd("37.99")))
                .await
                .unwrap_err();
            assert_eq!(
                error(&short),
                Error::AmountMismatch {
                    expected: usd("38.00"),
                    given: usd("37.99")
                }
            );
            let euros = Payment::new("stripe", "pi_1", Money::of("38.00", "EUR").unwrap());
            let euros = order.mark_paid(euros).await.unwrap_err();
            assert!(
                matches!(error(&euros), Error::AmountMismatch { .. }),
                "{euros}"
            );
            order
                .assert_payment(PaymentStatus::Pending)
                .assert_history(&[OrderAction::Placed])
                .await;
            assert!(order.payments().await.unwrap().is_empty());
            assert!(events::<OrderPaid>().await.is_empty());

            // Nothing was recorded, so the right amount under the same reference pays.
            assert!(order.mark_paid(stripe("pi_1")).await.unwrap().applied);
        })
        .await;
}

#[tokio::test]
async fn a_payment_on_a_cancelled_order_is_late_whatever_its_amount() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let mut order = place().await;
            order.cancel().await.unwrap();
            let negative = order
                .mark_paid(Payment::new("stripe", "pi_1", usd("-38.00")))
                .await
                .unwrap_err();
            assert!(
                matches!(error(&negative), Error::Invalid { ref message, .. } if message.contains("-38.00 USD")),
                "{negative}"
            );
            let payment = order
                .mark_paid(Payment::new("stripe", "pi_1", usd("1.00")))
                .await
                .unwrap();
            assert_late(
                &order,
                &payment,
                &[
                    OrderAction::Placed,
                    OrderAction::Cancelled,
                    OrderAction::LatePayment,
                ],
            )
            .await;
            assert!(order.is_cancelled() && order.expires_at.is_some());
        })
        .await;
}

#[tokio::test]
async fn a_payment_on_an_expired_order_is_late() {
    let cluster = cluster(1).await;
    let order = cluster
        .on(0, async || {
            let order = place().await;
            past(&order).await;
            order
        })
        .await;
    cluster.apps[0]
        .command("orders:expire")
        .await
        .assert_successful();
    cluster
        .on(0, async || {
            let mut order = order.clone();
            let payment = order.mark_paid(stripe("pi_1")).await.unwrap();
            assert_late(
                &order,
                &payment,
                &[
                    OrderAction::Placed,
                    OrderAction::Expired,
                    OrderAction::LatePayment,
                ],
            )
            .await;
            assert!(order.is_expired());
        })
        .await;
}

#[tokio::test]
async fn a_payment_past_expires_at_is_late_before_orders_expire_runs() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let mut order = place().await;
            past(&order).await;
            let payment = order.mark_paid(stripe("pi_1")).await.unwrap();
            assert_late(
                &order,
                &payment,
                &[OrderAction::Placed, OrderAction::LatePayment],
            )
            .await;
            assert!(!order.is_cancelled() && order.expires_at.is_some());
        })
        .await;
}

#[tokio::test]
async fn a_second_payment_on_a_paid_order_is_late() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let mut order = place().await;
            let first = order.mark_paid(stripe("pi_1")).await.unwrap();
            let second = order.mark_paid(stripe("pi_2")).await.unwrap();
            assert!(first.applied && !second.applied);
            assert_eq!(order.paid, usd("38.00"));
            order
                .assert_payment(PaymentStatus::Paid)
                .assert_history(&[
                    OrderAction::Placed,
                    OrderAction::Paid,
                    OrderAction::LatePayment,
                ])
                .await;
            assert_eq!(events::<OrderPaid>().await.len(), 1);
            let late = events::<LatePaymentReceived>().await;
            assert_eq!(late.len(), 1);
            assert_eq!(late[0].reference, "pi_2");
            let payments = order.payments().await.unwrap();
            assert_eq!(
                payments
                    .iter()
                    .map(|p| (p.reference.as_str(), p.applied))
                    .collect::<Vec<_>>(),
                [("pi_1", true), ("pi_2", false)],
                "oldest first, late ones too"
            );
        })
        .await;
}

#[tokio::test]
async fn servers_paying_one_order_at_once_apply_one_payment() {
    let cluster = cluster(2).await;
    let order = cluster.on(0, place).await;
    let payments = cluster
        .race(4, |i| {
            let mut order = order.clone();
            Box::pin(async move { order.mark_paid(stripe(&format!("pi_{i}"))).await.unwrap() })
        })
        .await;
    assert_eq!(
        payments.iter().filter(|payment| payment.applied).count(),
        1,
        "one pays, the rest are late: {payments:?}"
    );
    cluster
        .on(1, async || {
            let recorded = order.payments().await.unwrap();
            assert_eq!(recorded.len(), 4);
            assert!(recorded.is_sorted_by_key(|payment| payment.id));
            assert!(
                recorded[0].applied,
                "the first recorded is the one that paid"
            );
            assert_eq!(saved(&order).await.paid, usd("38.00"));
            assert_eq!(events::<OrderPaid>().await.len(), 1);
            assert_eq!(events::<LatePaymentReceived>().await.len(), 3);
        })
        .await;
}

#[tokio::test]
async fn one_reference_paying_orders_on_every_server_pays_one_and_refuses_the_rest() {
    let cluster = cluster(2).await;
    let orders = cluster
        .on(0, async || {
            let mut orders = Vec::new();
            for _ in 0..4 {
                orders.push(place().await);
            }
            orders
        })
        .await;
    let payments = cluster
        .race(4, |i| {
            let mut order = orders[i].clone();
            Box::pin(async move { order.mark_paid(stripe("pi_1")).await })
        })
        .await;
    let paid: Vec<_> = payments
        .iter()
        .filter_map(|paid| paid.as_ref().ok())
        .collect();
    assert!(
        paid.len() == 1 && paid[0].applied,
        "one pays, the rest are refused: {payments:?}"
    );
    for refused in payments.iter().filter_map(|paid| paid.as_ref().err()) {
        let refused = error(refused);
        assert!(matches!(refused, Error::Invalid { .. }), "{refused:?}");
        assert_eq!(refused.message(), "That payment is for another order.");
    }
    let paid = paid[0].order_id;
    cluster
        .on(1, async || {
            for order in &orders {
                let mut order = saved(order).await;
                if order.id == paid {
                    order.assert_payment(PaymentStatus::Paid);
                    continue;
                }
                order
                    .assert_payment(PaymentStatus::Pending)
                    .assert_history(&[OrderAction::Placed])
                    .await;
                assert!(order.payments().await.unwrap().is_empty());
                // Sent again, it reads the payment, and names its order.
                let again = order.mark_paid(stripe("pi_1")).await.unwrap_err();
                assert!(
                    matches!(error(&again), Error::Invalid { ref message, .. } if message.contains(&format!("recorded for order {paid}"))),
                    "{again}"
                );
            }
            assert_eq!(events::<OrderPaid>().await.len(), 1);
        })
        .await;
}

#[tokio::test]
async fn a_gateway_or_reference_that_wont_fit_is_refused() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let mut order = place().await;
            let long = |n| "x".repeat(n);
            for (gateway, reference, hint) in [
                (String::new(), "pi_1".to_owned(), "gateway of 0 characters"),
                (long(65), "pi_1".to_owned(), "gateway of 65 characters"),
                ("stripe".to_owned(), String::new(), "reference of 0 characters"),
                ("stripe".to_owned(), long(192), "reference of 192 characters"),
            ] {
                let refused = order
                    .mark_paid(Payment::new(gateway, reference, usd("38.00")))
                    .await
                    .unwrap_err();
                assert!(
                    matches!(error(&refused), Error::Invalid { ref message, .. } if message.contains(hint)),
                    "{refused}"
                );
            }
            assert!(order.payments().await.unwrap().is_empty());

            let longest = order
                .mark_paid(Payment::new(long(64), long(191), usd("38.00")))
                .await
                .unwrap();
            assert!(longest.applied);
        })
        .await;
}

/// With laravel-inventory's provider, a paid order's holds are sold.
#[cfg(feature = "inventory")]
mod inventory {
    use laravel_inventory::{
        HoldsStock, Inventory, InventoryServiceProvider, MovementReason, testing,
    };
    use laravel_orders::HoldsLapsed;

    use super::*;
    use common::{Cluster, cluster_of};

    async fn shop() -> Cluster {
        cluster_of(1, |app| {
            app.with_providers(|providers| {
                providers.add(InventoryServiceProvider::new());
                providers.add(OrdersServiceProvider::new());
            })
        })
        .await
    }

    #[tokio::test]
    async fn paying_sells_the_orders_holds() {
        shop()
            .await
            .on(0, async || {
                let variant = testing::variant(10).await;
                let mut order = place().await;
                order.hold(&variant, 2).await.unwrap();
                order.mark_paid(stripe("pi_1")).await.unwrap();
                testing::assert_held(&variant, 0).await;
                testing::assert_available(&variant, 8).await;
                testing::assert_moved(&variant, MovementReason::Commit, -2).await;
                assert_eq!(order.history().await.unwrap()[1].note, None);
                assert!(events::<HoldsLapsed>().await.is_empty());
            })
            .await;
    }

    #[tokio::test]
    async fn a_late_payment_sells_nothing() {
        shop()
            .await
            .on(0, async || {
                let variant = testing::variant(10).await;
                let mut order = place().await;
                order.hold(&variant, 2).await.unwrap();
                past(&order).await;
                assert!(!order.mark_paid(stripe("pi_1")).await.unwrap().applied);
                testing::assert_held(&variant, 2).await;
            })
            .await;
    }

    #[tokio::test]
    async fn a_hold_that_ran_out_is_paid_all_the_same_and_named() {
        paid_after_a_hold_ran_out(false).await;
    }

    #[tokio::test]
    async fn a_hold_swept_before_the_payment_is_paid_all_the_same_and_named() {
        paid_after_a_hold_ran_out(true).await;
    }

    /// Pays an order of a shirt whose hold ran out, `swept` by laravel-inventory first or not, and
    /// a mug whose hold is active: the payment is recorded, the mug sold and the shirt named.
    async fn paid_after_a_hold_ran_out(swept: bool) {
        shop()
            .await
            .on(0, async || {
                let (shirt, mug) = (testing::variant(10).await, testing::variant(10).await);
                let mut order = place().await;
                let lapsed = order.hold(&shirt, 2).await.unwrap();
                order.hold(&mug, 1).await.unwrap();
                testing::expire(&lapsed).await;
                if swept {
                    Inventory::sweep().await.unwrap();
                }
                assert!(order.mark_paid(stripe("pi_1")).await.unwrap().applied);
                order
                    .assert_payment(PaymentStatus::Paid)
                    .assert_history(&[OrderAction::Placed, OrderAction::Paid])
                    .await;
                testing::assert_moved(&mug, MovementReason::Commit, -1).await;
                testing::assert_available(&mug, 9).await;
                // The shirts weren't sold: laravel-inventory's sweep gives them back.
                Inventory::sweep().await.unwrap();
                testing::assert_held(&shirt, 0).await;
                testing::assert_available(&shirt, 10).await;

                let note = order.history().await.unwrap().pop().unwrap().note;
                assert_eq!(
                    note,
                    Some(format!(
                        "Paid after its hold ran out: 2 of variant {}",
                        shirt.id
                    ))
                );
                assert_eq!(events::<OrderPaid>().await.len(), 1);
                let lapsed = events::<HoldsLapsed>().await;
                assert_eq!(
                    lapsed
                        .iter()
                        .map(|event| (event.order_id, event.variants.clone(), event.codes.len()))
                        .collect::<Vec<_>>(),
                    [(order.id, vec![(shirt.id, 2)], 0)]
                );
            })
            .await;
    }
}

/// With laravel-discount's provider, a paid order's codes are redeemed.
#[cfg(feature = "discount")]
mod discount {
    use laravel_discount::{Discount, DiscountServiceProvider, RedeemsDiscounts, testing};
    use laravel_orders::HoldsLapsed;

    use super::*;
    use common::{Cluster, cluster_of};

    async fn shop() -> Cluster {
        cluster_of(1, |app| {
            app.with_providers(|providers| {
                providers.add(DiscountServiceProvider::new());
                providers.add(OrdersServiceProvider::new());
            })
        })
        .await
    }

    /// SUMMER10's pricing of two shirts, for an order to reserve.
    async fn summer() -> laravel_discount::Pricing {
        Discount::code("SUMMER10").percent(10).await.unwrap();
        Discount::price(testing::basket([("TSHIRT", 2, "19.00")]).code("summer10"))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn paying_redeems_the_orders_codes_and_a_late_payment_doesnt() {
        shop()
            .await
            .on(0, async || {
                let pricing = summer().await;
                let (mut paid, mut late) = (place().await, place().await);
                paid.reserve_discounts(&pricing).await.unwrap();
                late.reserve_discounts(&pricing).await.unwrap();

                paid.mark_paid(stripe("pi_1")).await.unwrap();
                testing::assert_redeemed(&paid, &["SUMMER10"]).await;

                past(&late).await;
                late.mark_paid(stripe("pi_2")).await.unwrap();
                testing::assert_redeemed(&late, &[]).await;
            })
            .await;
    }

    #[tokio::test]
    async fn a_code_that_ran_out_is_paid_all_the_same_and_named() {
        shop()
            .await
            .on(0, async || {
                let pricing = summer().await;
                let mut order = place().await;
                order.reserve_discounts(&pricing).await.unwrap();
                testing::expire(&order).await;
                assert!(order.mark_paid(stripe("pi_1")).await.unwrap().applied);
                order.assert_payment(PaymentStatus::Paid);
                testing::assert_redeemed(&order, &[]).await;
                let note = order.history().await.unwrap().pop().unwrap().note;
                assert_eq!(
                    note.as_deref(),
                    Some("Paid after its hold ran out: code SUMMER10")
                );
                let lapsed = events::<HoldsLapsed>().await;
                assert_eq!(
                    lapsed
                        .iter()
                        .map(|event| (event.variants.len(), event.codes.clone()))
                        .collect::<Vec<_>>(),
                    [(0, vec!["SUMMER10".to_owned()])]
                );
            })
            .await;
    }
}

/// With laravel-organization's guard on: a shop pays and ships its own orders only.
#[cfg(feature = "organization")]
mod shops {
    use laravel::auth::{Authenticatable, RememberToken};
    use laravel::hash::PasswordHash;
    use laravel::model::model;
    use laravel_organization::OrganizationServiceProvider;
    use laravel_organization::prelude::*;

    use super::*;
    use common::{cluster_of, organization};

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

    #[tokio::test]
    async fn another_shops_order_is_not_found_and_references_are_the_shops_own() {
        let (bow, leith) = (organization(1, "Bow"), organization(2, "Leith"));
        let cluster = cluster_of(1, |app| {
            app.with_env("ORGANIZATION_PROJECTS", "false")
                .with_providers(|providers| {
                    providers.add(OrganizationServiceProvider::<User>::new());
                    providers.add(OrdersServiceProvider::new());
                })
        })
        .await;
        cluster
            .on(0, async || {
                let mut bows = bow.execute(|| Order::place(shirts())).await.unwrap();
                let mut leiths = leith.execute(|| Order::place(shirts())).await.unwrap();

                let missing = leith
                    .execute(|| bows.mark_paid(stripe("pi_1")))
                    .await
                    .unwrap_err();
                assert_eq!(error(&missing), Error::NotFound);

                let payment = bow
                    .execute(|| bows.mark_paid(stripe("pi_1")))
                    .await
                    .unwrap();
                assert_eq!((payment.organization_id, payment.applied), (1, true));
                let missing = leith.execute(|| bows.fulfil().all()).await.unwrap_err();
                assert_eq!(error(&missing), Error::NotFound);
                assert!(leith.execute(|| bows.payments()).await.unwrap().is_empty());

                let payment = leith
                    .execute(|| leiths.mark_paid(stripe("pi_1")))
                    .await
                    .unwrap();
                assert_eq!(
                    (payment.organization_id, payment.order_id, payment.applied),
                    (2, leiths.id, true),
                    "the same reference in another shop is another payment"
                );
            })
            .await;
    }
}
