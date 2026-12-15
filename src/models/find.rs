use std::fmt::Display;

use laravel::db;

use crate::integrations::organization::current_organization;
use crate::{Error, Order};

impl Order {
    /// The customer's order `id` in the shop, with its lines, for an id from their request:
    /// another customer's, or another shop's, is [`Error::NotFound`], never "forbidden", so ids
    /// can't be probed.
    ///
    /// ```no_run
    /// use laravel_orders::Order;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// let order = Order::find_for(42, 7).await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] when the customer has no order `id` in the shop.
    pub async fn find_for(customer: impl Display, id: i64) -> laravel::Result<Self> {
        find(
            Self::id.eq(id)
                & Self::organization_id.eq(current_organization())
                & Self::customer_id.eq(customer.to_string()),
        )
        .await
    }

    /// The shop's order numbered `number`, such as `#1001`, with its lines, for its staff and
    /// the gateways' webhooks.
    ///
    /// ```no_run
    /// use laravel_orders::Order;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// let order = Order::find_by_number("#1001").await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] when the shop has no order numbered `number`.
    pub async fn find_by_number(number: &str) -> laravel::Result<Self> {
        find(Self::number.eq(number) & Self::organization_id.eq(current_organization())).await
    }
}

/// The order `row` finds, with its lines.
async fn find(row: db::Condition) -> laravel::Result<Order> {
    let mut order = Order::query()
        .filter(row)
        .first()
        .await?
        .ok_or(Error::NotFound)?;
    order.load_lines().await?;
    Ok(order)
}
