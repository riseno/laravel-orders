//! The package's commands: `orders:expire` cancels the orders left unpaid past their
//! `expires_at`, safe on every server at once.

use laravel::console::{Console, clap};
use laravel::container::Registrar;
use laravel::db::{self, col, values};

use crate::events::outbox;
use crate::integrations::{
    self,
    organization::{current_organization, in_organization},
};
use crate::models::{ATTEMPTS, clock};
use crate::{Order, OrderAction, OrderCancelled, OrderHistory};

/// How many orders one query reads to expire.
const BATCH: u64 = 500;

/// Cancel the orders left unpaid past their `expires_at`, releasing their stock holds and code
/// reservations.
#[derive(clap::Parser)]
#[command(name = "orders:expire")]
pub(crate) struct Expire;

#[laravel::console::command]
impl Expire {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        let (expired, failed) = expire().await?;
        console.success(format!("Expired {expired} order{}.", plural(expired)));
        if failed > 0 {
            return Err(laravel::Error::msg(format!(
                "{failed} order{} couldn't expire: the log names each and why, and the next run tries again",
                plural(failed)
            )));
        }
        Ok(())
    }
}

fn plural(count: u64) -> &'static str {
    if count == 1 { "" } else { "s" }
}

/// Expires the unpaid orders of every organization past `expires_at` by the database's clock,
/// oldest first, each with a conditional update, so two servers expire it once and an order paid
/// meanwhile is kept: how many expired, and how many failed to. An order that fails, on a
/// sibling's error or a deadlock past the retries, is logged with its id and the error, and the
/// run goes on to the next.
async fn expire() -> laravel::Result<(u64, u64)> {
    let (mut expired, mut failed) = (0, 0);
    let mut after = 0;
    loop {
        // Only the ids, so an order that can't be read fails alone.
        let past = db::table("orders")
            .select(["id", "organization_id"])
            .filter(
                col("id").gt(after)
                    & col("payment_status").eq("pending")
                    & col("cancelled_at").is_null()
                    & col("expires_at").le(clock::now()?),
            )
            .order_by(col("id").asc())
            .limit(BATCH)
            .get::<(i64, i64)>();
        #[cfg(feature = "organization")]
        let past = laravel_organization::without_organization_scope(past).await?;
        #[cfg(not(feature = "organization"))]
        let past = past.await?;
        for &(id, organization_id) in &past {
            // In its organization, so its rows and the siblings' holds and reservations are
            // that organization's. An organization that's gone expires nothing.
            match in_organization(organization_id, || expire_one(id)).await {
                Ok(done) => expired += u64::from(done.unwrap_or(false)),
                Err(error) => {
                    failed += 1;
                    tracing::error!(order = id, %error, "orders:expire couldn't expire the order");
                }
            }
        }
        match past.last() {
            Some(&(last, _)) if past.len() as u64 == BATCH => after = last,
            _ => return Ok((expired, failed)),
        }
    }
}

/// Expires order `id` in one transaction, if it's still unpaid and past `expires_at`: whether it
/// did.
async fn expire_one(id: i64) -> laravel::Result<bool> {
    db::transaction_with_attempts(ATTEMPTS, async move |_| {
        let changed = db::table("orders")
            .filter(
                col("id").eq(id)
                    & col("organization_id").eq(current_organization())
                    & col("payment_status").eq("pending")
                    & col("cancelled_at").is_null()
                    & col("expires_at").le(clock::now()?),
            )
            .update(values! { cancelled_at: clock::now()?, expired_at: clock::now()?, updated_at: laravel::now() })
            .await?;
        if changed == 0 {
            return Ok(false);
        }
        let order =
            Order::read(Order::id.eq(id) & Order::organization_id.eq(current_organization()))
                .await?;
        OrderHistory::record(&order, OrderAction::Expired, None).await?;
        integrations::released(&order).await?;
        outbox::record(&OrderCancelled {
            id: outbox::id(),
            order_id: order.id,
            organization_id: order.organization_id,
            number: order.number,
            expired: true,
            reason: None,
        })
        .await?;
        Ok(true)
    })
    .await
}

/// Registers the command and schedules it every minute.
pub(crate) fn register(app: &mut Registrar) {
    app.commands().add::<Expire>();
    app.schedule().command("orders:expire").every_minute();
}
