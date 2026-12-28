# laravel-orders

Orders for [Laravel Rust](https://github.com/laravel/rust-framework): a cart checked out once
becomes an order with its lines and totals kept as they were, then paid, shipped, cancelled and
refunded through one state machine that's safe on any number of servers, with the stock, codes and
shipping of the shop's other packages.

## At a glance

```toml
laravel-orders = "0.4"   # features: cart, inventory, discount, shipping, organization
```

```rust,no_run
# use laravel::Application;
# use laravel_orders::prelude::*;
# async fn example(user: i64, id: i64, line: i64, price: Money, taken: Money) -> laravel::Result<()> {
# Application::configure().with_providers(|providers| {
providers.add(OrdersServiceProvider::new());                    // src/app.rs; then `laravel migrate`
# });

# #[cfg(feature = "cart")] {
# let mut cart = laravel_cart::Cart::for_user(user).await?;
# use laravel_cart::Checkout;
// From laravel-cart's checkout, in its transaction: the cart's holds, codes and shipping move over
let order = cart.checkout(async |checkout: Checkout| Order::place(checkout).await).await?;
# }
// Or from your own lines
let order = Order::place(NewOrder::new().customer(user).line(NewLine::new("Shirt", price).quantity(2))).await?;
println!("{}: {} to pay", order.number, order.total);          // "#1001", waiting 30 minutes for payment

let mut order = Order::find_for(user, id).await?;               // an id from a request: theirs, else NotFound
order.mark_paid(Payment::new("stripe", "pi_3N4x", taken)).await?;   // what your gateway says it took, once
order.fulfil().line(line, 1).await?;                            // or .all()
order.refund("re_3N4x").line(line, 1).restock().await?;         // or .amount(m), .all()
order.cancel().because("Customer asked").await?;                // releases its stock and codes

for change in order.history().await? {                          // placed, paid, shipped, refunded, cancelled
    println!("{}: {:?}", change.created_at, change.action);
}
// OrderPlaced, OrderPaid, OrderFulfilled, OrderRefunded, OrderCancelled, LatePaymentReceived and
// HoldsLapsed: Laravel events, through an outbox
# Ok(()) }
```

Every type, method, error, setting and table is in the [reference](docs/api.md).

## Contents

- [Install](#install)
- [Place an order](#place-an-order)
- [Order numbers](#order-numbers)
- [Waiting for payment](#waiting-for-payment)
- [Find an order](#find-an-order)
- [Record a payment](#record-a-payment)
- [Ship it](#ship-it)
- [Refund](#refund)
- [Cancel](#cancel)
- [History and events](#history-and-events)
- [When a call is refused](#when-a-call-is-refused)
- [Test your app](#test-your-app)
- [Organizations](#organizations)
- [What the owner decided](#what-the-owner-decided)
- [Limits](#limits)
- [Many servers at once](#many-servers-at-once)
- [Testing the crate](#testing-the-crate)

## Install

```toml
[dependencies]
laravel-orders = "0.4"
# from a cart, with its stock, codes, shipping or shops: features = ["cart", "inventory", "discount", "shipping", "organization"]
laravel-currency = "0.4"               # Money

[dev-dependencies]
laravel-orders = { version = "0.4", features = ["testing"] }   # order.expire_now(), for tests only
```

```rust,no_run
# #[cfg(all(feature = "cart", feature = "inventory", feature = "discount", feature = "shipping", feature = "organization"))]
# mod example {
# use laravel::Application;
# use laravel_orders::prelude::*;
use laravel_cart::CartServiceProvider;
use laravel_discount::DiscountServiceProvider;
use laravel_inventory::InventoryServiceProvider;
use laravel_organization::OrganizationServiceProvider;
use laravel_shipping_calculator::ShippingServiceProvider;
# #[laravel::model::model] #[derive(laravel::auth::Authenticatable)] pub struct User { pub id: i64, pub email: String, #[serde(skip)] pub password: laravel::hash::PasswordHash, #[serde(skip)] pub remember_token: Option<laravel::auth::RememberToken> }
# impl laravel_organization::prelude::HasOrganizations for User {}

# fn example() {
// src/app.rs: each feature's package before the orders', in this order
Application::configure().with_providers(|providers| {
    providers.add(OrganizationServiceProvider::<User>::new());   // organization
    providers.add(InventoryServiceProvider::new());              // inventory
    providers.add(DiscountServiceProvider::new());               // discount
    providers.add(ShippingServiceProvider::new());               // shipping
    providers.add(CartServiceProvider::new());                   // cart
    providers.add(OrdersServiceProvider::new());
});
# }
# }
```

Then `laravel migrate`: the package keeps nine tables, `orders`, `order_lines`, `order_history`,
`order_payments`, `order_refunds`, `order_refund_lines`, `order_numbers`, `orders_outbox` and
`orders_inbox`. It needs Laravel Rust 0.7 with a database (SQLite, PostgreSQL or MySQL); laravel-orders 0.3 is for laravel-rust 0.5, 0.2 for 0.4 and 0.1 for 0.3. Leave out
the providers of the features you don't turn on; each package's README says what else it needs.

## Place an order

```rust,no_run
use laravel_orders::prelude::*;

# async fn example() -> laravel::Result<()> {
let usd = |amount: &str| Money::of(amount, "USD");
let home = Address::new("GB").name("Ada Lovelace").line1("10 Downing St").city("London").postcode("SW1A 2AA");
let order = Order::place(
    NewOrder::new()
        .customer(42)                                   // your user's id; none for a guest
        .email("ada@example.com")
        .line(NewLine::new("Shirt", usd("19.00")?).quantity(2).sku("SHIRT-M").option("size", "M"))
        .line(NewLine::new("Mug", usd("8.50")?).buyable("products", 7).discount(usd("1.00")?))
        .shipping(ShippingMethod::new("Standard", usd("4.00")?).carrier("Royal Mail"))
        .ship_to(home.clone())
        .bill_to(home),
)
.await?;
assert_eq!(order.total, usd("49.50")?);                 // 46.50 of lines, less 1.00, plus 4.00
# Ok(()) }
```

- Each line keeps its title, SKU, options, unit price, quantity, discount, and the buyable's kind
  and id, so an order reads without the catalogue and doesn't change when the catalogue does.
- The order, its lines, its number, a `Placed` history row and `OrderPlaced` are written in one
  transaction: an order is placed whole or not at all.
- An order has 1 to 250 lines, all in one currency; a line has 1 to 1,000,000,000 units, up to 20
  options, and a discount up to its subtotal. Anything else is refused with `Invalid`, and its
  customer message says what's wrong.
- Totals: subtotal is each unit price times its quantity, discount the lines' discounts, total
  the subtotal less the discount, plus shipping. There's no tax yet; see [Limits](#limits).

From a cart, with the `cart` feature: `Order::place(checkout)` inside `cart.checkout(..)`, which
is its transaction, so the cart closes and the order is placed together, once.

```rust,no_run
# #[cfg(feature = "cart")]
# mod example {
use laravel_cart::{Cart, Checkout};
use laravel_orders::prelude::*;

# async fn example() -> laravel::Result<()> {
let mut cart = Cart::for_user(42).await?;
let order = cart.checkout(async |checkout: Checkout| Order::place(checkout).await).await?;
// Or with an email of your own, which wins over the user's
let order = cart
    .checkout(async |checkout: Checkout| Order::place(NewOrder::from(checkout).email("ada@example.com")).await)
    .await?;
# Ok(()) }
# }
```

- Each line keeps the cart line's title, SKU, options, unit price, quantity and buyable, and with
  `discount`, what the codes took off it, so the order comes to the checkout's total.
- The order takes over the cart's stock holds (`inventory`) and reserves its codes (`discount`)
  for as long as it waits for payment plus a minute, or 30 days if it never expires. With
  `shipping`, it confirms the chosen option first: one that's gone or repriced is
  laravel-shipping-calculator's error, and rolls the checkout back with the cart open.
- The order takes its email from the cart's user: the `email` of your `users` table's row with
  the cart's `user_id`, as Laravel's has it. `NewOrder::from(checkout).email(..)` gives another,
  and wins. With your users elsewhere, or an email that isn't an address, the order has none: give
  it with `.email(..)`.
- A cart becomes one order: placing a second from one checkout is refused with `Invalid`. A
  customer's repeated checkout, from a double click or a retry, is refused by laravel-cart, by
  timing: `Closed` when it read the cart before the first committed, and `Order::for_cart(&cart)`
  finds the order to answer with; or `Empty` after, as their cart is then a new, empty one.
- Turn on laravel-orders' feature for each of laravel-cart's: a checkout with a discount or
  shipping that laravel-orders' features leave out is refused with `Config`, which names the
  feature to enable, rather than charging more than the cart said.

## Order numbers

```text
ORDERS_NUMBER_FORMAT=sequential   # #1001, #1002, ..: the default, per shop, with no gaps
ORDERS_NUMBER_PREFIX="#"          # the format's by default
ORDERS_NUMBER_START=1001
ORDERS_NUMBER_FORMAT=random       # ORD-7KQ2M9XA: says nothing about how many orders a shop takes
ORDERS_NUMBER_FORMAT=dated        # 2026-000001: from 1 each year
```

```rust,no_run
# use laravel_orders::prelude::*;
// Or your own, given the shop's next sequential number and the year
OrdersServiceProvider::new().numbers(|n| format!("WEB-{}-{:05}", n.year, n.sequence));
```

The format is the app's, with no setting per shop. With the `organization` feature, the shop is
current in `.numbers(..)`, so a format of your own can differ by shop:

```rust,no_run
# #[cfg(feature = "organization")]
# mod example {
# use laravel_orders::prelude::*;
use laravel_organization::Organization;

# fn example() {
OrdersServiceProvider::new().numbers(|n| match Organization::current() {
    Some(shop) if shop.slug == "beta" => format!("BETA-{}-{:05}", n.year, n.sequence),
    _ => format!("#{}", n.sequence),
});
# }
# }
```

A number is unique in its shop on any number of servers. Sequential and dated numbers have no
gaps: an order that isn't placed gives its number back. A number of your own that another order
has, or that's empty or over 64 characters, is refused with `Config`, and nothing is placed.

## Waiting for payment

```rust,no_run
# use laravel_orders::prelude::*;
# async fn example(order: NewOrder, other: NewOrder) -> laravel::Result<()> {
let order = Order::place(order).pay_within(2.hours()).await?;   // in place of ORDERS_PAY_WITHIN_MINUTES
let invoice = Order::place(other).never_expires().await?;       // paid by bank transfer, whenever
# Ok(()) }
```

An unpaid order expires `ORDERS_PAY_WITHIN_MINUTES` after it's placed: 30 by default, under 30
days, and 0 never. `expires_at` is the database's clock plus the time, so every server agrees.

`orders:expire` runs every minute on its own, and cancels each unpaid order past its
`expires_at`, releasing its stock holds and code reservations; on any number of servers each
order expires once. An order that fails to expire is logged at `error`, with its id and why, the
rest expire, and the run exits non-zero; the next run tries it again. It needs the scheduler's
cron entry:

```text
* * * * * cd /path/to/your-app && ./your-app schedule:run >> /dev/null 2>&1
```

## Find an order

```rust,no_run
# use laravel::auth::{Authenticatable, Authorizable};
# use laravel_orders::prelude::*;
use laravel_orders::OrderPolicy;

# async fn example(user: impl Authenticatable<Id = i64>, id: i64) -> laravel::Result<()> {
let order = Order::find_for(user.auth_id(), id).await?;    // the customer's, else Err(NotFound)
let order = Order::find_by_number("#1001").await?;          // the shop's, for its staff
user.authorize(OrderPolicy::view, &order).await?;           // a 404 unless it's theirs
# Ok(()) }
```

An id from a request reaches only that customer's order in that shop. Another customer's order is
"not found", not "forbidden", so ids can't be probed. `OrderPolicy` says the same for
`authorize`.

A number in a URL needs encoding, `/orders/%231001`, as `#` starts the URL's fragment, and
`/orders/#1001` sends no number. Or give shops that put numbers in links an
`ORDERS_NUMBER_PREFIX` that needs none, such as `ORD-`.

## Record a payment

```rust,no_run
# #[cfg(feature = "organization")]
# mod example {
# use laravel_orders::prelude::*;
use laravel_organization::Organization;

# async fn example(shop: i64, number: &str, intent_id: &str, amount_received: i64) -> laravel::Result<()> {
// In your gateway's webhook, once its signature checks out, with what the gateway's event says.
// A webhook has no shop current: find the order in the shop the payment's metadata names.
let shop = Organization::find_or_fail(shop).await?;
let payment = shop
    .execute(async || {
        let mut order = Order::find_by_number(number).await?;
        let taken = Money::of_minor(amount_received, "USD")?;
        order.mark_paid(Payment::new("stripe", intent_id, taken)).await
    })
    .await?;
if !payment.applied {
    // It came late: refund it through Stripe
}
# Ok(()) }
# }
```

Without the `organization` feature there are no shops: call `Order::find_by_number(number)` as
it is. With it, a lookup outside any shop is refused with `NoShop`, which says to run it in
`shop.execute(..)`, so put the shop's id in the payment's metadata when the payment begins.

- The package records payments; your app takes them, its own way. The amount must be the total:
  `AmountMismatch` otherwise.
- Verify the webhook's signature before you call `mark_paid`, and take the order, the reference
  and the amount from the gateway's verified event, never from the request. The amount is all the
  package checks, so pass what the gateway says it took: `order.total` there would mark the order
  paid for whatever the buyer paid.
- A webhook sent twice records one payment, and returns it: `(gateway, reference)` is unique in
  the shop. The same reference for another order is refused with `Invalid`, "That payment is for
  another order.", on any number of servers.
- Paid, the order stops waiting to expire, sells its stock holds and redeems its codes, in the
  same transaction, and `OrderPaid` goes out.
- The money is taken, so a hold or code that ran out before the payment came doesn't refuse it:
  what's left is sold and redeemed, the `Paid` history row's note names what ran out, and
  `HoldsLapsed` goes out, for you to hold the stock again and ship, or refund.
- A payment that comes late, for an order that's cancelled, expired, past its `expires_at`, or
  paid already by another payment, is recorded whatever its amount, marked not applied, and fires
  `LatePaymentReceived`. Nothing else changes and nothing is refunded: refund it through your
  gateway.

## Ship it

```rust,no_run
# use laravel_orders::prelude::*;
# async fn example(mut order: Order, shirts: i64) -> laravel::Result<()> {
order.fulfil().line(shirts, 1).await?;      // partial
order.fulfil().all().await?;                // fulfilled, with fulfilled_at
# Ok(()) }
```

Only a paid or partly refunded order ships: `NotPaid` otherwise, `Cancelled` once cancelled. A
line can't ship more than was ordered and not refunded, less what's shipped: `Invalid`, "Only 1 of
Shirt can ship.", and nothing in the call ships. `OrderFulfilled` names the lines and quantities
that shipped.

## Refund

```rust,no_run
# use laravel_orders::prelude::*;
# async fn example(mut order: Order, mug: OrderLine) -> laravel::Result<()> {
order.refund("re_3N4x").line(mug.id, 1).restock().because("Arrived broken").await?;
order.refund("re_5K2p").amount(Money::of("5.00", "USD")?).await?;   // goodwill, not tied to lines
order.refund("re_9Q7z").all().await?;                               // all that's left
# Ok(()) }
```

- Record the refund your gateway made, by its reference: the same reference twice records one.
- A refund is never more than what's left of what was paid (`RefundTooLarge`), on any number of
  servers.
- By lines, each unit refunds its share of the line's total, so a line refunded one unit at a time
  adds up to exactly its total.
- Stock goes back only with `.restock()`: without it the goods may not have come back. It puts
  back at most what the order took: an order paid after its stock hold ran out, or that held none,
  puts nothing back, and each line's `restocked_quantity` says what went.
- A refund by `.amount(..)` can't `.restock()`, as no lines come back: it's refused with
  `Invalid`. Refund by `.line(..)` or `.all()` to restock.
- Partly refunded, then refunded, with `refunded_at`; `OrderRefunded` goes out.

## Cancel

```rust,no_run
# use laravel_orders::prelude::*;
# async fn example(mut order: Order) -> laravel::Result<()> {
order.cancel().because("Customer asked").await?;     // unpaid: releases its holds and codes
order.cancel().refund("re_3N4x").await?;             // paid: a full refund, its sold stock put back
# Ok(()) }
```

An order can be cancelled until any of its lines ships; then it's `NotCancellable`, which says to
refund the lines instead. `OrderCancelled` goes out.

## History and events

```rust,no_run
# use laravel_orders::prelude::*;
# async fn example(order: Order) -> laravel::Result<()> {
for change in order.history().await? {
    println!("{}: {:?}, now {:?}", change.created_at, change.action, change.payment_status);
}
# Ok(()) }
```

```rust,no_run
use laravel::event::{Event, listener};
use laravel_orders::{Inbox, OrderPlaced};

#[listener(queued)]
async fn thank(placed: Event<OrderPlaced>) -> laravel::Result<()> {
    Inbox::once("thank-you-email", &placed.id, async || {
        let order = placed.order().await?;     // in its own shop, with its lines
        // Email order.email about order.number...
        Ok(())
    })
    .await?;
    Ok(())
}
```

- Each change writes its history row and its event in the transaction that made it, so a
  rolled-back change records neither.
- Events are `OrderPlaced`, `OrderPaid`, `OrderFulfilled`, `OrderRefunded`, `OrderCancelled`,
  `LatePaymentReceived` and `HoldsLapsed`, each with the order's id, organization and number. They're published
  from the outbox by a one-second tick that `serve` runs on every server.
- `event.order().await` reads the event's order, with its lines, in its own shop, as a listener
  or a queued job has none current. Change it in `shop.execute(..)`.
- Delivery is **at least once**: a listener that mustn't run twice wraps its work in
  `Inbox::once(consumer, event.id, ..)`, as above.

## When a call is refused

```rust,no_run
# use laravel_orders::prelude::*;
# async fn example(order: NewOrder) -> laravel::Result<()> {
match Order::place(order).await {
    Ok(order) => { /* take the payment */ }
    Err(error) if error.is_invalid_argument() => { /* show the customer why */ }
    Err(error) => return Err(error),
}
# Ok(()) }
```

- A refusal is a `laravel::Error` carrying the package's `Error`. The `OrderError` checks are in
  the prelude, `is_order_not_found`, `is_not_paid`, `is_refund_too_large` and the rest, and share
  no name with the sibling packages' checks. `Error::from_laravel(&error)` gives the `Error`, for
  its fields.
- Returned from a handler, a refusal answers 404 (not the customer's), 409 (the order's status
  doesn't allow it) or 422 (a payment, refund or argument), and a JSON request gets the customer's
  message, the code and the fields; the developer's message, which says what to do, is logged at
  `debug`. A 500, a setting to fix, is left to the framework.

```json
{"message": "That's more than can be refunded on this order.", "error": "refund_too_large", "refundable": {"amount": 1900, "currency": "USD"}}
```

The [reference](docs/api.md#errors) has every error, its `error` code, and what to do about it.

## Test your app

```rust,no_run
# use laravel_orders::prelude::*;
# async fn example(order: NewOrder) -> laravel::Result<()> {
let order = Order::place(order).await?;
order
    .assert_total(Money::of("38.00", "USD")?)
    .assert_payment(PaymentStatus::Pending)
    .assert_fulfilment(FulfilmentStatus::Unfulfilled)
    .assert_history(&[OrderAction::Placed])
    .await;
# Ok(()) }
```

The assertions read the order as it is in memory, after the call that changed it, and panic with
what they found: its number, statuses, total and lines.

`app.travel(..)` moves the app's clock, but `expires_at` is the database's, so travelling expires
nothing. With the `testing` feature, in `[dev-dependencies]` only, `order.expire_now()` runs the
order's time to pay out, and the next `orders:expire` expires it:

```rust,no_run
# #[cfg(feature = "testing")]
# mod example {
# use laravel::testing::prelude::*;
# use laravel_orders::prelude::*;
# async fn example(app: &laravel::Application, order: Order) -> laravel::Result<()> {
order.expire_now().await?;
app.command("orders:expire").await.assert_successful();
Order::find_by_number(&order.number).await?.assert_cancelled();
# Ok(()) }
# }
```

## Organizations

With the `organization` feature, each laravel-organization organization, a shop, has orders of
its own, and an order id from another shop reaches nothing. Each shop counts from
`ORDERS_NUMBER_START` on its own counter, so each has its own `#1001`.

```rust,no_run
# #[cfg(feature = "organization")]
# mod example {
# use laravel_orders::prelude::*;
use laravel_organization::{BelongsToTenant, Organization};

# async fn example(shop: Organization, order: NewOrder) -> laravel::Result<()> {
let order = shop.execute(|| Order::place(order)).await?;    // in a job or a command
// The shop's own reads go through laravel-organization's scope
let unpaid = Order::scoped().filter(Order::payment_status.eq(PaymentStatus::Pending)).count().await?;
# Ok(()) }
# }
```

- An order belongs to the organization current when it was placed; outside any it's 0, as without
  the feature, so turning it on needs no migration.
- The package's calls find the current organization's orders alone. laravel-organization refuses
  an app's own read without its scope: read orders with `Order::scoped()`.

## What the owner decided

1. **Payment is recorded, not taken.** `order.mark_paid(Payment::new(..))`, and refunds recorded
   the same way, both idempotent. No gateway, fake gateway, pending refund or retry. A late
   payment is recorded and fires `LatePaymentReceived`; nothing is refunded automatically.
2. **Stock goes back only with `.restock()`.** Cancelling a paid order that hasn't shipped records
   a full refund and restocks its lines, which never left.
3. **Expiry is configurable**: `ORDERS_PAY_WITHIN_MINUTES`, 30 by default, 0 for never; per order
   `.pay_within(2.hours())` or `.never_expires()`. `orders:expire` is safe on any number of
   servers.
4. **The number is configurable**: sequential per shop (the default, `#1001`, with its prefix and
   start, and no gaps), random (`ORD-7KQ2M9XA`), dated (`2026-000001`), or your own with
   `.numbers(|n| ..)`. A number is unique in its shop.
5. **A partly shipped order can't be cancelled**: `NotCancellable`, which says to refund the lines
   instead.

## Limits

- **No tax.** It would be an `Order.tax` beside `shipping`, with a tax per line; the reference says
  [where](docs/api.md#not-in-pass-1).
- **No returns, exchanges, invoices or order editing** in pass 1; the reference says what each
  needs.
- **The package doesn't take money.** It records what your gateway took and refunded.
- **An order is a snapshot**: another server's change shows in it after your next change to it, or
  the next read.

## Many servers at once

- Each change to an order is one transaction whose first statement updates the order's row by its
  id and shop, which locks it, then reads it again: two servers paying or refunding one order take
  turns, and the second sees the first's work, so nothing is paid or refunded twice.
- Sequential and dated numbers come from a counter row per shop (and year), locked until the order
  commits, so they're unique and have no gaps.
- `tests/distributed.rs` runs three servers at once on thirty orders, on SQLite, PostgreSQL and
  MySQL: placing them (`#1001` to `#1030`), paying each twice, cancelling each twice, refunding
  more than was paid, and `orders:expire` on every server while late payments come in. Each
  change is made once.

## Testing the crate

`cargo test --all-features --features laravel/database-sqlite` runs everything on SQLite.
[docs/api.md](docs/api.md#testing-the-crate) says how to run it on PostgreSQL and MySQL, as CI
does.

## License

MIT.
