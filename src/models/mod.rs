//! An order, its lines and history, and how one is placed and numbered.

mod address;
mod cancel;
pub(crate) mod clock;
mod find;
mod fulfil;
mod history;
mod line;
mod new_order;
mod numbers;
mod order;
mod place;
mod status;

pub use address::{Address, ShippingMethod};
pub use cancel::PendingCancel;
pub use fulfil::PendingFulfilment;
pub use history::{OrderAction, OrderHistory};
pub use line::OrderLine;
#[cfg(feature = "cart")]
pub(crate) use new_order::is_email;
pub use new_order::{NewLine, NewOrder};
pub use numbers::Numbering;
pub(crate) use numbers::{NumberFn, Numbers};
pub(crate) use order::ATTEMPTS;
pub use order::Order;
pub use place::PendingPlace;
pub use status::{FulfilmentStatus, PaymentStatus};
