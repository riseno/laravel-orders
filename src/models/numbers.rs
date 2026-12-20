use std::sync::Arc;

use laravel::db::{self, col, values};

use crate::{Error, NumberFormat, OrdersConfig};

/// The counters of sequential and dated numbers: a row per organization and scope, which is `""`
/// for sequential numbers and the year for dated ones, holding the next number.
const COUNTERS: &str = "order_numbers";

/// How many random numbers are tried before one no other order has.
const RANDOM_ATTEMPTS: u32 = 5;

/// What [`OrdersServiceProvider::numbers`](crate::OrdersServiceProvider::numbers) makes an order's
/// number from.
///
/// ```
/// use laravel_orders::Numbering;
///
/// fn number(n: &Numbering) -> String {
///     format!("WEB-{}-{:05}", n.year, n.sequence)
/// }
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Numbering {
    /// The organization's next sequential number, from `ORDERS_NUMBER_START`, with no gaps: an
    /// order that isn't placed gives its number back.
    pub sequence: u64,
    /// The year the order is placed in, in UTC.
    pub year: i32,
}

/// A number format of the app's own.
pub(crate) type NumberFn = Arc<dyn Fn(&Numbering) -> String + Send + Sync>;

/// The provider's number format of the app's own, if it has one, as the container holds it.
pub(crate) struct Numbers(pub(crate) Option<NumberFn>);

impl Numbers {
    /// The provider's numbers, or [`Error::Config`] when it isn't registered.
    pub(crate) async fn resolve() -> laravel::Result<laravel::container::Inject<Self>> {
        laravel::resolve::<Self>().await.map_err(|_| {
            Error::config(
                "OrdersServiceProvider",
                "isn't registered: add providers.add(OrdersServiceProvider::new()) to the application",
            )
            .into()
        })
    }

    /// Gives order `id` its number, in the caller's transaction, and returns it. A sequential or
    /// dated number locks its counter row until the transaction ends, so numbers are unique and
    /// have no gaps on any number of servers; a random one is tried again when another order has
    /// it.
    pub(crate) async fn assign(&self, id: i64, organization_id: i64) -> laravel::Result<String> {
        let config = OrdersConfig::current();
        let year = i32::from(
            laravel::now()
                .with_time_zone(laravel::time::tz::TimeZone::UTC)
                .year(),
        );
        let prefix = |default: &str| {
            config
                .number_prefix
                .clone()
                .unwrap_or_else(|| default.to_owned())
        };
        let random = self.0.is_none() && config.number_format == NumberFormat::Random;
        let mut attempts = 1;
        loop {
            let (number, setting) = match (&self.0, config.number_format) {
                (Some(format), _) => {
                    let sequence = take(organization_id, "", config.number_start).await?;
                    let number = format(&Numbering { sequence, year });
                    if number.is_empty() || number.chars().count() > 64 {
                        return Err(Error::config(
                            "OrdersServiceProvider::numbers",
                            format!("gave {number:?}: give 1 to 64 characters, such as format!(\"#{{}}\", n.sequence)"),
                        )
                        .into());
                    }
                    (number, "OrdersServiceProvider::numbers")
                }
                (None, NumberFormat::Sequential) => {
                    let n = take(organization_id, "", config.number_start).await?;
                    (format!("{}{n}", prefix("#")), "ORDERS_NUMBER_START")
                }
                (None, NumberFormat::Dated) => {
                    let n = take(organization_id, &year.to_string(), 1).await?;
                    (
                        format!("{}{year}-{n:06}", prefix("")),
                        "ORDERS_NUMBER_PREFIX",
                    )
                }
                // A ULID's last eight characters are random, in Crockford's base 32, which has
                // no I, L, O or U to misread. Laravel Rust 0.4 writes a ULID in lowercase; the
                // number stays uppercase, as 0.1 gave it.
                (None, NumberFormat::Random) => {
                    let random = laravel::str::ulid().to_string();
                    (
                        format!("{}{}", prefix("ORD-"), random[18..].to_ascii_uppercase()),
                        "ORDERS_NUMBER_FORMAT",
                    )
                }
            };
            // In a savepoint, as a failed statement aborts PostgreSQL's transaction.
            let written = db::transaction(async |_| {
                db::table("orders")
                    .filter(col("id").eq(id) & col("organization_id").eq(organization_id))
                    .update(values! { number: &number })
                    .await
            })
            .await;
            match written {
                Ok(_) => return Ok(number),
                Err(error)
                    if db::is_unique_violation(&error) && random && attempts < RANDOM_ATTEMPTS =>
                {
                    attempts += 1;
                }
                Err(error) if db::is_unique_violation(&error) => {
                    return Err(Error::config(
                        setting,
                        format!("gave {number:?}, which another order in the shop has: give each order a number of its own, such as one that starts after the shop's highest"),
                    )
                    .into());
                }
                Err(error) => return Err(error),
            }
        }
    }
}

/// Takes `organization_id`'s next number in `scope`, the first being `start`. The counter's row
/// stays locked until the caller's transaction ends, so a second server waits for the first's
/// number to commit or roll back, and takes the next or the same.
async fn take(organization_id: i64, scope: &str, start: u64) -> laravel::Result<u64> {
    let counter = || {
        db::table(COUNTERS)
            .filter(col("organization_id").eq(organization_id) & col("scope").eq(scope))
    };
    if counter().increment("next", 1).await? == 0 {
        db::table(COUNTERS)
            .insert_or_ignore(values! { organization_id: organization_id, scope: scope, next: i64::try_from(start)? })
            .await?;
        counter().increment("next", 1).await?;
    }
    let next: i64 = counter()
        .value("next")
        .await?
        .ok_or_else(|| laravel::Error::msg("an order number's counter is gone"))?;
    Ok(u64::try_from(next - 1)?)
}
