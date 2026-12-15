#![doc = include_str!("../README.md")]

mod console;
mod error;
mod events;
mod integrations;
mod models;
mod payments;
mod policies;
mod service_provider;
mod testing;

#[cfg(test)]
extern crate self as laravel_orders;
#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod common;

pub use error::{Error, OrderError};
pub use events::{
    HoldsLapsed, Inbox, LatePaymentReceived, OrderCancelled, OrderEvent, OrderFulfilled, OrderPaid,
    OrderPlaced, OrderRefunded, Outbox,
};
pub use models::*;
pub use payments::*;
pub use policies::OrderPolicy;
pub use service_provider::{NumberFormat, OrdersConfig, OrdersServiceProvider};

/// What most code needs: `use laravel_orders::prelude::*;`, with laravel-currency's `Money` and
/// `Currency` and Laravel's `ToSpan`, as in `2.hours()`, beside the package's own.
pub mod prelude {
    pub use crate::{
        Address, Error, FulfilmentStatus, NewLine, NewOrder, NumberFormat, Order, OrderAction,
        OrderError, OrderHistory, OrderLine, OrderPayment, OrderRefund, OrderRefundLine,
        OrdersConfig, OrdersServiceProvider, Payment, PaymentStatus, ShippingMethod,
    };
    pub use laravel::time::ToSpan;
    pub use laravel_currency::{Currency, Money};
}
