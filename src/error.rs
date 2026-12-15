use laravel::errors::Status;
use laravel_currency::Money;
use serde::Serialize;
use serde_json::{Value, json};

/// Why an order couldn't be found, placed or changed. Its `Display` is for the developer, and
/// says what to do next in code; [`message`](Self::message) is for the customer, in plain words;
/// [`code`](Self::code) names it for a client.
///
/// The package's async calls return a `laravel::Error` that carries it. Returned from a handler
/// with `?`, an order or line that isn't the customer's answers `404`, a change the order's
/// status doesn't allow `409`, a payment, refund or argument that's wrong `422`, and a setting
/// that's wrong `500`. A request that expects JSON, refused with a 4xx, gets
/// `{"message": .., "error": .., ..}`: the plain message, the code, and the error's fields, even
/// with `APP_DEBUG` off; the developer's message is logged at `debug`. [`OrderError`] checks
/// which it is, and [`Error::from_laravel`] gets it back to match on its fields:
///
/// ```no_run
/// use laravel_orders::prelude::*;
///
/// # async fn example(line: NewLine) -> laravel::Result<()> {
/// match Order::place(NewOrder::new().line(line)).await {
///     Ok(order) => { /* show order.number */ }
///     Err(error) if error.is_invalid_argument() => { /* show error's message */ }
///     Err(error) => return Err(error),
/// }
/// # Ok(()) }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Status, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Error {
    /// No order has that id in the current organization: it's another shop's or another
    /// customer's, or it was never placed. Another customer's order is not found, not forbidden,
    /// so ids can't be probed.
    #[error(
        "No order has that id in this shop: it's another shop's or another customer's, or it was never placed; find a customer's order with Order::find_for(customer, id)"
    )]
    #[status(404)]
    NotFound,

    /// With the `organization` feature, no shop was current, so a lookup by id or number found
    /// only the orders placed outside any shop. A webhook or a job has no shop of its own: run the
    /// lookup in `shop.execute(..)`, with the shop from the gateway's metadata or the job's.
    #[error(
        "No shop is current, so only orders placed outside any shop were looked in: run it in shop.execute(..), with the shop from your gateway's metadata in a webhook, or put laravel-organization's IdentifyOrganization middleware on the route"
    )]
    #[status(404)]
    NoShop,

    /// The order has no line `line`: it's another order's.
    #[error(
        "Line {line} isn't in the order: it's another order's; read the line ids from order.lines"
    )]
    #[status(404)]
    LineNotFound { line: i64 },

    /// The order was cancelled, or expired unpaid, so it can't change.
    #[error(
        "The order was cancelled, so it can't change: place a new order, or check order.is_cancelled() first"
    )]
    #[status(409)]
    Cancelled,

    /// The order isn't paid, so it can't ship or be refunded.
    #[error(
        "The order isn't paid, so it can't ship or be refunded: record its payment with order.mark_paid(Payment::new(..)) first"
    )]
    #[status(409)]
    NotPaid,

    /// A line of the order has shipped, so it can't be cancelled.
    #[error(
        "A line of the order has shipped, so it can't be cancelled: refund the lines with order.refund(reference).line(line, quantity) instead"
    )]
    #[status(409)]
    NotCancellable,

    /// A payment of `given` was recorded against an order whose total is `expected`.
    #[error(
        "The payment is {given}, but the order's total is {expected}: refund it through your gateway, and pass the amount the gateway took, never order.total"
    )]
    #[status(422)]
    AmountMismatch { expected: Money, given: Money },

    /// A refund is more than the `refundable` left of what was paid.
    #[error(
        "The refund is more than the {refundable} left to refund: refund {refundable} at most, as order.refundable() says"
    )]
    #[status(422)]
    RefundTooLarge { refundable: Money },

    /// An argument isn't one the call can take. `reason` says what to fix in a customer's words,
    /// such as "An order needs at least one item.", and is the `message` a JSON client gets;
    /// `message` says it for the developer, naming the call.
    ///
    /// ```
    /// use laravel_orders::Error;
    ///
    /// let error = Error::Invalid {
    ///     reason: "An order needs at least one item.".into(),
    ///     message: "Order::place(..) has no lines: add one with .line(NewLine::new(title, price))".into(),
    /// };
    /// assert_eq!(error.message(), "An order needs at least one item.");
    /// ```
    #[error("{message}")]
    #[status(422)]
    Invalid {
        #[serde(skip)]
        reason: String,
        message: String,
    },

    /// A setting isn't one the package can work with, as `message` says.
    #[error("{setting} {message}")]
    #[status(500)]
    Config { setting: String, message: String },

    /// Money was refused by laravel-currency, as its message says: a price in another currency
    /// than the order's, or a total too large.
    #[error(transparent)]
    #[status(422)]
    #[serde(skip)]
    Money(#[from] laravel_currency::Error),
}

/// [`Error::NoShop`] when no shop is current, so a lookup that finds nothing says why, else
/// [`Error::NotFound`].
pub(crate) fn not_found() -> Error {
    #[cfg(feature = "organization")]
    if laravel_organization::Organization::current().is_none() {
        return Error::NoShop;
    }
    Error::NotFound
}

impl Error {
    /// The error of a setting that's wrong, as `message` says.
    pub(crate) fn config(setting: &str, message: impl Into<String>) -> Self {
        Self::Config {
            setting: setting.to_owned(),
            message: message.into(),
        }
    }

    /// The error of an argument that's wrong: `reason` for the customer, `message` for the
    /// developer.
    pub(crate) fn invalid(reason: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Invalid {
            reason: reason.into(),
            message: message.into(),
        }
    }

    /// What to tell the customer, in plain words, unlike the developer's `Display`. It's the
    /// `message` a JSON client gets.
    ///
    /// ```
    /// use laravel_orders::Error;
    ///
    /// let gone = Error::LineNotFound { line: 7 };
    /// assert_eq!(gone.message(), "That item isn't in this order.");
    /// assert!(gone.to_string().contains("order.lines"));
    /// ```
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::NotFound | Self::NoShop => "We can't find that order.".to_owned(),
            Self::LineNotFound { .. } => "That item isn't in this order.".to_owned(),
            Self::Cancelled => "This order has been cancelled.".to_owned(),
            Self::NotPaid => "This order hasn't been paid for yet.".to_owned(),
            Self::NotCancellable => {
                "This order has already started shipping, so it can't be cancelled.".to_owned()
            }
            Self::AmountMismatch { .. } => {
                "The payment doesn't match the order's total.".to_owned()
            }
            Self::RefundTooLarge { .. } => {
                "That's more than can be refunded on this order.".to_owned()
            }
            Self::Config { .. } => "Orders aren't set up yet.".to_owned(),
            Self::Invalid { reason, .. } => reason.clone(),
            Self::Money(error) => error.to_string(),
        }
    }

    /// The body a JSON client gets: the plain [`message`](Self::message), the
    /// [`code`](Self::code) as `error`, and the error's fields but a `message` of its own, which
    /// the plain message says.
    pub(crate) fn body(&self) -> Value {
        let mut body = json!({ "message": self.message(), "error": self.code() });
        if let Ok(Value::Object(tagged)) = serde_json::to_value(self)
            && let Some((_, Value::Object(fields))) = tagged.into_iter().next()
        {
            for (field, value) in fields {
                if field != "message" {
                    body[field] = value;
                }
            }
        }
        body
    }

    /// The package's error inside a `laravel::Error`, as the async calls return it.
    ///
    /// ```
    /// use laravel_orders::Error;
    ///
    /// let error: laravel::Error = Error::LineNotFound { line: 7 }.into();
    ///
    /// assert!(matches!(Error::from_laravel(&error), Some(Error::LineNotFound { line: 7 })));
    /// ```
    #[must_use]
    pub fn from_laravel(error: &laravel::Error) -> Option<&Self> {
        error.downcast_ref::<Self>()
    }
}

/// The checks of [`OrderError`], each of a variant, or two, with its doc comment and example, and
/// the code a client gets: the check's name without `is_`, unless it's given.
macro_rules! checks {
    (@code $method:ident) => { &stringify!($method)[3..] };
    (@code $method:ident $code:literal) => { $code };
    ($($method:ident => $variant:ident $(| $also:ident)? $(as $code:literal)?,)*) => {
        /// Checks on a `laravel::Error` for each error, so the common case needs no `match`:
        /// `error.is_cancelled()`. It's in the prelude. [`Error::from_laravel`] gets the error
        /// back, to match on its fields. No check shares a name with a sibling package's, so
        /// laravel-cart's, laravel-discount's, laravel-inventory's and
        /// laravel-shipping-calculator's checks can be in scope with it: the order's are
        /// `is_order_not_found`, `is_order_line_not_found`, `is_invalid_argument`,
        /// `is_orders_misconfigured` and `is_money_rejected`, where theirs are
        /// `is_line_not_found`, `is_invalid_input`, `is_invalid`, `is_misconfigured`,
        /// `is_config`, `is_money_refused` and `is_money`.
        ///
        /// ```no_run
        /// use laravel_orders::prelude::*;
        ///
        /// # async fn example(line: NewLine) -> laravel::Result<()> {
        /// match Order::place(NewOrder::new().line(line)).await {
        ///     Err(error) if error.is_money_rejected() => { /* lines in two currencies */ }
        ///     result => { result?; }
        /// }
        /// # Ok(()) }
        /// ```
        pub trait OrderError {
            $(
                #[doc = concat!("Whether this is [`Error::", stringify!($variant), "`]", $(" or [`Error::", stringify!($also), "`]",)? ".")]
                ///
                /// ```
                /// use laravel_orders::prelude::*;
                ///
                #[doc = concat!("fn refused(error: &laravel::Error) -> bool {\n    error.", stringify!($method), "()\n}")]
                /// ```
                fn $method(&self) -> bool;
            )*
        }

        impl Error {
            /// The error's name for a client, as JSON's `error` gives it: its check's name
            /// without `is_`, such as `order_not_found` for
            /// [`is_order_not_found`](OrderError::is_order_not_found), but `invalid` for
            /// [`is_invalid_argument`](OrderError::is_invalid_argument), as the siblings name it.
            ///
            /// ```
            /// use laravel_orders::Error;
            ///
            /// assert_eq!(Error::NotFound.code(), "order_not_found");
            /// assert_eq!(Error::NoShop.code(), "order_not_found");
            /// ```
            #[must_use]
            pub fn code(&self) -> &'static str {
                match self {
                    $(Self::$variant { .. } $(| Self::$also { .. })? => checks!(@code $method $($code)?),)*
                }
            }
        }

        impl OrderError for laravel::Error {
            $(
                fn $method(&self) -> bool {
                    matches!(self.downcast_ref(), Some(Error::$variant { .. } $(| Error::$also { .. })?))
                }
            )*
        }
    };
}

checks! {
    is_order_not_found => NotFound | NoShop,
    is_order_line_not_found => LineNotFound,
    is_cancelled => Cancelled,
    is_not_paid => NotPaid,
    is_not_cancellable => NotCancellable,
    is_amount_mismatch => AmountMismatch,
    is_refund_too_large => RefundTooLarge,
    is_invalid_argument => Invalid as "invalid",
    is_orders_misconfigured => Config,
    is_money_rejected => Money,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::usd;

    #[test]
    fn gives_json_clients_a_code_a_plain_message_and_the_fields() {
        let mismatch = Error::AmountMismatch {
            expected: usd("38.00"),
            given: usd("19.00"),
        };
        assert_eq!(
            mismatch.body(),
            json!({
                "message": "The payment doesn't match the order's total.",
                "error": "amount_mismatch",
                "expected": { "amount": 3800, "currency": "USD" },
                "given": { "amount": 1900, "currency": "USD" },
            })
        );
        assert!(mismatch.to_string().contains("order.total"));

        assert_eq!(
            Error::NotFound.body(),
            json!({ "message": "We can't find that order.", "error": "order_not_found" }),
            "nothing says whose the order is"
        );
        assert_eq!(Error::NoShop.body(), Error::NotFound.body());
        assert_eq!(
            Error::LineNotFound { line: 3 }.body(),
            json!({ "message": "That item isn't in this order.", "error": "order_line_not_found", "line": 3 })
        );
        assert_eq!(
            Error::NotCancellable.body(),
            json!({
                "message": "This order has already started shipping, so it can't be cancelled.",
                "error": "not_cancellable",
            })
        );
        assert!(Error::NotCancellable.to_string().contains("order.refund("));
        assert_eq!(
            Error::invalid(
                "An order needs at least one item.",
                "Order::place(..) has no lines: add one with .line(..)"
            )
            .body(),
            json!({ "message": "An order needs at least one item.", "error": "invalid" }),
            "the customer is told why, and the developer's message stays in the log"
        );
        assert_eq!(
            Error::config("ORDERS_NUMBER_START", "is 0").body(),
            json!({ "message": "Orders aren't set up yet.", "error": "orders_misconfigured", "setting": "ORDERS_NUMBER_START" })
        );

        let money = Error::Money(laravel_currency::Error::Overflow).body();
        assert_eq!(money["error"], "money_rejected");
        assert!(money["message"].as_str().unwrap().contains("too large"));
    }
}
