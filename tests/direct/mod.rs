//! An order's rows written as paying, shipping and waiting would leave them, until step 5 has
//! these tests pay and ship through the package.

#![allow(dead_code, reason = "each test file uses some of these")]

use laravel::db::{self, col, values};
use laravel::time::{SignedDuration, Timestamp};
use laravel_orders::OrderEvent;
use laravel_orders::prelude::*;

/// Marks `order` paid in full, as a payment would.
pub async fn paid(order: &Order) {
    db::table("orders")
        .filter(col("id").eq(order.id) & col("organization_id").eq(order.organization_id))
        .update(values! {
            paid_amount: order.total.amount,
            paid_currency: order.total.currency.code(),
            payment_status: "paid",
            paid_at: laravel::now(),
            expires_at: None::<Timestamp>,
        })
        .await
        .unwrap();
}

/// Marks `quantity` of line `line` of `order` shipped, as fulfilling would.
pub async fn shipped(order: &Order, line: i64, quantity: i64) {
    let organization = col("organization_id").eq(order.organization_id);
    db::table("order_lines")
        .filter(col("id").eq(line) & organization.clone())
        .update(values! { fulfilled_quantity: quantity })
        .await
        .unwrap();
    db::table("orders")
        .filter(col("id").eq(order.id) & organization)
        .update(values! { fulfilment_status: "partial" })
        .await
        .unwrap();
}

/// Makes `order`'s time to pay run out an hour ago.
pub async fn past(order: &Order) {
    db::table("orders")
        .filter(col("id").eq(order.id) & col("organization_id").eq(order.organization_id))
        .update(values! { expires_at: laravel::now() - SignedDuration::from_hours(1) })
        .await
        .unwrap();
}

/// `order` as its row is now, without its lines.
pub async fn reread(order: &Order) -> Order {
    Order::query()
        .filter(Order::id.eq(order.id) & Order::organization_id.eq(order.organization_id))
        .first()
        .await
        .unwrap()
        .expect("the order is still there")
}

/// The outbox's events of type `E`, oldest first.
pub async fn events<E: OrderEvent + serde::de::DeserializeOwned>() -> Vec<E> {
    db::table("orders_outbox")
        .filter(col("name").eq(E::NAME))
        .order_by(col("id").asc())
        .pluck::<String>("payload")
        .await
        .unwrap()
        .iter()
        .map(|payload| serde_json::from_str(payload).unwrap())
        .collect()
}
