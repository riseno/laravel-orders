//! A test's checks of an order, and, with the `testing` feature, its clock.

mod assertions;

#[cfg(feature = "testing")]
impl crate::Order {
    /// Runs an unpaid order's time to pay out now, so the next `orders:expire` expires it, unless
    /// it's paid or cancelled first; a paid order is left as it is. For tests: `app.travel(..)` moves the app's clock, but `expires_at`
    /// is the database's. It's in the `testing` feature, so turn that on in `[dev-dependencies]`
    /// only, and the app's own code can't call it.
    ///
    /// ```no_run
    /// use laravel::testing::prelude::*;
    /// use laravel_orders::prelude::*;
    ///
    /// # async fn example(app: &laravel::Application, order: Order) -> laravel::Result<()> {
    /// order.expire_now().await?;
    /// app.command("orders:expire").await.assert_successful();
    /// Order::find_by_number(&order.number).await?.assert_cancelled();
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// When the database refuses the update.
    pub async fn expire_now(&self) -> laravel::Result<()> {
        use laravel::db::{self, col, values};

        // A second ago, as MySQL rounds a timestamp to the second, maybe up past now.
        db::table("orders")
            .filter(
                col("id").eq(self.id)
                    & col("organization_id").eq(self.organization_id)
                    & col("payment_status").eq("pending"),
            )
            .update(values! { expires_at: crate::models::clock::later(-1)? })
            .await?;
        Ok(())
    }
}
