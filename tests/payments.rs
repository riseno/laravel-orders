//! Recording a payment the app took: what it changes, a webhook that comes twice, a payment that
//! comes too late, and servers paying one order at once.

mod common;

use common::{cluster, error, usd};
use laravel::db::{self, Values, col, values};
use laravel_orders::prelude::*;
use laravel_orders::{LatePaymentReceived, OrderEvent, OrderPaid};
use serde::de::DeserializeOwned;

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

/// Every `E` in the outbox, oldest first.
async fn events<E: OrderEvent + DeserializeOwned>() -> Vec<E> {
    db::table("orders_outbox")
        .filter(col("name").eq(E::NAME))
        .order_by("id")
        .pluck::<String>("payload")
        .await
        .unwrap()
        .iter()
        .map(|payload| serde_json::from_str(payload).unwrap())
        .collect()
}

/// Writes `values` to the order's row, as another of the package's calls would have.
async fn write(order: &Order, values: Values) {
    db::table("orders")
        .filter(col("id").eq(order.id))
        .update(values)
        .await
        .unwrap();
}

/// The order as it's saved now.
async fn saved(order: &Order) -> Order {
    Order::query()
        .filter(Order::id.eq(order.id))
        .first()
        .await
        .unwrap()
        .unwrap()
}

/// Checks `payment` came late to `order`: recorded, not applied, with its event, and the order
/// left as it was, unpaid.
async fn assert_late(order: &Order, payment: &OrderPayment) {
    assert!(!payment.applied, "a late payment isn't applied");
    order
        .assert_payment(PaymentStatus::Pending)
        .assert_history(&[OrderAction::Placed, OrderAction::LatePayment])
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
            write(&order, values! { cancelled_at: laravel::now() }).await;
            let payment = order
                .mark_paid(Payment::new("stripe", "pi_1", usd("1.00")))
                .await
                .unwrap();
            assert_late(&order, &payment).await;
            assert!(order.is_cancelled() && order.expires_at.is_some());
        })
        .await;
}

#[tokio::test]
async fn a_payment_on_an_expired_order_is_late() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let mut order = place().await;
            let now = laravel::now();
            write(
                &order,
                values! { cancelled_at: now.clone(), expired_at: now },
            )
            .await;
            let payment = order.mark_paid(stripe("pi_1")).await.unwrap();
            assert_late(&order, &payment).await;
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
            let past = laravel::now().checked_sub(1.hour()).unwrap();
            write(&order, values! { expires_at: past }).await;
            let payment = order.mark_paid(stripe("pi_1")).await.unwrap();
            assert_late(&order, &payment).await;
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
    use laravel_inventory::{HoldsStock, InventoryServiceProvider, MovementReason, testing};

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
                write(&order, values! { cancelled_at: laravel::now() }).await;
                assert!(!order.mark_paid(stripe("pi_1")).await.unwrap().applied);
                testing::assert_held(&variant, 2).await;
            })
            .await;
    }

    #[tokio::test]
    async fn a_hold_that_ran_out_fails_the_payment_and_records_nothing() {
        shop()
            .await
            .on(0, async || {
                let variant = testing::variant(10).await;
                let mut order = place().await;
                let hold = order.hold(&variant, 2).await.unwrap();
                testing::expire(&hold).await;
                let failed = order.mark_paid(stripe("pi_1")).await.unwrap_err();
                assert!(
                    matches!(
                        laravel_inventory::Error::from_laravel(&failed),
                        Some(laravel_inventory::Error::HoldExpired { hold_id }) if *hold_id == hold.id
                    ),
                    "{failed}"
                );
                assert!(order.payments().await.unwrap().is_empty());
                assert!(events::<OrderPaid>().await.is_empty());
                saved(&order).await.assert_payment(PaymentStatus::Pending);
            })
            .await;
    }
}

/// With laravel-discount's provider, a paid order's codes are redeemed.
#[cfg(feature = "discount")]
mod discount {
    use laravel_discount::{Discount, DiscountServiceProvider, RedeemsDiscounts, testing};

    use super::*;
    use common::cluster_of;

    #[tokio::test]
    async fn paying_redeems_the_orders_codes_and_a_late_payment_doesnt() {
        let cluster = cluster_of(1, |app| {
            app.with_providers(|providers| {
                providers.add(DiscountServiceProvider::new());
                providers.add(OrdersServiceProvider::new());
            })
        })
        .await;
        cluster
            .on(0, async || {
                Discount::code("SUMMER10").percent(10).await.unwrap();
                let pricing =
                    Discount::price(testing::basket([("TSHIRT", 2, "19.00")]).code("summer10"))
                        .await
                        .unwrap();
                let (mut paid, mut late) = (place().await, place().await);
                paid.reserve_discounts(&pricing).await.unwrap();
                late.reserve_discounts(&pricing).await.unwrap();

                paid.mark_paid(stripe("pi_1")).await.unwrap();
                testing::assert_redeemed(&paid, &["SUMMER10"]).await;

                write(&late, values! { cancelled_at: laravel::now() }).await;
                late.mark_paid(stripe("pi_2")).await.unwrap();
                testing::assert_redeemed(&late, &[]).await;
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
