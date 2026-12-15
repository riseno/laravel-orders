//! The package's commands: `orders:expire` cancels the orders left unpaid past their
//! `expires_at`, safe on every server at once.

use laravel::console::{Console, clap};
use laravel::container::Registrar;
use laravel::db::{self, col, values};

use crate::events::outbox;
use crate::integrations::{self, organization::current_organization};
use crate::models::{ATTEMPTS, clock};
use crate::{Error, Order, OrderAction, OrderCancelled, OrderHistory, PaymentStatus};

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
        let expired = expire().await?;
        console.success(format!(
            "Expired {expired} order{}.",
            if expired == 1 { "" } else { "s" }
        ));
        Ok(())
    }
}

/// Expires the unpaid orders of every organization past `expires_at` by the database's clock,
/// oldest first, each with a conditional update, so two servers expire it once and an order paid
/// meanwhile is kept.
async fn expire() -> laravel::Result<u64> {
    let mut expired = 0;
    let mut after = 0;
    loop {
        let past = Order::query()
            .filter(
                Order::id.gt(after)
                    & Order::payment_status.eq(PaymentStatus::Pending)
                    & Order::cancelled_at.is_null()
                    & col("expires_at").le(clock::now()?),
            )
            .order_by(Order::id.asc())
            .limit(BATCH)
            .get();
        #[cfg(feature = "organization")]
        let past = laravel_organization::without_organization_scope(past).await?;
        #[cfg(not(feature = "organization"))]
        let past = past.await?;
        for order in &past {
            expired += u64::from(expire_in_its_organization(order).await?);
        }
        match past.last() {
            Some(last) if past.len() as u64 == BATCH => after = last.id,
            _ => return Ok(expired),
        }
    }
}

/// Expires `order` with its organization current, so its rows and the siblings' holds and
/// reservations are that organization's. An organization that's gone expires nothing.
#[cfg(feature = "organization")]
async fn expire_in_its_organization(order: &Order) -> laravel::Result<bool> {
    use laravel_organization::{Organization, central};

    if order.organization_id == 0 {
        return expire_one(order.id).await;
    }
    let id = order.organization_id;
    match central(|| Organization::find(id)).await? {
        Some(organization) => organization.execute(|| expire_one(order.id)).await,
        None => Ok(false),
    }
}

#[cfg(not(feature = "organization"))]
async fn expire_in_its_organization(order: &Order) -> laravel::Result<bool> {
    expire_one(order.id).await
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
        let mut order = Order::query()
            .filter(Order::id.eq(id) & Order::organization_id.eq(current_organization()))
            .first()
            .await?
            .ok_or(Error::NotFound)?;
        order.load_lines().await?;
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
