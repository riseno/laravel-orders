//! The domain events. Each is written to the outbox in the transaction that made the change, then
//! dispatched as a Laravel event, so a `#[listener]` hears it and `#[listener(queued)]` hands it to
//! the queue. Delivery is at least once: deduplicate on `id` with
//! [`Inbox::once`](crate::Inbox::once). Each names the order by `order_id`, `organization_id` and
//! `number`.

use laravel::event::Event;
use laravel::queue::Queueable;
use laravel_currency::Money;
use serde::{Deserialize, Serialize};

use crate::integrations::organization::in_organization;
use crate::{Error, Order};

pub(crate) mod outbox;

pub use outbox::{Inbox, Outbox};

/// A domain event's name and id, as the outbox stores it.
pub trait OrderEvent: Serialize + Send + Sync + 'static {
    /// The name the outbox stores, which is the type's name.
    const NAME: &'static str;

    /// The event's id, a ULID, the same on every delivery.
    fn id(&self) -> &str;
}

macro_rules! events {
    ($($(#[$meta:meta])* $name:ident { $($(#[$field_meta:meta])* pub $field:ident: $ty:ty,)* })*) => {
        $(
            $(#[$meta])*
            #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Event, Queueable)]
            #[non_exhaustive]
            pub struct $name {
                /// The event's id, a ULID, the same on every delivery.
                pub id: String,
                pub order_id: i64,
                /// The order's organization, `0` without the `organization` feature.
                pub organization_id: i64,
                /// The order's number, such as `#1001`.
                pub number: String,
                $($(#[$field_meta])* pub $field: $ty,)*
            }

            impl $name {
                /// The order, with its lines, read in its own organization, as a listener and
                /// a queued job have none current. Change it in
                /// `Organization::execute(..)` too.
                ///
                /// # Errors
                ///
                /// One that [`is_order_not_found`](crate::OrderError::is_order_not_found) when
                /// the order or its organization is gone.
                pub async fn order(&self) -> laravel::Result<Order> {
                    order(self.order_id, self.organization_id).await
                }
            }

            impl OrderEvent for $name {
                const NAME: &'static str = stringify!($name);

                fn id(&self) -> &str {
                    &self.id
                }
            }
        )*

        /// Dispatch an outbox row's event by its name.
        pub(crate) async fn dispatch(name: &str, payload: &str) -> laravel::Result<()> {
            match name {
                $(stringify!($name) => laravel::event::dispatch(serde_json::from_str::<$name>(payload)?).await,)*
                other => Err(laravel::Error::msg(format!("the outbox has an event it doesn't know: `{other}`"))),
            }
        }
    };
}

/// Order `id` of organization `organization_id`, with its lines, read in that organization.
async fn order(id: i64, organization_id: i64) -> laravel::Result<Order> {
    let row = Order::id.eq(id) & Order::organization_id.eq(organization_id);
    in_organization(organization_id, || Order::read(row))
        .await?
        .ok_or_else(|| Error::NotFound.into())
}

events! {
    /// An order was placed.
    ///
    /// ```no_run
    /// use laravel_orders::OrderPlaced;
    ///
    /// laravel::Application::configure().with_events(|events, _| {
    ///     events.listen(async |placed: laravel::event::Event<OrderPlaced>| {
    ///         tracing::info!(order = placed.number, total = %placed.total, "Order placed");
    ///     });
    /// });
    /// ```
    OrderPlaced {
        /// What the customer is to pay.
        pub total: Money,
    }

    /// An order's payment was recorded, and its stock and codes were sold.
    ///
    /// ```no_run
    /// use laravel_orders::OrderPaid;
    ///
    /// laravel::Application::configure().with_events(|events, _| {
    ///     events.listen(async |paid: laravel::event::Event<OrderPaid>| {
    ///         tracing::info!(order = paid.number, reference = paid.reference, "Order paid");
    ///     });
    /// });
    /// ```
    OrderPaid {
        /// The gateway that took it, such as `stripe`.
        pub gateway: String,
        /// The gateway's reference, such as a payment intent's id.
        pub reference: String,
        pub amount: Money,
    }

    /// More of an order's lines shipped.
    ///
    /// ```no_run
    /// use laravel_orders::OrderFulfilled;
    ///
    /// laravel::Application::configure().with_events(|events, _| {
    ///     events.listen(async |shipped: laravel::event::Event<OrderFulfilled>| {
    ///         tracing::info!(order = shipped.number, complete = shipped.fulfilled, "Order shipped");
    ///     });
    /// });
    /// ```
    OrderFulfilled {
        /// Each line that shipped this time, and how many of it.
        pub lines: Vec<(i64, i64)>,
        /// Whether every line has shipped now.
        pub fulfilled: bool,
    }

    /// An order was cancelled, or expired unpaid.
    ///
    /// ```no_run
    /// use laravel_orders::OrderCancelled;
    ///
    /// laravel::Application::configure().with_events(|events, _| {
    ///     events.listen(async |cancelled: laravel::event::Event<OrderCancelled>| {
    ///         tracing::info!(order = cancelled.number, expired = cancelled.expired, "Order cancelled");
    ///     });
    /// });
    /// ```
    OrderCancelled {
        /// Whether it expired unpaid, rather than being cancelled.
        pub expired: bool,
        /// Why, as `.because(..)` gave it.
        pub reason: Option<String>,
    }

    /// A refund of an order was recorded.
    ///
    /// ```no_run
    /// use laravel_orders::OrderRefunded;
    ///
    /// laravel::Application::configure().with_events(|events, _| {
    ///     events.listen(async |refunded: laravel::event::Event<OrderRefunded>| {
    ///         tracing::info!(order = refunded.number, amount = %refunded.amount, "Order refunded");
    ///     });
    /// });
    /// ```
    OrderRefunded {
        /// The [`OrderRefund`](crate::OrderRefund)'s id.
        pub refund_id: i64,
        pub amount: Money,
        /// Whether it asked for its lines' stock back; each line's `restocked_quantity` says what
        /// went.
        pub restocked: bool,
    }

    /// A payment came for an order that was cancelled or expired. It's recorded and nothing else
    /// changes: refund it through the gateway.
    ///
    /// ```no_run
    /// use laravel::event::listener;
    /// use laravel_orders::{Inbox, LatePaymentReceived};
    ///
    /// #[listener(queued)]
    /// async fn refund_late(late: laravel::event::Event<LatePaymentReceived>) -> laravel::Result<()> {
    ///     Inbox::once("refund-late-payments", &late.id, async || {
    ///         // Refund late.reference through late.gateway...
    ///         Ok(())
    ///     })
    ///     .await?;
    ///     Ok(())
    /// }
    /// ```
    LatePaymentReceived {
        pub gateway: String,
        pub reference: String,
        pub amount: Money,
    }

    /// An order was paid after some of what it kept ran out, as an order that never expires has
    /// after the siblings' 30 days: the payment is recorded and the order paid, and what was left
    /// sold and redeemed. Hold the stock again and ship, or refund.
    ///
    /// ```no_run
    /// use laravel::event::listener;
    /// use laravel_orders::{HoldsLapsed, Inbox};
    ///
    /// #[listener(queued)]
    /// async fn restock(lapsed: laravel::event::Event<HoldsLapsed>) -> laravel::Result<()> {
    ///     Inbox::once("paid-after-holds-lapsed", &lapsed.id, async || {
    ///         for (variant, quantity) in &lapsed.variants {
    ///             // Hold `quantity` of `variant` again, or refund the order...
    ///         }
    ///         Ok(())
    ///     })
    ///     .await?;
    ///     Ok(())
    /// }
    /// ```
    HoldsLapsed {
        /// Each laravel-inventory variant whose hold ran out, and its quantity, which wasn't
        /// sold.
        pub variants: Vec<(i64, i64)>,
        /// Each laravel-discount code that wasn't redeemed. laravel-discount redeems an order's
        /// codes all or none, so when one's reservation ran out, they're all here.
        pub codes: Vec<String>,
    }
}
