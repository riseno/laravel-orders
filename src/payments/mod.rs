//! What was paid for an order and refunded of it. Payment is recorded, not taken: the app takes
//! the money its own way, then tells the order, and each record is idempotent on its reference.

mod payment;
mod refund;

pub use payment::{OrderPayment, Payment};
pub use refund::{OrderRefund, OrderRefundLine, PendingRefund};
pub(crate) use refund::{Refund, reason_fits};
