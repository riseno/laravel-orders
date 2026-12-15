use laravel::db::Transaction;
use laravel_currency::MoneyBlueprint;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    // `organization_id` is 0 without the `organization` feature, so turning the feature on later
    // needs no migration. `number` is unique in its organization, and so is `cart_id`, so a cart
    // becomes one order however many servers check it out. `expires_at` is null once paid, and
    // for an order that never expires; `orders:expire` reads it.
    tx.schema()
        .create("orders", |table| {
            table.id();
            table.big_integer("organization_id").default(0);
            table.string("number").length(64);
            table.big_integer("cart_id").nullable();
            table.string("customer_id").length(64).nullable();
            table.string("email").nullable();
            table.string("currency").length(8);
            table.json("shipping_address").nullable();
            table.json("billing_address").nullable();
            table.json("shipping_method").nullable();
            table.money("subtotal");
            table.money("discount");
            table.money("shipping");
            table.money("total");
            table.money("paid");
            table.money("refunded");
            table.string("payment_status").length(32).default("pending");
            table.string("fulfilment_status").length(32).default("unfulfilled");
            table.timestamp("paid_at").nullable();
            table.timestamp("fulfilled_at").nullable();
            table.timestamp("refunded_at").nullable();
            table.timestamp("cancelled_at").nullable();
            table.timestamp("expired_at").nullable();
            table.timestamp("expires_at").nullable();
            table.string("cancel_reason").nullable();
            table.timestamps();
            table.unique(["organization_id", "number"]);
            table.unique(["organization_id", "cart_id"]);
            table.index(["organization_id", "customer_id"]);
            table.index(["expires_at"]);
        })
        .await?;

    // A snapshot of each line as it was bought. The quantities shipped, refunded and restocked
    // only grow, under the order's row lock.
    tx.schema()
        .create("order_lines", |table| {
            table.id();
            table.foreign_id("order_id").references("orders").cascade_on_delete();
            table.big_integer("organization_id").default(0);
            table.string("buyable_type").length(64).nullable();
            table.string("buyable_id").length(64).nullable();
            table.string("sku").nullable();
            table.string("title");
            table.json("options");
            table.big_integer("quantity");
            table.money("unit_price");
            table.money("discount");
            table.money("total");
            table.big_integer("fulfilled_quantity").default(0);
            table.big_integer("refunded_quantity").default(0);
            table.big_integer("restocked_quantity").default(0);
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("order_history", |table| {
            table.id();
            table.foreign_id("order_id").references("orders").cascade_on_delete();
            table.big_integer("organization_id").default(0);
            table.string("action").length(32);
            table.string("payment_status").length(32);
            table.string("fulfilment_status").length(32);
            table.string("note").nullable();
            table.timestamp("created_at");
        })
        .await?;

    // A gateway's reference is unique in its organization, so a webhook sent twice records one
    // payment. `applied` is false for a late payment, which changed nothing.
    tx.schema()
        .create("order_payments", |table| {
            table.id();
            table.foreign_id("order_id").references("orders").cascade_on_delete();
            table.big_integer("organization_id").default(0);
            table.string("gateway").length(64);
            table.string("reference").length(191);
            table.money("amount");
            table.boolean("applied");
            table.timestamp("created_at");
            table.unique(["organization_id", "gateway", "reference"]);
        })
        .await?;

    // A refund's reference is unique in its order, so one recorded twice is recorded once.
    tx.schema()
        .create("order_refunds", |table| {
            table.id();
            table.foreign_id("order_id").references("orders").cascade_on_delete();
            table.big_integer("organization_id").default(0);
            table.string("reference").length(191);
            table.money("amount");
            table.boolean("restock");
            table.string("reason").nullable();
            table.timestamp("created_at");
            table.unique(["order_id", "reference"]);
        })
        .await?;

    tx.schema()
        .create("order_refund_lines", |table| {
            table.id();
            table.foreign_id("refund_id").references("order_refunds").cascade_on_delete();
            table.big_integer("order_id");
            table.foreign_id("order_line_id").references("order_lines").cascade_on_delete();
            table.big_integer("organization_id").default(0);
            table.big_integer("quantity");
            table.money("amount");
            table.index(["order_id"]);
        })
        .await?;

    // The next sequential or dated number of each organization: `scope` is "" for sequential
    // numbers and the year for dated ones. Placing locks the row until it commits.
    tx.schema()
        .create("order_numbers", |table| {
            table.big_integer("organization_id");
            table.string("scope").length(16);
            table.big_integer("next");
            table.primary(["organization_id", "scope"]);
        })
        .await?;

    // The transactional outbox and consumers' inbox, as laravel-inventory's.
    tx.schema()
        .create("orders_outbox", |table| {
            table.id();
            table.string("event_id").length(26).unique();
            table.string("name").length(64);
            table.long_text("payload");
            table.big_integer("attempts").default(0);
            table.timestamp("locked_until").nullable();
            table.timestamp("published_at").nullable();
            table.text("last_error").nullable();
            table.timestamp("created_at").nullable();
            table.index(["published_at", "id"]);
        })
        .await?;

    tx.schema()
        .create("orders_inbox", |table| {
            table.string("consumer").length(128);
            table.string("event_id").length(26);
            table.timestamp("created_at").nullable();
            table.primary(["consumer", "event_id"]);
        })
        .await
}
