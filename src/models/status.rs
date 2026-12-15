use laravel::prelude::*;
use serde::{Deserialize, Serialize};

/// What's been paid for an order, and refunded of it. A cancelled order keeps its payment
/// status: pending if it was never paid, refunded if it was.
///
/// ```
/// use laravel_orders::PaymentStatus;
///
/// assert_eq!(serde_json::to_value(PaymentStatus::PartlyRefunded).unwrap(), "partly_refunded");
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PaymentStatus {
    /// Waiting for payment.
    #[default]
    Pending,
    /// Paid in full.
    Paid,
    /// Paid, and some of it refunded.
    PartlyRefunded,
    /// Paid, and all of it refunded.
    Refunded,
}

/// How much of an order has shipped.
///
/// ```
/// use laravel_orders::FulfilmentStatus;
///
/// assert_eq!(serde_json::to_value(FulfilmentStatus::Partial).unwrap(), "partial");
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum FulfilmentStatus {
    /// Nothing has shipped.
    #[default]
    Unfulfilled,
    /// Some of the lines have shipped.
    Partial,
    /// Every line has shipped, but what was refunded before it shipped.
    Fulfilled,
}
