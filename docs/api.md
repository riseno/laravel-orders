# laravel-orders reference

The [README](../README.md) is the guide; this is the lookup. Every item here has a doc comment with
an example: `cargo doc --open --all-features --features laravel/database-sqlite`.

- [The prelude](#the-prelude)
- [Setup](#setup)
- [Settings](#settings)
- [Placing](#placing)
- [Orders](#orders)
- [Lines](#lines)
- [Numbers](#numbers)
- [Finding](#finding)
- [Payments](#payments)
- [Fulfilment](#fulfilment)
- [Refunds](#refunds)
- [Cancelling and expiry](#cancelling-and-expiry)
- [Events](#events)
- [Organizations](#organizations) (`organization`)
- [Testing your app](#testing-your-app)
- [Errors](#errors)
- [Tables](#tables)
- [Not in pass 1](#not-in-pass-1)
- [Limits](#limits)
- [Testing the crate](#testing-the-crate)

## The prelude

`use laravel_orders::prelude::*;` brings `Order`, `OrderLine`, `NewOrder`, `NewLine`, `Address`,
`ShippingMethod`, `PaymentStatus`, `FulfilmentStatus`, `OrderAction`, `OrderHistory`, `Payment`,
`OrderPayment`, `OrderRefund`, `OrderRefundLine`, `OrdersServiceProvider`, `OrdersConfig`,
`NumberFormat`, `Error`, the `OrderError` checks, Laravel's `ToSpan` (`2.hours()`), and
laravel-currency's `Currency` and `Money`. The events, `Outbox`, `Inbox`, `Numbering` and
`PendingPlace` are at the crate's root.

## Setup

```rust,ignore
OrdersServiceProvider::new()                     // migrations, the error rendering, the outbox tick, the boot check
    .numbers(|n: &Numbering| -> String)          // a number format of your own
```

- With a feature, register its package's provider before the orders', in this order:
  laravel-organization's, laravel-inventory's, laravel-discount's, laravel-shipping-calculator's,
  laravel-cart's, then the orders'.
- The `testing` feature, in `[dev-dependencies]` only, adds `order.expire_now()`.
- Each sibling an app names is a direct dependency, at the orders' version, so there's one of each:

  | Crate | Line | For |
  | --- | --- | --- |
  | laravel-currency 0.2.0 | `laravel-currency = "0.2"` | `Money` |
  | laravel-cart 0.2.0 | `laravel-cart = "0.2"` | `cart` |
  | laravel-inventory 0.2.0 | `laravel-inventory = "0.2"` | `inventory` |
  | laravel-discount 0.2.0 | `laravel-discount = "0.2"` | `discount` |
  | laravel-shipping-calculator 0.2.0 | `laravel-shipping-calculator = "0.2"` | `shipping` |
  | laravel-organization 0.3.0 | `laravel-organization = "0.3"` | `organization` |
- A call without the provider is refused with `Config`: "OrdersServiceProvider isn't registered:
  add providers.add(OrdersServiceProvider::new()) to the application".
- The outbox tick, `orders:outbox`, runs every second in `serve` on every server.
- `orders:expire` is scheduled every minute, so the app needs the scheduler's cron entry.

## Settings

| Variable | Default | What it sets | Out of range |
| --- | --- | --- | --- |
| `ORDERS_PAY_WITHIN_MINUTES` | `30` | How long an order waits for payment before it expires: 0 to 43,199 (under 30 days), and 0 never expires | Boot fails: "ORDERS_PAY_WITHIN_MINUTES is 43200: give 0 to 43,199 (under 30 days), such as 30, or 0 to never expire" |
| `ORDERS_NUMBER_FORMAT` | `sequential` | `sequential` (`#1001`), `random` (`ORD-7KQ2M9XA`) or `dated` (`2026-000001`) | Boot fails: "\"daily\" isn't a format: give sequential, random or dated" |
| `ORDERS_NUMBER_PREFIX` | the format's | What goes before the number, up to 16 characters: `#` for sequential, `ORD-` for random, none for dated | Boot fails: "ORDERS_NUMBER_PREFIX is \"Order number: \": give 16 characters at most, such as \"#\"" |
| `ORDERS_NUMBER_START` | `1001` | A shop's first sequential number: 1 to 1,000,000,000 | Boot fails: "ORDERS_NUMBER_START is 0: give 1 to 1,000,000,000, such as 1001" |

```rust,ignore
Application::configure().with_config(|config, _env| {     // src/app.rs, over the variables
    let orders = config.section_mut::<OrdersConfig>();
    orders.pay_within = 2.hours().into();                  // ExactDuration
    orders.number_format = NumberFormat::Dated;            // Sequential, Random, Dated
    orders.number_prefix = Some("WEB-".into());            // None: the format's
    orders.number_start = 1;
})
```

## Placing

```rust,ignore
Order::place(impl Into<NewOrder>) -> PendingPlace   // awaited: laravel::Result<Order>
    .pay_within(impl Into<ExactDuration>)           // in place of ORDERS_PAY_WITHIN_MINUTES; zero never expires
    .never_expires()

NewOrder::new()
    .customer(id: impl Display)                  // your user's id; none for a guest
    .email(email)                                // from a checkout, wins over the user's
    .line(NewLine)                               // 1 to 250, all in one currency
    .shipping(ShippingMethod)                    // its price is the order's shipping
    .ship_to(Address)  .bill_to(Address)
impl From<Checkout> for NewOrder                 // `cart`

NewLine::new(title, unit_price: Money)
    .quantity(n)                                 // 1 by default
    .sku(sku)  .buyable(kind, id: impl Display)  // what it was in the catalogue
    .option(name, value)
    .discount(Money)                             // what came off this line, up to its subtotal

ShippingMethod::new(service, price: Money) .carrier(carrier)
Address::new(country) .name(..) .company(..) .line1(..) .line2(..) .city(..) .region(..) .postcode(..) .phone(..) .email(..)
```

- **Totals**: subtotal is each unit price times its quantity, discount the lines' discounts, and
  total the subtotal less the discount, plus shipping. A line's total is its subtotal less its
  discount. Every discount is on a line, so a refund by lines refunds what the customer paid for
  them.
- **One transaction**, tried again on a deadlock: the order, its lines, `expires_at`, its number,
  a `Placed` history row and `OrderPlaced` in the outbox. A refusal writes none of them.
- **Expiry**: `expires_at` is the database's clock plus the time, so every server agrees. `None`
  when the order never expires.
- **From a checkout**: `Order::place(checkout)` inside `cart.checkout(..)`, which is its
  transaction, so the closed cart and the order commit together, and an error after placing rolls
  both back with the cart open. The lines are the cart's, each with the discount laravel-discount's
  `pricing.lines` gives it (the largest remainder, the earlier line on a tie), so the order comes
  to the checkout's total. `cart_id` is kept, and `(organization_id, cart_id)` is unique, so a
  cart becomes one order on any number of servers; a second from one checkout is `Invalid`.
- **Its email** is the `email` of the `users` row with the cart's `user_id`, as Laravel's table
  has it; `.email(..)` wins. With the users elsewhere, or an email that isn't an address, the
  order has none.
- **A repeated checkout**, from a double click or a retry, is refused by laravel-cart, by timing:
  `Closed` when it read the cart before the first committed, so `Order::for_cart(&cart)` finds the
  order to answer with, or `Empty` after, as the customer's cart is then a new, empty one.
- In the same transaction the order confirms its option first (`shipping`,
  `Shipping::confirm(&shipment, &option)`, kept as the `ShippingMethod`; one that's repriced or
  gone is laravel-shipping-calculator's error), then takes the cart's holds (`inventory`,
  `checkout.cart.transfer_holds_to(&order)`) and reserves its codes (`discount`,
  `order.reserve_discounts(&pricing)`), for the time it waits for payment plus a minute, or 30
  days if it never expires. A sibling whose provider isn't registered is skipped.
- A checkout with a discount or shipping that laravel-orders' features leave out, as when
  laravel-cart's `discount` is on and laravel-orders' isn't, is `Config`, naming the feature to
  enable.

## Orders

`Order` is a model, `#[non_exhaustive]`, on `orders`:

| Field | Type | |
| --- | --- | --- |
| `id` | `i64` | |
| `organization_id` | `i64` | 0 without `organization` |
| `number` | `String` | such as `#1001`; unique in its shop |
| `cart_id` | `Option<i64>` | the cart it came from |
| `customer_id`, `email` | `Option<String>` | none for a guest |
| `currency` | `Currency` | its lines' |
| `shipping_address`, `billing_address` | `Option<Json<Address>>` | |
| `shipping_method` | `Option<Json<ShippingMethod>>` | |
| `subtotal`, `discount`, `shipping`, `total` | `Money` | as placed; they don't change |
| `paid`, `refunded` | `Money` | what the payments and refunds came to |
| `payment_status` | `PaymentStatus` | `Pending`, `Paid`, `PartlyRefunded`, `Refunded` |
| `fulfilment_status` | `FulfilmentStatus` | `Unfulfilled`, `Partial`, `Fulfilled` |
| `paid_at`, `fulfilled_at`, `refunded_at`, `cancelled_at`, `expired_at` | `Option<Timestamp>` | when it got there |
| `expires_at` | `Option<Timestamp>` | none once paid, or when it never expires |
| `cancel_reason` | `Option<String>` | |
| `created_at`, `updated_at` | `Timestamp` | |
| `lines` | `HasMany<OrderLine>` | loaded by every call here, in order |

```rust,ignore
order.line(id) -> Option<&OrderLine>             // these read the order in memory
order.refundable() -> Result<Money, Error>       // paid less refunded
order.is_cancelled() -> bool                     // cancelled, or expired
order.is_expired() -> bool
order.history().await -> Vec<OrderHistory>       // oldest first
order.payments().await -> Vec<OrderPayment>      // oldest first, late ones too
order.refunds().await -> Vec<OrderRefund>        // oldest first
```

`OrderHistory`, on `order_history`: `id`, `order_id`, `organization_id`, `action: OrderAction`
(`Placed`, `Paid`, `LatePayment`, `Fulfilled`, `Cancelled`, `Expired`, `Refunded`),
`payment_status` and `fulfilment_status` after it, `note: Option<String>`, `created_at`.

Cancelled isn't a status but a time, as in Shopify: a cancelled order keeps its payment status,
pending if it was never paid and refunded if it was.

**One state machine, under a row lock.** Every change, steps 3 and 4, is one transaction whose
first statement updates the order's row by its id and organization, which locks it on PostgreSQL
and MySQL and takes SQLite's write lock, then reads it again and checks the change is allowed. Two
servers paying or refunding one order take turns, and the second sees the first's work.

## Lines

`OrderLine` is a model, `#[non_exhaustive]`, on `order_lines`, a snapshot of the line as it was
bought:

| Field | Type | |
| --- | --- | --- |
| `id`, `order_id`, `organization_id` | `i64` | |
| `buyable_type`, `buyable_id` | `Option<String>` | the catalogue's kind and id, such as laravel-cart's `inventory_variants` |
| `sku` | `Option<String>` | |
| `title` | `String` | |
| `options` | `Json<BTreeMap<String, String>>` | |
| `quantity` | `i64` | |
| `unit_price`, `discount`, `total` | `Money` | `total` is the unit price times the quantity, less the discount |
| `fulfilled_quantity`, `refunded_quantity`, `restocked_quantity` | `i64` | they only grow |
| `created_at`, `updated_at` | `Timestamp` | |

`line.subtotal() -> Result<Money, Error>` is the unit price times the quantity.

## Numbers

| Format | Looks like | How |
| --- | --- | --- |
| `sequential` | `#1001` | a counter row per shop, from `ORDERS_NUMBER_START` |
| `dated` | `2026-000001` | a counter row per shop and year, from 1, six digits at least |
| `random` | `ORD-7KQ2M9XA` | eight of `0-9` and `A-Z` without `I`, `L`, `O` and `U`, tried again on a collision |
| `.numbers(\|n\| ..)` | your own | given `Numbering { sequence, year }`: the shop's next sequential number and the year, in UTC |

- The number is taken last in placing's transaction, so the counter row is locked for as little
  as can be. Sequential and dated numbers have no gaps: an order that isn't placed gives its
  number back.
- A number of your own must be 1 to 64 characters and no other order's in the shop: placing is
  `Config` otherwise, and places nothing.
- The format is the app's, with no setting per shop. With `organization`, the shop is current in
  `.numbers(..)`, so `Organization::current()` lets a format of your own differ by shop.
- A `#` in a URL starts its fragment: encode the number, `/orders/%231001`, or give shops that
  link numbers an `ORDERS_NUMBER_PREFIX` that needs none, such as `ORD-`.

## Finding

```rust,ignore
Order::find_for(customer: impl Display, id: i64) -> Order   // the customer's in this shop, else Err(NotFound)
Order::find_by_number(number: &str) -> Order                // the shop's, for its staff and webhooks, else Err(NotFound)
Order::for_cart(&cart) -> Option<Order>                     // `cart`: the shop's order from the cart's checkout
OrderPolicy                                                 // view: the customer's own; else not found
```

Every query of the package's compares `organization_id`, and the customer's finder and policy
compare `customer_id`, so an id from a request reaches only that customer's order in that shop.
Another customer's order is "not found", not "forbidden", so ids can't be probed.

With `organization`, a lookup that finds nothing with no shop current is `NoShop`, which says to
run it in `shop.execute(..)`: a webhook or a job has no shop of its own, so take it from the
gateway's metadata or the job's.

## Payments

```rust,ignore
Payment::new(gateway, reference, amount: Money) -> Payment  // what your gateway took
order.mark_paid(Payment).await -> OrderPayment
```

`OrderPayment`, on `order_payments`: `id`, `order_id`, `organization_id`, `gateway`,
`reference`, `amount: Money`, `applied: bool` (false for a late payment), `created_at`.

- **Record only** (the owner's decision 1): the app takes the money its own way and tells the
  order. The amount must be the total: `AmountMismatch { expected, given }` otherwise. Verify the
  webhook's signature first, and take the order, the reference and the amount from the gateway's
  verified event: the amount is all the package checks, so pass what the gateway took, never
  `order.total`.
- **Once**: `(organization_id, gateway, reference)` is unique, so a webhook sent twice returns the
  payment it recorded and changes nothing, on any number of servers at once. The reference of
  another order's payment is `Invalid`, "That payment is for another order.", and the developer's
  message names that order when it's been read.
- **Paid**: `Paid`, `paid_at` set, `expires_at` cleared, and in the same transaction the holds
  sold (`inventory`) and the codes redeemed (`discount`, `commit_discounts()`). `OrderPaid` goes
  out.
- **After a hold ran out**: the money is taken, so the payment is recorded all the same, as for
  an order that never expires after the siblings' 30 days. What's left is sold and redeemed, the
  `Paid` history row's note names what ran out ("Paid after its hold ran out: 2 of variant 7,
  code SUMMER10"), and `HoldsLapsed` goes out. laravel-discount redeems an order's codes all or
  none, so one code that ran out leaves them all unredeemed, and named. Any other refusal of a
  sibling's passes through and records nothing.
- **Late**: a payment for an order that's cancelled, expired, past its `expires_at` before
  `orders:expire` runs, or paid by another payment, is recorded with `applied: false`, a
  `LatePayment` history row and `LatePaymentReceived`, whatever its amount; nothing else changes,
  and nothing is refunded. It's `Ok`, so a webhook answers 200; refund it through your gateway.
  Servers paying one order at once with different payments apply one; the rest are late.
- An amount below zero, a gateway that isn't 1 to 64 characters, or a reference that isn't 1 to
  191, is `Invalid`.

## Fulfilment

```rust,ignore
order.fulfil() -> PendingFulfilment
    .line(line: i64, quantity: i64)              // more of a line shipped; repeatable
    .all()                                       // everything not yet shipped or refunded
// awaited: laravel::Result<Order>
```

Only a paid or partly refunded order ships: `NotPaid` otherwise, `Cancelled` once cancelled. A
line can't ship more than was ordered and not refunded, less what's shipped: `Invalid`, "Only 2 of
Shirt can ship." or "No more of Shirt can ship.", and nothing in the call ships. A line of
another order is `LineNotFound`. `Invalid` too for neither `.line(..)` nor `.all()`, or both, a
quantity under 1, and `.all()` with nothing left. A line given twice ships both quantities.
`Partial`, then `Fulfilled` with `fulfilled_at`; `OrderFulfilled` names the lines and quantities
that shipped this time. Servers shipping the last unit at once ship it once.

## Refunds

```text
order.refund(reference) -> PendingRefund
    .line(line: i64, quantity: i64)              // what those units cost; repeatable
    .amount(Money)                               // or an amount, not tied to lines
    .all()                                       // or all that's left
    .restock()                                   // put the lines' stock back (`inventory`)
    .because(reason)
// awaited: laravel::Result<OrderRefund>
```

`OrderRefund`, on `order_refunds`: `id`, `order_id`, `organization_id`, `reference`,
`amount: Money`, `restock: bool`, `reason: Option<String>`, `created_at`. `OrderRefundLine`, on
`order_refund_lines`: `id`, `refund_id`, `order_id`, `order_line_id`, `organization_id`,
`quantity`, `amount: Money`.

- Only what was paid: `RefundTooLarge { refundable }` above `paid` less `refunded`, so the
  refunds never add up to more than the payments, on any number of servers. An unpaid order is
  `NotPaid`.
- **By lines**: each unit refunds its share of the line's total, the remainder on the last unit,
  so a line refunded a unit at a time adds up to exactly its total.
- **Once**: `(order_id, reference)` is unique; the same reference again returns the refund.
- **Restock** (the owner's decision 2): only with `.restock()`, through laravel-inventory, keyed
  by the refund line so it happens once, and never more than the order's sold holds took: an order
  paid after its hold ran out, or that held none, puts nothing back. Without it nothing goes back:
  the goods may not have come back. A refund by `.amount(..)` has no lines to put back, so
  `.restock()` with it is `Invalid`.
- `PartlyRefunded`, then `Refunded` with `refunded_at`. `OrderRefunded { refund_id, amount,
  restocked }` goes out.

## Cancelling and expiry

```text
order.cancel() -> PendingCancel
    .because(reason)
    .refund(reference)                           // a paid order's: its refund, recorded in full
// awaited: laravel::Result<Order>
// orders:expire, every minute
```

- **Until a line ships** (the owner's decision 5): once any line has shipped, `NotCancellable`,
  which says to refund the lines instead.
- **Unpaid**: the holds and code reservations are released. **Paid**: `.refund(reference)` is
  needed (`Invalid` names it); it records a full refund and puts back the stock its holds
  took, which never left (the owner's decision 2).
- **Expiry** (the owner's decision 3): `orders:expire` cancels each unpaid order past
  `expires_at` with a conditional update, so on any number of servers each expires once. It sets
  `expired_at` and `cancelled_at`, releases the holds and codes, writes an `Expired` history row,
  and sends `OrderCancelled { expired: true }`. An order that fails to expire, on a sibling's
  error or a deadlock past the tries, is logged at `error` with its id and the error, and the rest
  expire; the command then exits non-zero, and the next run tries it again.

## Events

Each is a Laravel event, written to the outbox in the transaction that made the change, then
dispatched by the `orders:outbox` tick every second on every server. Delivery is at least once:
deduplicate on `id` with `Inbox::once`. Each has `id` (a ULID, the same on every delivery),
`order_id`, `organization_id` and `number`.

| Event | Its own fields | From |
| --- | --- | --- |
| `OrderPlaced` | `total` | `place` |
| `OrderPaid` | `gateway`, `reference`, `amount` | `mark_paid` |
| `LatePaymentReceived` | `gateway`, `reference`, `amount` | `mark_paid` on a cancelled, expired or paid order, or one past `expires_at` |
| `OrderFulfilled` | `lines: Vec<(i64, i64)>` (line, quantity), `fulfilled` | `fulfil` |
| `OrderRefunded` | `refund_id`, `amount`, `restocked` | `refund`, `cancel` |
| `OrderCancelled` | `expired`, `reason` | `cancel`, `orders:expire` |
| `HoldsLapsed` | `variants: Vec<(i64, i64)>` (variant, quantity), `codes: Vec<String>` | `mark_paid` after a hold or code reservation ran out |

```rust,ignore
event.order().await -> Order                     // the event's order, with its lines, in its own shop
Outbox::publish().await -> u64                   // the tick's work: publish what's waiting
Outbox::pending().await -> u64                   // how many are waiting
Inbox::once(consumer, event_id, async || ..).await -> bool   // run it once per consumer; whether it ran
```

- The publisher claims each row with a conditional update for a lease, so each server publishes
  different rows. A listener's failure is kept on the row, in `last_error`, and published again
  after the lease.
- `Inbox::once`'s mark and the work's database writes commit together. Work outside the database,
  such as an email, can still repeat after a crash between it and the commit.

## Organizations

With `organization`, `Order`, `OrderLine`, `OrderHistory`, `OrderPayment`, `OrderRefund` and
`OrderRefundLine` are laravel-organization's `#[belongs_to_organization]` models.

- Each row belongs to the organization current when it was written, 0 outside any, as without the
  feature, so turning it on needs no migration.
- The package's calls find the current organization's orders alone; an order id of another shop
  reaches nothing. Each shop counts from `ORDERS_NUMBER_START` on its own counter.
- An app's own read goes through the scope: `Order::scoped()`, with
  `laravel_organization::BelongsToTenant` in scope.
- A job, command or webhook names its shop: `shop.execute(|| Order::place(order))`, or
  `Organization::find_or_fail(id).await?.execute(async || ..)` with the id from the gateway's
  metadata. A lookup outside any shop is `NoShop`. An event's `order()` reads it in its own shop.

## Testing your app

| Call | |
| --- | --- |
| `order.assert_payment(PaymentStatus)` | the payment status |
| `order.assert_fulfilment(FulfilmentStatus)` | the fulfilment status |
| `order.assert_cancelled()` | cancelled, or expired |
| `order.assert_total(Money)` | the total |
| `order.assert_history(&[OrderAction]).await` | the actions so far, oldest first |
| `order.expire_now().await` | `testing`: its time to pay runs out now, so the next `orders:expire` expires it |

The assertions chain and read the order in memory, but `assert_history`, which reads the table.
One that fails says what the order has: its number, statuses, total and lines.

`app.travel(..)` moves the app's clock, but `expires_at` is the database's, so travelling expires
nothing: use `order.expire_now()`, with the `testing` feature in `[dev-dependencies]` only.

## Errors

`laravel_orders::Error`, inside the `laravel::Error` the calls return. `Display` is for the
developer and says what to do; `message()` is for the customer; `code()` is the JSON `error`.
`Error::from_laravel(&error)` gets it back, for its fields.

| Error | Check | `error` | Status | Customer message | What to do |
| --- | --- | --- | --- | --- | --- |
| `NotFound` | `is_order_not_found` | `order_not_found` | 404 | We can't find that order. | Find a customer's order with `Order::find_for(customer, id)` |
| `NoShop` | `is_order_not_found` | `order_not_found` | 404 | We can't find that order. | Run the lookup in `shop.execute(..)`, with the shop from the gateway's metadata |
| `LineNotFound { line }` | `is_order_line_not_found` | `order_line_not_found` | 404 | That item isn't in this order. | Read the line ids from `order.lines` |
| `Cancelled` | `is_cancelled` | `cancelled` | 409 | This order has been cancelled. | Place a new order, or check `order.is_cancelled()` first |
| `NotPaid` | `is_not_paid` | `not_paid` | 409 | This order hasn't been paid for yet. | Record its payment with `order.mark_paid(..)` first |
| `NotCancellable` | `is_not_cancellable` | `not_cancellable` | 409 | This order has already started shipping, so it can't be cancelled. | Refund the lines with `order.refund(reference).line(line, n)` |
| `AmountMismatch { expected, given }` | `is_amount_mismatch` | `amount_mismatch` | 422 | The payment doesn't match the order's total. | Refund it through your gateway; pass what the gateway took, never `order.total` |
| `RefundTooLarge { refundable }` | `is_refund_too_large` | `refund_too_large` | 422 | That's more than can be refunded on this order. | Refund `order.refundable()` at most |
| `Invalid { reason, message }` | `is_invalid_argument` | `invalid` | 422 | the reason, such as "An order needs at least one item." | Give the argument the message names |
| `Config { setting, message }` | `is_orders_misconfigured` | `orders_misconfigured` | 500 | Orders aren't set up yet. | Fix the provider or the setting it names |
| `Money(laravel_currency::Error)` | `is_money_rejected` | `money_rejected` | 422 | laravel-currency's | Give every line the order's currency |

- The checks are `OrderError`'s, in the prelude. None shares a name with laravel-cart's,
  laravel-inventory's, laravel-discount's or laravel-shipping-calculator's, so they can all be in
  scope at once.
- The sibling packages' errors, such as `NotEnoughStock`, pass through as theirs.
- Returned from a handler, a 4xx to a request that expects JSON is
  `{"message": .., "error": .., ..fields}`, even with `APP_DEBUG` off, and its developer message
  is logged at `debug`. `Invalid`'s `reason` is the `message`; `Money` has no fields. A 500 is left
  to the framework, as any server error is.

```json
{"message": "The payment doesn't match the order's total.",
 "error": "amount_mismatch",
 "expected": {"amount": 3800, "currency": "USD"}, "given": {"amount": 1900, "currency": "USD"}}
```

## Tables

`laravel migrate` makes them. Every one but the counters, the outbox and the inbox has an
`organization_id`, a big integer defaulting to 0. Money is laravel-currency's `money`: an
`_amount` big integer and a `_currency` string(8).

| Table | Columns | Unique |
| --- | --- | --- |
| `orders` | `number` string(64), `cart_id` nullable, `customer_id` string(64) nullable, `email`, `currency`, the two addresses and the method as json, `subtotal`, `discount`, `shipping`, `total`, `paid`, `refunded` money, `payment_status`, `fulfilment_status` string(32), the six timestamps, `cancel_reason`, timestamps | `(organization_id, number)`, `(organization_id, cart_id)`; indexed `(organization_id, customer_id)` and `expires_at` |
| `order_lines` | `order_id` cascading, `buyable_type`, `buyable_id` string(64) nullable, `sku` nullable, `title`, `options` json, `quantity`, `unit_price`, `discount`, `total` money, the three quantities, timestamps | |
| `order_history` | `order_id` cascading, `action`, `payment_status`, `fulfilment_status` string(32), `note` nullable, `created_at` | |
| `order_payments` | `order_id` cascading, `gateway` string(64), `reference` string(191), `amount` money, `applied`, `created_at` | `(organization_id, gateway, reference)` |
| `order_refunds` | `order_id` cascading, `reference` string(191), `amount` money, `restock`, `reason` nullable, `created_at` | `(order_id, reference)` |
| `order_refund_lines` | `refund_id`, `order_line_id` cascading, `order_id` indexed, `quantity`, `amount` money | |
| `order_numbers` | `organization_id`, `scope` string(16) (`""` or the year), `next` | the primary key, `(organization_id, scope)` |
| `orders_outbox` | `event_id` string(26), `name`, `payload`, `attempts`, `locked_until`, `published_at`, `last_error`, `created_at` | `event_id` |
| `orders_inbox` | `consumer` string(128), `event_id` string(26), `created_at` | the primary key, `(consumer, event_id)` |

## Not in pass 1

Each is left out on purpose; here's where it would go.

- **Tax**: an `Order.tax: Money` beside `shipping`, with `total = subtotal - discount + shipping +
  tax`, and a tax per line, so a refund by lines refunds its tax. A tax package would price the
  `NewOrder` before it's placed; `NewOrder::totals`, inside `place`, is the one place the totals
  are added up.
- **Returns**: a `returns` table of lines asked back, with a status (requested, received,
  refunded) and an `order.request_return(line, n)`. Its refund is `refund(..).line(..).restock()`,
  which is there already, so a return only adds the asking and the receiving.
- **Exchanges**: a return plus a new order for the replacement at no charge, linked by an
  `exchange_of`. It needs returns first.
- **Invoices**: laravel-invoices, from an `OrderPaid` listener: the order's number, lines and
  totals are the snapshot an invoice copies. A credit note would follow `OrderRefunded`.
- **Order editing**: changing lines after placing needs a new total, a payment or refund of the
  difference, and stock held or released for it. It would be an `order.edit()` under the same row
  lock, recording the old and new lines in the history.
- **Shipments**: `fulfil()` records quantities, not parcels. Tracking would be a `shipments` table
  with a carrier and tracking number per `fulfil()`.
- **Cash on delivery**: shipping needs payment now. COD would let an order with a
  `Payment::on_delivery()` ship first.
- **A gateway**: payment is recorded, not taken (the owner's decision 1). A `PaymentGateway` trait
  for refunds could come later without changing what's recorded.

## Limits

| What | Limit | Past it |
| --- | --- | --- |
| Lines in an order | 1 to 250 | `Invalid`: "An order needs at least one item." / "An order can't have that many items." |
| A line's quantity | 1 to 1,000,000,000 | `Invalid`: "A quantity must be at least 1." / "A quantity can't be over 1,000,000,000." |
| A line's title | 1 to 255 characters | `Invalid`: "An item's name must be 1 to 255 characters." |
| A line's price, discount | zero or more; the discount up to the line's subtotal | `Invalid`: "An item's price can't be negative." / "A discount can't be negative." / "A discount can't be more than the item costs." |
| A line's SKU; buyable kind, id | 255 characters; 1 to 64 each | `Invalid`: "That item can't be ordered." |
| Options on a line | 20, each name 1 to 255 characters and value up to 255 | `Invalid`: "An item can't have that many options." / "An option can't be that long." |
| The lines' currencies | one | `Money` |
| Shipping's price | zero or more | `Invalid`: "Shipping can't cost less than nothing." |
| A customer id | 1 to 64 characters | `Invalid`: "Your account can't place an order." |
| An email | up to 255 characters, with an `@` | `Invalid`: "That email address isn't valid." |
| Waiting for payment | under 30 days | `Invalid`: "This order can't wait that long for payment." |
| A number of your own | 1 to 64 characters, the shop's alone | `Config` |
| A payment's gateway, reference | 1 to 64, 1 to 191 characters | `Invalid`: "That payment can't be recorded." |
| A payment's reference | one order's, per gateway in the shop | `Invalid`: "That payment is for another order." |
| A refund by amount | no `.restock()` | `Invalid`: "Only refunded items can go back to stock." |
| A refund's reference | 1 to 191 characters | `Invalid`: "A refund needs its reference from the payment gateway." |
| A refund's or a cancel's reason | up to 255 characters | `Invalid`: "A reason can have up to 255 characters." |
| Tries of a transaction | 5 | the database's error |

## Testing the crate

Each test makes a database of its own. laravel-rust-database 0.3.0 builds only with a driver, so
every command names one.

```sh
# SQLite, as CI's check job runs it
cargo test --features laravel/database-sqlite
cargo test --all-features --features laravel/database-sqlite

# PostgreSQL 16
docker run -d --rm --name orders-pg -e POSTGRES_PASSWORD=password -e POSTGRES_DB=orders -p 5432:5432 postgres:16
TEST_DATABASE_URL=postgres://postgres:password@127.0.0.1:5432/orders \
  cargo test --all-features --features laravel/database-postgres --lib --tests

# MySQL 8.4
docker run -d --rm --name orders-mysql -e MYSQL_ROOT_PASSWORD=password -e MYSQL_DATABASE=orders -p 3306:3306 mysql:8.4
TEST_DATABASE_URL=mysql://root:password@127.0.0.1:3306/orders \
  cargo test --all-features --features laravel/database-mysql --lib --tests
```

CI runs fmt, clippy with `-D warnings` three ways, the tests and the docs on SQLite, and the tests
on PostgreSQL 16 and MySQL 8.4, on every push. `tests/distributed.rs` places, pays, refunds,
cancels and expires orders on three servers at once; `tests/shop.rs` runs a shop with every
sibling, from cart to refund; `tests/organizations.rs` runs two shops side by side.
