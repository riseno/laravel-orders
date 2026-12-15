use std::collections::BTreeMap;

use laravel::db::Json;
use laravel::model::model;
use laravel::time::Timestamp;
use laravel_currency::Money;

use crate::Error;

/// One line of an order: a snapshot of what was bought, its title, SKU, options, unit price,
/// quantity and discount, and the buyable's kind and id, so an order reads without the catalogue
/// and doesn't change when it does. It counts how many of it shipped, were refunded, and went back
/// to stock. Read them from `order.lines`, in the order they were placed.
///
/// ```no_run
/// use laravel_orders::prelude::*;
///
/// # async fn example(order: Order) -> laravel::Result<()> {
/// for line in order.lines.iter() {
///     println!("{} × {} at {}: {}", line.quantity, line.title, line.unit_price, line.total);
/// }
/// # Ok(()) }
/// ```
///
/// With the `organization` feature, laravel-organization refuses a read without its scope: read
/// lines through their order, or with `OrderLine::scoped()`.
#[cfg_attr(
    feature = "organization",
    laravel_organization::belongs_to_organization
)]
#[model(table = "order_lines", hooks)]
#[non_exhaustive]
pub struct OrderLine {
    pub id: i64,
    /// The order it's in.
    pub order_id: i64,
    /// The organization it belongs to, its order's; `0` without the `organization` feature.
    #[default]
    pub organization_id: i64,
    /// Its buyable's kind, such as laravel-cart's `"inventory_variants"`; `None` for a line the
    /// app made without one.
    pub buyable_type: Option<String>,
    /// Its buyable's id among its kind.
    pub buyable_id: Option<String>,
    pub sku: Option<String>,
    /// What the customer saw.
    pub title: String,
    /// The options the customer chose, such as `{"size": "M"}`.
    pub options: Json<BTreeMap<String, String>>,
    /// How many: 1 to 1,000,000,000.
    pub quantity: i64,
    /// What one cost, in the order's currency.
    #[embed]
    pub unit_price: Money,
    /// What came off the line, from a discount code or the app's own.
    #[embed]
    pub discount: Money,
    /// What the customer pays for the line: its [`subtotal`](Self::subtotal) less its discount.
    #[embed]
    pub total: Money,
    /// How many have shipped.
    pub fulfilled_quantity: i64,
    /// How many were refunded.
    pub refunded_quantity: i64,
    /// How many of those refunded went back to stock.
    pub restocked_quantity: i64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl OrderLine {
    /// What the line cost before its discount: its unit price times its quantity, or
    /// [`Error::Money`] when that's too large.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # fn example(line: &OrderLine) -> Result<(), laravel_orders::Error> {
    /// println!("{} less {} is {}", line.subtotal()?, line.discount, line.total);
    /// # Ok(()) }
    /// ```
    pub fn subtotal(&self) -> Result<Money, Error> {
        Ok(self.unit_price.times(self.quantity)?)
    }

    /// How many can still ship: those not refunded, less those shipped. Refunding units that
    /// shipped leaves none, never fewer.
    pub(crate) fn left_to_ship(&self) -> i64 {
        (self.quantity - self.refunded_quantity - self.fulfilled_quantity).max(0)
    }
}
