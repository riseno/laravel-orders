//! Who may see and change an order: `OrderPolicy` lets a customer reach their own orders only.

use std::fmt::Display;

use laravel::auth::{Access, Authenticatable};

use crate::Order;

/// Who may do what with an order, for laravel's `authorize`: a customer, their own orders, and
/// anyone else a 404, so ids can't be probed. It needs no registering.
///
/// ```no_run
/// use laravel::auth::{Authenticatable, Authorizable};
/// use laravel_orders::{Order, OrderPolicy};
///
/// # async fn example(user: impl Authenticatable<Id = i64>) -> laravel::Result<()> {
/// let order = Order::find_by_number("#1001").await?;
/// user.authorize(OrderPolicy::view, &order).await?;   // a 404 unless it's theirs
/// # Ok(()) }
/// ```
#[derive(Clone, Copy, Debug)]
pub struct OrderPolicy;

impl OrderPolicy {
    /// Whether `user` may see `order`: when it's theirs, as its `customer_id` is their
    /// `auth_id`; otherwise not found.
    ///
    /// ```no_run
    /// use laravel::auth::{Authenticatable, Authorizable};
    /// use laravel_orders::{Order, OrderPolicy};
    ///
    /// # async fn example(user: impl Authenticatable<Id = i64>, order: Order) -> laravel::Result<()> {
    /// if user.can(OrderPolicy::view, &order).await? {
    ///     println!("{} is theirs", order.number);
    /// }
    /// # Ok(()) }
    /// ```
    pub fn view<U: Authenticatable>(user: &U, order: &Order) -> Access
    where
        U::Id: Display,
    {
        if order.customer_id == Some(user.auth_id().to_string()) {
            Access::allow()
        } else {
            Access::deny_as_not_found()
        }
    }
}
