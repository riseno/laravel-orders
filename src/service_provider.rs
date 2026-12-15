use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use laravel::config::{Config, Env, Section};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;
use laravel::http::{IntoResponse, Json};
use laravel::time::{ExactDuration, ToSpan};

use crate::models::{NumberFn, Numbers};
use crate::{Error, Numbering, Outbox};

laravel::db::migrations!(pub(crate) fn migrations = "database/migrations");

/// The most minutes an order waits for payment: under 30 days, so the stock holds and code
/// reservations it takes over for that time and a minute stay within laravel-inventory's and
/// laravel-discount's 30 days.
pub(crate) const MOST_PAY_MINUTES: u64 = 43_199;

/// Registers orders: the `orders` and `order_*` migrations, the outbox publisher every second,
/// `orders:expire` every minute, and the numbers of [`numbers`](Self::numbers); and renders the
/// package's refusals as JSON for a request that expects it. Booting fails, with an error that
/// names what to fix, for a setting out of range.
///
/// ```no_run
/// use laravel::Application;
/// use laravel_orders::prelude::*;
///
/// let app = Application::configure().with_providers(|providers| {
///     providers.add(OrdersServiceProvider::new());
/// });
/// # let _ = app;
/// ```
#[derive(Clone, Default)]
pub struct OrdersServiceProvider {
    numbers: Option<NumberFn>,
}

impl OrdersServiceProvider {
    /// The provider, numbering orders as `ORDERS_NUMBER_FORMAT` says.
    ///
    /// ```
    /// let provider = laravel_orders::OrdersServiceProvider::new();
    /// ```
    #[must_use]
    pub const fn new() -> Self {
        Self { numbers: None }
    }

    /// Numbers orders your way, in place of `ORDERS_NUMBER_FORMAT`: `format` gets the
    /// organization's next sequential [`Numbering::sequence`], from `ORDERS_NUMBER_START`, with
    /// no gaps, and the year. A number must be 1 to 64 characters and no other order's in the
    /// organization: placing is [`Error::Config`] otherwise, and places nothing.
    ///
    /// ```
    /// use laravel_orders::prelude::*;
    ///
    /// let provider = OrdersServiceProvider::new()
    ///     .numbers(|n| format!("WEB-{}-{:05}", n.year, n.sequence));
    /// ```
    #[must_use]
    pub fn numbers(
        mut self,
        format: impl Fn(&Numbering) -> String + Send + Sync + 'static,
    ) -> Self {
        self.numbers = Some(Arc::new(format));
        self
    }
}

impl fmt::Debug for OrdersServiceProvider {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OrdersServiceProvider")
            .field("numbers", &self.numbers.as_ref().map(|_| "custom"))
            .finish()
    }
}

impl ServiceProvider for OrdersServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.migrations().add(migrations());
        // A refusal tells a JSON client what it is and why, in plain words, and leaves the
        // developer's message, which names the calls to make, to the log.
        app.errors().render(|refusal: &Error, request, status| {
            if status.is_server_error() {
                return None;
            }
            // The message may echo a title or an option the customer gave: one line in the log.
            let message = refusal.to_string().replace(char::is_control, " ");
            tracing::debug!(error = refusal.code(), "{message}");
            request
                .expects_json()
                .then(|| (status, Json(refusal.body())).into_response())
        });
        app.instance(Numbers(self.numbers.clone()));
        app.ticks()
            .every(1.second(), async || Outbox::publish().await.map(drop))
            .name("orders:outbox");
        crate::console::register(app);
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        app.config().section::<OrdersConfig>().check()?;
        Ok(())
    }
}

/// The package's settings, read from these variables, then changed in code if the app likes:
///
/// | Variable | Default | What it sets |
/// | --- | --- | --- |
/// | `ORDERS_PAY_WITHIN_MINUTES` | `30` | How long an order waits for payment before it expires: 0 to 43,199, and 0 never expires |
/// | `ORDERS_NUMBER_FORMAT` | `sequential` | `sequential` (`#1001`), `random` (`ORD-7KQ2M9XA`) or `dated` (`2026-000001`) |
/// | `ORDERS_NUMBER_PREFIX` | the format's | What goes before the number, up to 16 characters: `#` for sequential, `ORD-` for random, none for dated |
/// | `ORDERS_NUMBER_START` | `1001` | A shop's first sequential number: 1 to 1,000,000,000 |
///
/// Boot refuses a setting out of range. An order can wait another time with
/// [`pay_within`](crate::PendingPlace::pay_within).
///
/// ```no_run
/// use laravel::Application;
/// use laravel_orders::prelude::*;
///
/// # fn example() {
/// Application::configure().with_config(|config, _env| {
///     let orders = config.section_mut::<OrdersConfig>();
///     orders.pay_within = 2.hours().into();
///     orders.number_format = NumberFormat::Dated;
/// });
/// # }
/// ```
#[derive(Clone, Debug, Section)]
#[non_exhaustive]
pub struct OrdersConfig {
    /// How long an order waits for payment before it expires: 0 to 43,199 minutes, and 0 never
    /// expires.
    #[env("ORDERS_PAY_WITHIN_MINUTES", minutes, default = 30)]
    pub pay_within: ExactDuration,
    /// How orders are numbered, unless the provider has [`numbers`](OrdersServiceProvider::numbers).
    #[env("ORDERS_NUMBER_FORMAT", default = NumberFormat::Sequential)]
    pub number_format: NumberFormat,
    /// What goes before the number, up to 16 characters; `None` is the format's.
    #[env("ORDERS_NUMBER_PREFIX")]
    pub number_prefix: Option<String>,
    /// A shop's first sequential number: 1 to 1,000,000,000.
    #[env("ORDERS_NUMBER_START", default = 1001)]
    pub number_start: u64,
}

impl OrdersConfig {
    /// The settings as the app has them.
    pub(crate) fn current() -> Self {
        laravel::config().section::<Self>().clone()
    }

    /// The settings' error, if one is out of range.
    fn check(&self) -> Result<(), Error> {
        let minutes = self.pay_within.as_secs().div_ceil(60);
        if minutes > MOST_PAY_MINUTES {
            return Err(Error::config(
                "ORDERS_PAY_WITHIN_MINUTES",
                format!(
                    "is {minutes}: give 0 to 43,199 (under 30 days), such as 30, or 0 to never expire"
                ),
            ));
        }
        if let Some(prefix) = &self.number_prefix
            && prefix.chars().count() > 16
        {
            return Err(Error::config(
                "ORDERS_NUMBER_PREFIX",
                format!("is {prefix:?}: give 16 characters at most, such as \"#\""),
            ));
        }
        if !(1..=1_000_000_000).contains(&self.number_start) {
            return Err(Error::config(
                "ORDERS_NUMBER_START",
                format!(
                    "is {}: give 1 to 1,000,000,000, such as 1001",
                    self.number_start
                ),
            ));
        }
        Ok(())
    }
}

/// How orders are numbered, as `ORDERS_NUMBER_FORMAT` names it.
///
/// ```
/// use laravel_orders::NumberFormat;
///
/// assert_eq!("dated".parse::<NumberFormat>(), Ok(NumberFormat::Dated));
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum NumberFormat {
    /// `#1001`, `#1002`, ..: per organization from `ORDERS_NUMBER_START`, with no gaps.
    #[default]
    Sequential,
    /// `ORD-7KQ2M9XA`: eight random characters, which say nothing about how many orders a shop
    /// takes.
    Random,
    /// `2026-000001`: the year, then per organization from 1 each year, with no gaps.
    Dated,
}

impl FromStr for NumberFormat {
    type Err = String;

    fn from_str(format: &str) -> Result<Self, Self::Err> {
        match format {
            "sequential" => Ok(Self::Sequential),
            "random" => Ok(Self::Random),
            "dated" => Ok(Self::Dated),
            _ => Err(format!(
                "{format:?} isn't a format: give sequential, random or dated"
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_settings_out_of_range() {
        let config = OrdersConfig::default;
        assert!(config().check().is_ok());
        assert_eq!(config().pay_within, 30.minutes());
        assert_eq!(config().number_start, 1001);

        let mut never = config();
        never.pay_within = ExactDuration::default();
        assert!(never.check().is_ok(), "0 never expires");

        let mut long = config();
        long.pay_within = 43_199.minutes().into();
        assert!(long.check().is_ok());
        long.pay_within = 43_200.minutes().into();
        assert_eq!(
            long.check().unwrap_err().to_string(),
            "ORDERS_PAY_WITHIN_MINUTES is 43200: give 0 to 43,199 (under 30 days), such as 30, or 0 to never expire"
        );

        let mut prefix = config();
        prefix.number_prefix = Some("x".repeat(17));
        assert!(prefix.check().is_err());

        let mut start = config();
        start.number_start = 0;
        assert_eq!(
            start.check().unwrap_err().to_string(),
            "ORDERS_NUMBER_START is 0: give 1 to 1,000,000,000, such as 1001"
        );
    }

    #[test]
    fn reads_each_number_format() {
        assert_eq!("sequential".parse(), Ok(NumberFormat::Sequential));
        assert_eq!("random".parse(), Ok(NumberFormat::Random));
        assert_eq!(
            "daily".parse::<NumberFormat>(),
            Err("\"daily\" isn't a format: give sequential, random or dated".to_owned())
        );
    }
}
