//! Shipping a paid order's lines, some at a time or all that's left: what it changes, what it
//! refuses, and servers shipping the last unit at once.

mod common;

use common::{cluster, error, usd};
use laravel_orders::OrderFulfilled;
use laravel_orders::prelude::*;

/// Two shirts and a mug, paid: `(order, shirt, mug)`, the lines' ids.
async fn paid() -> (Order, i64, i64) {
    let mut order = unpaid().await;
    order
        .mark_paid(Payment::new(
            "stripe",
            format!("pi_{}", order.id),
            order.total,
        ))
        .await
        .unwrap();
    let (shirt, mug) = (order.lines[0].id, order.lines[1].id);
    (order, shirt, mug)
}

async fn unpaid() -> Order {
    Order::place(
        NewOrder::new()
            .customer(42)
            .line(NewLine::new("Shirt", usd("19.00")).quantity(2))
            .line(NewLine::new("Mug", usd("8.50"))),
    )
    .await
    .unwrap()
}

/// Every `OrderFulfilled` in the outbox, oldest first.
async fn fulfilled() -> Vec<OrderFulfilled> {
    common::events().await
}

/// How many of each line have shipped, in the order they were placed.
fn shipped(order: &Order) -> Vec<i64> {
    order
        .lines
        .iter()
        .map(|line| line.fulfilled_quantity)
        .collect()
}

/// The reason `order.fulfil()..` gave for refusing, when it's `Invalid`.
fn refused(failed: &laravel::Error) -> String {
    match error(failed) {
        invalid @ Error::Invalid { .. } => invalid.message(),
        other => panic!("not Invalid: {other:?}"),
    }
}

#[tokio::test]
async fn an_order_ships_some_then_the_rest() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let (mut order, shirt, mug) = paid().await;
            let saved = order.fulfil().line(shirt, 1).await.unwrap();
            assert_eq!(shipped(&saved), [1, 0]);
            assert_eq!(shipped(&order), [1, 0], "self is the order as it's saved");
            order.assert_fulfilment(FulfilmentStatus::Partial);
            assert_eq!(order.fulfilled_at, None);

            order.fulfil().all().await.unwrap();
            assert_eq!(shipped(&order), [2, 1]);
            order
                .assert_fulfilment(FulfilmentStatus::Fulfilled)
                .assert_history(&[
                    OrderAction::Placed,
                    OrderAction::Paid,
                    OrderAction::Fulfilled,
                    OrderAction::Fulfilled,
                ])
                .await;
            assert!(order.fulfilled_at.is_some());

            let events = fulfilled().await;
            assert_eq!(
                events
                    .iter()
                    .map(|event| (event.order_id, event.lines.clone(), event.fulfilled))
                    .collect::<Vec<_>>(),
                [
                    (order.id, vec![(shirt, 1)], false),
                    (order.id, vec![(shirt, 1), (mug, 1)], true),
                ]
            );
        })
        .await;
}

#[tokio::test]
async fn a_line_given_twice_ships_both_quantities() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let (mut order, shirt, _) = paid().await;
            let too_many = order
                .fulfil()
                .line(shirt, 1)
                .line(shirt, 2)
                .await
                .unwrap_err();
            assert_eq!(refused(&too_many), "Only 2 of Shirt can ship.");

            order.fulfil().line(shirt, 1).line(shirt, 1).await.unwrap();
            assert_eq!(shipped(&order), [2, 0]);
            assert_eq!(fulfilled().await[0].lines, [(shirt, 2)]);
        })
        .await;
}

#[tokio::test]
async fn an_unpaid_or_cancelled_order_doesnt_ship() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let mut order = unpaid().await;
            let unpaid = order.fulfil().all().await.unwrap_err();
            assert_eq!(error(&unpaid), Error::NotPaid);

            order.cancel().await.unwrap();
            let cancelled = order.fulfil().all().await.unwrap_err();
            assert_eq!(error(&cancelled), Error::Cancelled);
            assert!(fulfilled().await.is_empty());
        })
        .await;
}

#[tokio::test]
async fn a_partly_refunded_order_ships() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let (mut order, ..) = paid().await;
            order.refund("re_1").amount(usd("5.00")).await.unwrap();
            order.assert_payment(PaymentStatus::PartlyRefunded);
            order.fulfil().all().await.unwrap();
            order.assert_fulfilment(FulfilmentStatus::Fulfilled);
        })
        .await;
}

#[tokio::test]
async fn a_line_of_another_order_isnt_found() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let (mut order, ..) = paid().await;
            let (_, others, _) = paid().await;
            let missing = order.fulfil().line(others, 1).await.unwrap_err();
            assert_eq!(error(&missing), Error::LineNotFound { line: others });
        })
        .await;
}

#[tokio::test]
async fn more_than_is_left_is_refused_and_ships_nothing() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let (mut order, shirt, mug) = paid().await;
            let too_many = order.fulfil().line(shirt, 3).await.unwrap_err();
            assert_eq!(refused(&too_many), "Only 2 of Shirt can ship.");

            // One line refused: the line before it in the call doesn't ship either.
            let too_many = order
                .fulfil()
                .line(shirt, 1)
                .line(mug, 2)
                .await
                .unwrap_err();
            assert_eq!(refused(&too_many), "Only 1 of Mug can ship.");
            assert_eq!(shipped(&order), [0, 0]);
            order.assert_fulfilment(FulfilmentStatus::Unfulfilled);

            order.fulfil().line(mug, 1).await.unwrap();
            let none_left = order.fulfil().line(mug, 1).await.unwrap_err();
            assert_eq!(refused(&none_left), "No more of Mug can ship.");
            assert_eq!(fulfilled().await.len(), 1);
        })
        .await;
}

#[tokio::test]
async fn shipping_needs_something_to_ship() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let (mut order, shirt, _) = paid().await;
            let nothing = order.fulfil().await.unwrap_err();
            assert_eq!(refused(&nothing), "Choose what to ship.");
            let both = order.fulfil().line(shirt, 1).all().await.unwrap_err();
            assert_eq!(refused(&both), "Choose what to ship.");
            let zero = order.fulfil().line(shirt, 0).await.unwrap_err();
            assert_eq!(refused(&zero), "A quantity to ship must be at least 1.");

            order.fulfil().all().await.unwrap();
            let all_shipped = order.fulfil().all().await.unwrap_err();
            assert_eq!(
                refused(&all_shipped),
                "Everything in this order has shipped."
            );
            assert_eq!(fulfilled().await.len(), 1);
        })
        .await;
}

#[tokio::test]
async fn refunded_units_dont_ship() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let (mut order, shirt, mug) = paid().await;
            order.refund("re_1").line(shirt, 1).await.unwrap();
            order.fulfil().all().await.unwrap();
            assert_eq!(shipped(&order), [1, 1]);
            order.assert_fulfilment(FulfilmentStatus::Fulfilled);
            assert_eq!(fulfilled().await[0].lines, [(shirt, 1), (mug, 1)]);

            let refunded = order.fulfil().line(shirt, 1).await.unwrap_err();
            assert_eq!(refused(&refunded), "No more of Shirt can ship.");
        })
        .await;
}

#[tokio::test]
async fn a_shipped_unit_refunded_leaves_none_of_its_line_to_ship() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let (mut order, shirt, mug) = paid().await;
            order.fulfil().line(shirt, 2).await.unwrap();
            // One came back: refunded after it shipped.
            order.refund("re_1").line(shirt, 1).await.unwrap();
            order.assert_fulfilment(FulfilmentStatus::Partial);

            order.fulfil().line(mug, 1).await.unwrap();
            order.assert_fulfilment(FulfilmentStatus::Fulfilled);
            assert!(order.fulfilled_at.is_some());
            let none_left = order.fulfil().line(shirt, 1).await.unwrap_err();
            assert_eq!(refused(&none_left), "No more of Shirt can ship.");
        })
        .await;
}

#[tokio::test]
async fn servers_shipping_the_last_unit_at_once_ship_it_once() {
    let cluster = cluster(2).await;
    let (order, shirt) = cluster
        .on(0, async || {
            let (mut order, shirt, mug) = paid().await;
            order.fulfil().line(shirt, 1).line(mug, 1).await.unwrap();
            (order, shirt)
        })
        .await;
    let results = cluster
        .race(4, |_| {
            let mut order = order.clone();
            Box::pin(async move { order.fulfil().line(shirt, 1).await.map_err(|e| error(&e)) })
        })
        .await;
    let shipped_it: Vec<_> = results
        .iter()
        .filter_map(|result| result.as_ref().ok())
        .collect();
    assert_eq!(shipped_it.len(), 1, "one ships it: {results:?}");
    assert_eq!(shipped(shipped_it[0]), [2, 1]);
    assert!(
        results
            .iter()
            .filter_map(|result| result.as_ref().err())
            .all(|refused| refused.message() == "No more of Shirt can ship."),
        "{results:?}"
    );
    cluster
        .on(1, async || {
            assert_eq!(fulfilled().await.len(), 2);
        })
        .await;
}
