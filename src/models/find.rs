use std::fmt::Display;

use crate::Order;
use crate::integrations::organization::current_organization;

impl Order {
    /// The customer's order `id` in the shop, with its lines, for an id from their request:
    /// another customer's, or another shop's, is [`Error::NotFound`](crate::Error::NotFound),
    /// never "forbidden", so ids can't be probed. With the `organization` feature, the shop is
    /// the current one, which laravel-organization's `IdentifyOrganization` middleware sets.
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
    /// [`Error::NotFound`](crate::Error::NotFound) when the customer has no order `id` in the shop,
    /// or [`Error::NoShop`](crate::Error::NoShop) when no shop is current, so only orders placed
    /// outside a shop were looked in.
    pub async fn find_for(customer: impl Display, id: i64) -> laravel::Result<Self> {
        Self::read(
            Self::id.eq(id)
                & Self::organization_id.eq(current_organization())
                & Self::customer_id.eq(customer.to_string()),
        )
        .await
    }

    /// The shop's order numbered `number`, such as `#1001`, with its lines, for its staff and
    /// the gateways' webhooks. A webhook has no shop current: with the `organization` feature,
    /// find it in the shop the gateway's metadata names.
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
    /// [`Error::NotFound`](crate::Error::NotFound) when the shop has no order numbered `number`,
    /// or [`Error::NoShop`](crate::Error::NoShop) when no shop is current, so only orders placed
    /// outside a shop were looked in.
    pub async fn find_by_number(number: &str) -> laravel::Result<Self> {
        Self::read(Self::number.eq(number) & Self::organization_id.eq(current_organization())).await
    }

    /// The shop's order placed from `cart`'s checkout, with its lines, or `None` while the cart
    /// is open. A customer's repeated checkout, from a double click or a retry, is refused by
    /// laravel-cart, by timing: `Closed` when it read the cart before the first checked it out,
    /// so this finds the order to answer with, or `Empty` when it read it after, as the
    /// customer's cart is then a new, empty one.
    ///
    /// ```no_run
    /// use laravel_cart::{Cart, CartError, Checkout};
    /// use laravel_orders::Order;
    ///
    /// # async fn example(mut cart: Cart) -> laravel::Result<Order> {
    /// match cart.checkout(async |checkout: Checkout| Order::place(checkout).await).await {
    ///     Err(error) if error.is_closed() => match Order::for_cart(&cart).await? {
    ///         Some(order) => Ok(order),
    ///         None => Err(error),
    ///     },
    ///     placed => placed,
    /// }
    /// # }
    /// ```
    #[cfg(feature = "cart")]
    pub async fn for_cart(cart: &laravel_cart::Cart) -> laravel::Result<Option<Self>> {
        let row = Self::cart_id.eq(cart.id) & Self::organization_id.eq(current_organization());
        let Some(mut order) = Self::query().filter(row).first().await? else {
            return Ok(None);
        };
        order.load_lines().await?;
        Ok(Some(order))
    }
}
