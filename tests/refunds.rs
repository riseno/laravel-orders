//! Recording a paid order's refunds: of items a unit at a time, of an amount or of all that's
//! left, once per gateway reference on any number of servers, with stock back only when asked.

mod common;

use common::{cluster, error, events, usd};
use laravel_orders::prelude::*;
use laravel_orders::{OrderRefunded, Outbox, PendingRefund};

fn shirt() -> NewLine {
    NewLine::new("Shirt", usd("19.00"))
}

/// An order of `line`, paid in full.
async fn paid(line: NewLine) -> Order {
    pay(Order::place(NewOrder::new().line(line)).await.unwrap()).await
}

/// `order`, paid in full through Stripe.
async fn pay(mut order: Order) -> Order {
    let payment = Payment::new("stripe", format!("pi_{}", order.id), order.total);
    order.mark_paid(payment).await.unwrap();
    order
}

/// The package's error `refund` is refused with.
async fn refused(refund: PendingRefund<'_>) -> Error {
    error(&refund.await.unwrap_err())
}

/// The customer's message of the `Error::Invalid` `refund` is refused with.
async fn invalid(refund: PendingRefund<'_>) -> String {
    let refused = refused(refund).await;
    assert!(matches!(refused, Error::Invalid { .. }), "{refused:?}");
    refused.message()
}

#[tokio::test]
async fn a_line_refunded_a_unit_at_a_time_adds_up_to_the_line() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            // 29.99 for 3: 9.99 each, and the cent left over on the last.
            let mut order = paid(
                NewLine::new("Shirt", usd("10.00"))
                    .quantity(3)
                    .discount(usd("0.01")),
            )
            .await;
            let line = order.lines[0].id;
            let mut refunded = Vec::new();
            for (unit, status) in [
                PaymentStatus::PartlyRefunded,
                PaymentStatus::PartlyRefunded,
                PaymentStatus::Refunded,
            ]
            .into_iter()
            .enumerate()
            {
                let refund = order
                    .refund(format!("re_{unit}"))
                    .line(line, 1)
                    .await
                    .unwrap();
                refunded.push(refund.amount);
                order.assert_payment(status);
                assert_eq!(
                    order.refunded_at.is_some(),
                    status == PaymentStatus::Refunded
                );
            }
            assert_eq!(refunded, [usd("9.99"), usd("9.99"), usd("10.01")]);
            assert_eq!(
                (
                    order.refunded,
                    order.refundable().unwrap(),
                    order.lines[0].refunded_quantity
                ),
                (usd("29.99"), usd("0.00"), 3)
            );
            order
                .assert_history(&[
                    OrderAction::Placed,
                    OrderAction::Paid,
                    OrderAction::Refunded,
                    OrderAction::Refunded,
                    OrderAction::Refunded,
                ])
                .await;
            let events: Vec<_> = events::<OrderRefunded>()
                .await
                .into_iter()
                .map(|event| (event.order_id, event.amount, event.restocked))
                .collect();
            assert_eq!(
                events,
                [
                    (order.id, usd("9.99"), false),
                    (order.id, usd("9.99"), false),
                    (order.id, usd("10.01"), false),
                ]
            );
        })
        .await;
}

#[tokio::test]
async fn an_amount_is_refunded_as_the_gateway_gave_it() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let mut order = paid(shirt().quantity(2)).await;
            let refund = order
                .refund("re_1")
                .amount(usd("5.00"))
                .because("Late delivery")
                .await
                .unwrap();
            assert_eq!(
                (refund.amount, refund.reason.as_deref(), refund.restock),
                (usd("5.00"), Some("Late delivery"), false)
            );
            order.assert_payment(PaymentStatus::PartlyRefunded);
            assert_eq!(
                (
                    order.refunded,
                    order.refundable().unwrap(),
                    order.refunded_at
                ),
                (usd("5.00"), usd("33.00"), None)
            );
            assert_eq!(
                order.lines[0].refunded_quantity, 0,
                "an amount refunds no items"
            );
            let history = order.history().await.unwrap();
            assert_eq!(
                history
                    .last()
                    .map(|change| (change.action, change.note.as_deref())),
                Some((OrderAction::Refunded, Some("Late delivery")))
            );
            let refunds = order.refunds().await.unwrap();
            assert_eq!(
                refunds.iter().map(|r| r.id).collect::<Vec<_>>(),
                [refund.id]
            );
        })
        .await;
}

#[tokio::test]
async fn all_refunds_whats_left_shipping_included() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let mut order = pay(Order::place(
                NewOrder::new()
                    .line(shirt().quantity(2))
                    .shipping(ShippingMethod::new("Standard", usd("4.00"))),
            )
            .await
            .unwrap())
            .await;
            let line = order.lines[0].id;
            order.refund("re_1").line(line, 1).await.unwrap();

            let refund = order.refund("re_2").all().await.unwrap();
            assert_eq!(refund.amount, usd("23.00"), "a shirt and the shipping");
            order.assert_payment(PaymentStatus::Refunded);
            assert_eq!(
                (order.refunded, order.lines[0].refunded_quantity),
                (usd("42.00"), 2)
            );
            let lines = OrderRefundLine::query()
                .filter(
                    OrderRefundLine::refund_id.eq(refund.id)
                        & OrderRefundLine::organization_id.eq(0),
                )
                .get()
                .await
                .unwrap();
            assert_eq!(
                lines
                    .iter()
                    .map(|refunded| (refunded.order_line_id, refunded.quantity, refunded.amount))
                    .collect::<Vec<_>>(),
                [(line, 1, usd("19.00"))]
            );
        })
        .await;
}

#[tokio::test]
async fn a_refund_that_cant_be_right_is_refused_and_records_nothing() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let mut unpaid = Order::place(NewOrder::new().line(shirt())).await.unwrap();
            let line = unpaid.lines[0].id;
            assert_eq!(
                refused(unpaid.refund("re_1").line(line, 1)).await,
                Error::NotPaid
            );

            let mut order = paid(shirt().quantity(2)).await;
            let line = order.lines[0].id;
            let reference = "A refund needs its reference from the payment gateway.";
            assert_eq!(invalid(order.refund(" ").line(line, 1)).await, reference);
            assert_eq!(
                invalid(order.refund("r".repeat(192)).line(line, 1)).await,
                reference
            );
            assert_eq!(
                invalid(order.refund("re_1").line(line, 0)).await,
                "A quantity must be 1 or more."
            );
            assert_eq!(
                invalid(order.refund("re_1").amount(usd("0.00"))).await,
                "A refund must be more than zero."
            );
            assert_eq!(
                invalid(order.refund("re_1").line(line, 1).amount(usd("1.00"))).await,
                "Refund items or an amount, not both."
            );
            let all = "Refund everything, or say what, not both.";
            assert_eq!(invalid(order.refund("re_1").all().line(line, 1)).await, all);
            assert_eq!(
                invalid(order.refund("re_1").all().amount(usd("1.00"))).await,
                all
            );
            assert_eq!(invalid(order.refund("re_1")).await, "Say what to refund.");
            assert_eq!(
                invalid(order.refund("re_1").restock()).await,
                "Say what to refund."
            );
            assert_eq!(
                invalid(order.refund("re_1").amount(usd("1.00")).restock()).await,
                "Only refunded items can go back to stock."
            );
            assert_eq!(
                invalid(
                    order
                        .refund("re_1")
                        .amount(usd("1.00"))
                        .because("r".repeat(256))
                )
                .await,
                "A reason can have up to 255 characters."
            );
            let more = "That's more of an item than is left to refund.";
            assert_eq!(invalid(order.refund("re_1").line(line, 3)).await, more);
            assert_eq!(
                invalid(order.refund("re_1").line(line, 1).line(line, 2)).await,
                more,
                "a line given twice is refunded the both of them"
            );
            assert_eq!(
                refused(order.refund("re_1").line(line + 99, 1)).await,
                Error::LineNotFound { line: line + 99 }
            );
            assert_eq!(
                refused(order.refund("re_1").amount(usd("38.01"))).await,
                Error::RefundTooLarge {
                    refundable: usd("38.00")
                }
            );
            let euros = Money::of("5.00", "EUR").unwrap();
            let euros = refused(order.refund("re_1").amount(euros)).await;
            assert!(matches!(euros, Error::Money(_)), "{euros:?}");
            assert!(order.refunds().await.unwrap().is_empty());
            assert_eq!(
                Outbox::pending().await.unwrap(),
                3,
                "the two placed and the one paid only"
            );

            let refund = order.refund("r".repeat(191)).all().await.unwrap();
            assert_eq!(refund.amount, usd("38.00"), "191 characters fit");
            assert_eq!(
                invalid(order.refund("re_2").all()).await,
                "This order has nothing left to refund."
            );
            assert_eq!(
                refused(order.refund("re_2").amount(usd("0.01"))).await,
                Error::RefundTooLarge {
                    refundable: usd("0.00")
                }
            );
        })
        .await;
}

#[tokio::test]
async fn two_servers_refunding_the_last_of_it_at_once_refund_it_once() {
    let cluster = cluster(2).await;
    let order = cluster.on(0, async || paid(shirt()).await).await;
    let refunds = cluster
        .race(2, |server| {
            let mut order = order.clone();
            Box::pin(async move {
                order
                    .refund(format!("re_{server}"))
                    .amount(usd("19.00"))
                    .await
            })
        })
        .await;
    let refused: Vec<_> = refunds
        .iter()
        .filter_map(|refund| refund.as_ref().err())
        .map(error)
        .collect();
    assert_eq!(
        refused,
        [Error::RefundTooLarge {
            refundable: usd("0.00")
        }]
    );
    cluster
        .on(1, async || {
            let order = Order::find_by_number(&order.number).await.unwrap();
            order.assert_payment(PaymentStatus::Refunded);
            assert_eq!(order.refunded, usd("19.00"));
            assert_eq!(order.refunds().await.unwrap().len(), 1);
        })
        .await;
}

#[tokio::test]
async fn the_same_reference_again_is_the_refund_already_recorded() {
    let cluster = cluster(2).await;
    let order = cluster
        .on(0, async || paid(shirt().quantity(3)).await)
        .await;
    let line = order.lines[0].id;
    let refunds = cluster
        .race(2, |_| {
            let mut order = order.clone();
            Box::pin(async move { order.refund("re_1").line(line, 1).await.unwrap().id })
        })
        .await;
    assert_eq!(refunds[0], refunds[1], "one refund, on both servers");
    cluster
        .on(1, async || {
            let mut order = order.clone();
            let again = order.refund("re_1").amount(usd("5.00")).await.unwrap();
            assert_eq!((again.id, again.amount), (refunds[0], usd("19.00")));
            assert_eq!(
                (order.refunded, order.lines[0].refunded_quantity),
                (usd("19.00"), 1)
            );
            order
                .assert_history(&[
                    OrderAction::Placed,
                    OrderAction::Paid,
                    OrderAction::Refunded,
                ])
                .await;
            assert_eq!(events::<OrderRefunded>().await.len(), 1);
        })
        .await;
}

#[tokio::test]
async fn refunding_what_hasnt_shipped_fulfils_the_order() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let mut order = paid(shirt().quantity(2)).await;
            let line = order.lines[0].id;
            order.fulfil().line(line, 1).await.unwrap();
            order.refund("re_1").line(line, 1).await.unwrap();
            order.assert_fulfilment(FulfilmentStatus::Fulfilled);
            assert!(order.fulfilled_at.is_some());
        })
        .await;
}

#[cfg(feature = "inventory")]
mod stock {
    use laravel_inventory::{
        HoldsStock, Inventory, InventoryServiceProvider, MovementReason, Variant, testing,
    };
    use laravel_orders::OrderRefunded;
    use laravel_orders::prelude::*;

    use super::{common, paid, pay, shirt};

    async fn cluster() -> common::Cluster {
        common::cluster_of(1, |app| {
            app.with_providers(|providers| {
                providers.add(InventoryServiceProvider::new());
                providers.add(OrdersServiceProvider::new());
            })
        })
        .await
    }

    /// An order of `quantity` of `variant` on each of `lines` lines, holding `held` of it, paid.
    async fn sold(variant: &Variant, lines: usize, quantity: i64, held: i64) -> Order {
        let line = shirt()
            .quantity(quantity)
            .buyable("inventory_variants", variant.id);
        let new = (0..lines).fold(NewOrder::new(), |new, _| new.line(line.clone()));
        let order = Order::place(new).await.unwrap();
        order.hold(variant, held).await.unwrap();
        pay(order).await
    }

    #[tokio::test]
    async fn restocking_puts_the_items_back_once() {
        let cluster = cluster().await;
        cluster
            .on(0, async || {
                let variant = testing::variant(10).await;
                let mut order = sold(&variant, 1, 3, 3).await;
                testing::assert_available(&variant, 7).await;
                let line = order.lines[0].id;
                for _ in 0..2 {
                    order.refund("re_1").line(line, 2).restock().await.unwrap();
                }
                testing::assert_moved(&variant, MovementReason::Return, 2).await;
                testing::assert_available(&variant, 9).await;
                assert_eq!(
                    (
                        order.lines[0].refunded_quantity,
                        order.lines[0].restocked_quantity
                    ),
                    (2, 2)
                );
                let events = common::events::<OrderRefunded>().await;
                assert!(events.len() == 1 && events[0].restocked);
            })
            .await;
    }

    #[tokio::test]
    async fn items_stay_out_of_stock_unless_restocked() {
        let cluster = cluster().await;
        cluster
            .on(0, async || {
                let variant = testing::variant(10).await;
                let mut order = paid(
                    shirt()
                        .quantity(3)
                        .buyable("inventory_variants", variant.id),
                )
                .await;
                let line = order.lines[0].id;
                order.refund("re_1").line(line, 2).await.unwrap();
                order.refund("re_2").all().await.unwrap();
                testing::assert_available(&variant, 10).await;
                assert_eq!(order.lines[0].restocked_quantity, 0);
            })
            .await;
    }

    #[tokio::test]
    async fn stock_the_order_never_took_doesnt_come_back() {
        let cluster = cluster().await;
        cluster
            .on(0, async || {
                let variant = testing::variant(10).await;
                let mut held_nothing = paid(
                    shirt()
                        .quantity(3)
                        .buyable("inventory_variants", variant.id),
                )
                .await;
                held_nothing.refund("re_1").all().restock().await.unwrap();
                testing::assert_available(&variant, 10).await;
                assert_eq!(held_nothing.lines[0].restocked_quantity, 0);

                // Paid after its hold ran out, so nothing was sold.
                let lapsed = Order::place(
                    NewOrder::new().line(
                        shirt()
                            .quantity(2)
                            .buyable("inventory_variants", variant.id),
                    ),
                )
                .await
                .unwrap();
                let hold = lapsed.hold(&variant, 2).await.unwrap();
                testing::expire(&hold).await;
                Inventory::sweep().await.unwrap();
                let mut lapsed = pay(lapsed).await;
                lapsed.refund("re_1").all().restock().await.unwrap();
                testing::assert_available(&variant, 10).await;
                assert_eq!(lapsed.lines[0].restocked_quantity, 0);
            })
            .await;
    }

    #[tokio::test]
    async fn restocking_puts_back_no_more_than_the_holds_took() {
        let cluster = cluster().await;
        cluster
            .on(0, async || {
                let variant = testing::variant(10).await;
                let mut order = sold(&variant, 2, 2, 3).await;
                testing::assert_available(&variant, 7).await;
                order.refund("re_1").all().restock().await.unwrap();
                testing::assert_available(&variant, 10).await;
                let restocked = order.lines.iter().map(|line| line.restocked_quantity);
                assert_eq!(restocked.sum::<i64>(), 3);
            })
            .await;
    }
}
