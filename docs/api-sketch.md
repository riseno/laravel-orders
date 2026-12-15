# API sketch

**This is the design from before the code, not the API as shipped.** The README and `docs/api.md`
describe what shipped, and they win wherever they differ. The dogfood added `Order::for_cart`,
`event.order()`, `order.expire_now()` (feature `testing`) and `Error::NoShop`, and renamed
`Invalid`'s JSON code to `invalid`; the sketch has none of them. The sketch shows the public API on
one screen, the concepts it has and the ones it leaves out, and why.

## The whole package in one screen

```rust,ignore
use laravel_orders::prelude::*;

// Setup: src/app.rs and .env
providers.add(OrdersServiceProvider::new());                     // .numbers(|n| format!("WEB-{}", n.sequence))
// ORDERS_PAY_WITHIN_MINUTES=30  ORDERS_NUMBER_FORMAT=sequential  ORDERS_NUMBER_PREFIX="#"  ORDERS_NUMBER_START=1001

// Placing: from laravel-cart's checkout (feature `cart`), or from your own lines
let order = cart.checkout(async |checkout| Order::place(checkout).await).await?;   // takes over holds, codes, shipping
let order = Order::place(NewOrder::new().customer(user.id).line(NewLine::new("Shirt", usd("19.00")).quantity(2))).await?;
Order::place(checkout).pay_within(2.hours()).await?;            // or .never_expires()

// Paying: record what your gateway took; the same payment twice is recorded once
order.mark_paid(Payment::new("stripe", "pi_3N..", taken)).await?;   // from the verified webhook

// Fulfilling
order.fulfil().line(line_id, 1).await?;  order.fulfil().all().await?;

// Refunding: record what your gateway refunded; stock goes back only with .restock()
order.refund("re_3N..").line(line_id, 1).restock().because("Arrived damaged").await?;
order.refund("re_3N..").amount(usd("5.00")).await?;  order.refund("re_3N..").all().await?;

// Cancelling, until a line ships
order.cancel().because("Customer asked").await?;                // unpaid: releases holds and codes
order.cancel().refund("re_3N..").await?;                        // paid: a full refund, every line restocked

// Reading
order.number;  order.payment_status;  order.fulfilment_status;  order.total;  order.lines;
order.history().await?;  order.payments().await?;  order.refunds().await?;
let order = Order::find_for(user.id, id).await?;                // Err(NotFound) for anyone else's

// Events, through the outbox: OrderPlaced, OrderPaid, OrderFulfilled, OrderCancelled, OrderRefunded,
// LatePaymentReceived

// Tests
order.assert_payment(PaymentStatus::Paid);  order.assert_total(usd("38.00"));
```

## Concepts, and only these

| Concept | What it is |
| --- | --- |
| `Order` | A model: what a customer bought, its number, addresses, totals and statuses |
| `OrderLine` | A model: a snapshot of one line, with how much of it shipped, was refunded and went back to stock |
| `NewOrder`, `NewLine` | What an order is placed from: laravel-cart's `Checkout` becomes one, or the app builds it |
| `PaymentStatus` | Pending, paid, partly refunded or refunded |
| `FulfilmentStatus` | Unfulfilled, partial or fulfilled |
| `Payment` | What the app's gateway took: gateway, reference, amount |
| `OrderPayment`, `OrderRefund` | Models: each payment and refund recorded, a refund with its lines |
| `OrderHistory` | A model: each change of status, when, and why |
| `Address`, `ShippingMethod` | Values the order keeps: where it goes, and how |
| Events | `OrderPlaced`, `OrderPaid`, `OrderFulfilled`, `OrderCancelled`, `OrderRefunded`, `LatePaymentReceived`, `HoldsLapsed` |
| `OrdersConfig` | The settings, from `ORDERS_*` variables |

Left out of pass 1: tax, returns, exchanges, invoices, order editing, shipments with tracking,
cash on delivery, and payment through a gateway. Where they would go:

- **Tax**: an `Order.tax: Money` beside `shipping`, with `total = subtotal - discount + shipping +
  tax`, and a tax per line, so a refund by lines refunds its tax. A tax package would price the
  `NewOrder` before it's placed; `place` is the one place that adds the totals up.
- **Returns**: a `returns` table of lines asked back, with a status (requested, received,
  refunded) and an `order.request_return(line, n)`. Its refund is the `refund(..).line(..)
  .restock()` there is now, so a return only adds the asking and the receiving.
- **Exchanges**: a return plus a new order for the replacement at no charge, linked by
  `exchange_of`. It needs returns first.
- **Invoices**: laravel-invoices, from an `OrderPaid` listener: the order's number, lines and
  totals are already the snapshot an invoice copies. A credit note would follow `OrderRefunded`.
- **Order editing**: changing lines after placing needs a new total, a payment or refund of the
  difference, and stock held or released for it. It would be an `order.edit()` that records the
  old and new lines in the history.
- **Shipments**: `fulfil()` records quantities, not parcels. Tracking would be a `shipments`
  table with a carrier and tracking number per `fulfil()`.
- **Cash on delivery**: fulfilling needs payment now. COD would let an order with
  `Payment::on_delivery()` ship first.
- **A gateway**: payment is record only (owner's decision 1). A `PaymentGateway` trait for
  refunds could come later without changing what's recorded.

## Names, and why

- **`Order::place(..)`**: the owner's line. It takes `impl Into<NewOrder>`: laravel-cart's
  `Checkout` with `cart`, or a `NewOrder` the app builds from its own lines. One call either way.
- **`mark_paid`, `fulfil`, `refund`, `cancel`**: one verb each, as Shopify's admin has them.
  `mark_paid` says the order doesn't take the money: the app's gateway did, and tells it.
- **`refund(reference)` first**: a refund is always one the gateway made, so its reference comes
  first. `.line(id, n)`, `.amount(m)` and `.all()` say how much, `.restock()` whether stock goes
  back, `.because(..)` why.
- **`pay_within(..)`, `never_expires()`**: they read as the rule they set.
- **`PaymentStatus`, `FulfilmentStatus`**: Shopify's `financial_status` and
  `fulfillment_status`, under the words an app reads aloud. Cancelled is a time, not a third
  status, as it is in Shopify: a cancelled order still has a payment status (refunded or pending).
- **Fulfil**, not fulfill: the package's English, as in the cart's.

## Every public item

`✓` is built. Every item is, as of step 5.

### Setup

```rust,ignore
OrdersServiceProvider::new() -> Self             // ✓ migrations, error rendering, the outbox tick, boot check
    .numbers(f: impl Fn(&Numbering) -> String)   // ✓ a number format of your own
// ✓ orders:expire, scheduled every minute
```

### Settings (`OrdersConfig`, ✓)

| Variable | Default | What it sets |
| --- | --- | --- |
| `ORDERS_PAY_WITHIN_MINUTES` | `30` | How long an order waits for payment: 0 to 43,199, and 0 never expires |
| `ORDERS_NUMBER_FORMAT` | `sequential` | `sequential` (`#1001`), `random` (`ORD-7KQ2M9XA`) or `dated` (`2026-000001`) |
| `ORDERS_NUMBER_PREFIX` | `#`, `ORD-` or none | What goes before the number; the default is the format's |
| `ORDERS_NUMBER_START` | `1001` | A shop's first sequential number |

- Boot refuses a setting out of range, naming the variable and the range.

### Placing (✓)

```rust,ignore
Order::place(impl Into<NewOrder>) -> PendingPlace   // ✓ awaited: Result<Order>
    .pay_within(impl Into<ExactDuration>) -> Self   // ✓ instead of ORDERS_PAY_WITHIN_MINUTES
    .never_expires() -> Self                        // ✓

NewOrder::new() -> NewOrder                      // ✓
    .customer(id: impl Display)  .email(..)      // ✓ who it's for
    .line(NewLine)                               // ✓ 1 to 250 lines, all in one currency
    .shipping(ShippingMethod)                    // ✓ its price is the order's shipping
    .ship_to(Address)  .bill_to(Address)         // ✓
impl From<Checkout> for NewOrder                 // ✓ feature `cart`

NewLine::new(title, unit_price: Money) -> NewLine   // ✓
    .quantity(n)                                 // ✓ 1 to 1,000,000,000; 1 by default
    .sku(..)  .buyable(kind, id)                 // ✓ what it was in the catalogue
    .option(name, value)                         // ✓ 20 at most, each up to 255 characters
    .discount(Money)                             // ✓ what came off this line, up to its subtotal

ShippingMethod::new(service, price: Money) .carrier(..)        // ✓
Address::new(country) .name(..) .company(..) .line1(..) .line2(..) .city(..) .region(..)
    .postcode(..) .phone(..) .email(..)                         // ✓ the fields of laravel-shipping-calculator's
```

- **Totals**: subtotal is Σ unit price × quantity, discount Σ the lines' discounts, total
  subtotal − discount + shipping. A line's total is its subtotal − discount. Every discount is on
  a line, so a refund by lines refunds what the customer paid for them. From a checkout, it
  spreads laravel-discount's `Pricing` on the lines by `pricing.lines`.
- **Snapshots**: each line keeps title, SKU, options, unit price, quantity, discount, and the
  buyable's kind and id, so an order reads without the catalogue and never changes when it does.
- **In one transaction**: the order, its lines, a `Placed` history row and `OrderPlaced` in the
  outbox. From a checkout it's the cart's transaction, so the order and the closed cart commit
  together. In it, too: the cart's holds moved to the order (`transfer_holds_to`), the
  codes reserved (`reserve_discounts`), and the shipping option confirmed (`Shipping::confirm`),
  each for the time the order waits for payment plus a minute, or 30 days if it never expires.
- **Once per cart**: the cart's checkout closes it once, and a unique
  `(organization_id, cart_id)` refuses a second order for it on any server.
- **The number** is taken last in the transaction, so a counter row is locked for as little as
  can be. Sequential and dated numbers come from a counter row per organization (and year), so
  they're unique on any number of servers and have no gaps: a rolled-back order gives its number
  back. A random number is retried on the rare collision. A custom one gets the sequence too; a
  number another order has is `Err(Config)`. `(organization_id, number)` is unique.
- **Expiry**: `expires_at` is the database clock plus the time, so every server agrees.

### Orders (✓)

```rust,ignore
#[non_exhaustive] pub struct Order {             // ✓ #[model(table = "orders")]
    pub id: i64,  pub organization_id: i64,      // 0 without `organization`
    pub number: String,                          // "#1001"
    pub cart_id: Option<i64>,                    // the cart it came from
    pub customer_id: Option<String>,  pub email: Option<String>,
    pub currency: Currency,
    pub shipping_address: Option<Json<Address>>,  pub billing_address: Option<Json<Address>>,
    pub shipping_method: Option<Json<ShippingMethod>>,
    pub subtotal: Money,  pub discount: Money,  pub shipping: Money,  pub total: Money,
    pub paid: Money,  pub refunded: Money,       // what payments and refunds came to
    pub payment_status: PaymentStatus,  pub fulfilment_status: FulfilmentStatus,
    pub paid_at, fulfilled_at, refunded_at, cancelled_at, expired_at: Option<Timestamp>,
    pub cancel_reason: Option<String>,
    pub expires_at: Option<Timestamp>,           // None once paid, or when it never expires
    pub created_at: Timestamp,  pub updated_at: Timestamp,
    pub lines: HasMany<OrderLine>,               // loaded by every call here, in order
}
order.line(id) -> Option<&OrderLine>             // ✓
order.refundable() -> Result<Money>              // ✓ paid - refunded
order.is_cancelled()  .is_expired()              // ✓

#[non_exhaustive] pub struct OrderLine {         // ✓ #[model(table = "order_lines")]
    pub id: i64,  pub order_id: i64,  pub organization_id: i64,
    pub buyable_type: Option<String>,  pub buyable_id: Option<String>,   // laravel-cart's, such as "inventory_variants"
    pub sku: Option<String>,  pub title: String,
    pub options: Json<BTreeMap<String, String>>,
    pub quantity: i64,  pub unit_price: Money,  pub discount: Money,  pub total: Money,
    pub fulfilled_quantity: i64,  pub refunded_quantity: i64,  pub restocked_quantity: i64,
    pub created_at: Timestamp,  pub updated_at: Timestamp,
}
line.subtotal() -> Result<Money>                 // ✓ unit price × quantity

order.history() -> Vec<OrderHistory>             // ✓ oldest first
#[non_exhaustive] pub struct OrderHistory {      // ✓ #[model(table = "order_history")]
    pub id, order_id, organization_id,
    pub action: OrderAction,                     // Placed, Paid, LatePayment, Fulfilled, Cancelled, Expired, Refunded
    pub payment_status, fulfilment_status,       // after it
    pub note: Option<String>,  pub created_at: Timestamp,
}
```

- **One state machine, under a row lock** (✓): every change
  is one transaction that first updates the order row by id *and* organization, which locks it on
  PostgreSQL and MySQL and takes SQLite's write lock, then reads it again and checks the change
  is allowed. Two servers paying or refunding one order take turns, and the second sees the
  first's work, so nothing is paid or refunded twice.
- **Finding** (✓):

  ```rust,ignore
  Order::find_for(customer: impl Display, id: i64) -> Order   // the customer's, else Err(NotFound)
  Order::find_by_number(number: &str) -> Order                // in the current organization, else Err(NotFound)
  OrderPolicy                                                 // view: the customer's own; else not found
  ```

  An id from a request reaches only that customer's order in that shop: every query compares
  `organization_id`, and the customer's finder and policy compare `customer_id`. Another
  customer's order is "not found", not "forbidden", so ids can't be probed.

### Paying (✓)

```rust,ignore
Payment::new(gateway, reference, amount: Money) -> Payment      // ✓
order.mark_paid(Payment) -> OrderPayment         // ✓
#[non_exhaustive] pub struct OrderPayment {      // ✓ #[model(table = "order_payments")]
    pub id, order_id, organization_id,
    pub gateway: String,  pub reference: String,  pub amount: Money,
    pub applied: bool,                           // false for a late payment
    pub created_at: Timestamp,
}
order.payments() -> Vec<OrderPayment>            // ✓
```

- **Record only** (owner's decision 1): the app takes the money its own way and tells the order.
  The amount must be the total: `Err(AmountMismatch { expected, given })` otherwise.
- **Idempotent**: `(organization_id, gateway, reference)` is unique, so a repeated webhook
  returns the payment it recorded and changes nothing. Another order's reference is
  `Err(Invalid)`, "That payment is for another order.", on any number of servers.
- **Paid**: the payment status is `Paid`, `paid_at` set, `expires_at` cleared, and, in the same
  transaction, the holds committed (`order.commit()`) and the codes redeemed
  (`commit_discounts()`). `OrderPaid` goes to the outbox.
- **After a hold ran out**: the money is taken, so the payment is recorded all the same;
  what's left is sold and redeemed, the `Paid` row's note names what ran out, and `HoldsLapsed`
  names it for the app to hold again and ship, or refund.
- **Late**: a payment for an expired or cancelled order is recorded with `applied: false`, and
  `LatePaymentReceived` fires so the app can refund it through its gateway. Nothing is refunded
  automatically and nothing else changes. `mark_paid` returns it, `Ok`, so a webhook answers 200.

### Fulfilling (✓)

```rust,ignore
order.fulfil() -> PendingFulfilment
    .line(line: i64, quantity: i64)              // more of a line shipped; repeatable
    .all()                                       // everything not yet shipped
// awaited: Result<Order>
```

- Only a paid (or partly refunded) order ships: `Err(NotPaid)`. A line can't ship more than was
  ordered and not refunded: `Err(Invalid)`. Partial, then fulfilled, with `fulfilled_at`;
  `OrderFulfilled` names the lines and quantities.

### Refunding (✓)

```rust,ignore
order.refund(reference) -> PendingRefund
    .line(line: i64, quantity: i64)              // refund what those units cost
    .amount(Money)                               // or an amount, not tied to lines
    .all()                                       // or all that's left
    .restock()                                   // put the lines' stock back
    .because(reason)
// awaited: Result<OrderRefund>
#[non_exhaustive] pub struct OrderRefund {       // ✓ #[model(table = "order_refunds")]
    pub id, order_id, organization_id,
    pub reference: String,  pub amount: Money,  pub restock: bool,  pub reason: Option<String>,
    pub created_at: Timestamp,
}
#[non_exhaustive] pub struct OrderRefundLine {   // ✓ #[model(table = "order_refund_lines")]
    pub id, refund_id, order_id, order_line_id, organization_id,
    pub quantity: i64,  pub amount: Money,
}
order.refunds() -> Vec<OrderRefund>              // ✓
```

- Only what was paid: `Err(RefundTooLarge { refundable })` above `paid - refunded`, so the
  refunds never add up to more than the payments, on any number of servers.
- **By lines**: each unit's share of the line's total, with the remainder on the last unit, so
  refunding a line one unit at a time adds up to its total exactly.
- **Idempotent**: `(order_id, reference)` is unique; the same reference again returns the refund.
- **Restock** (owner's decision 2): only with `.restock()`, through laravel-inventory's
  `Inventory::returned(&variant, n).reference(&order).key(..)`, keyed by the refund line, so it
  happens once. Without it nothing goes back: the goods may not have come back.
- Partly refunded, then refunded with `refunded_at`. `OrderRefunded { refund_id, amount,
  restocked }` goes to the outbox.

### Cancelling and expiry (✓)

```rust,ignore
order.cancel() -> PendingCancel
    .because(reason)
    .refund(reference)                           // a paid order's refund, recorded in full
// awaited: Result<Order>
// orders:expire, every minute on every server
```

- **Until a line ships** (owner's decision 5): once any line has a fulfilled quantity, cancel is
  `Err(NotCancellable)`, which says to refund the lines instead.
- **Unpaid**: the holds and code reservations are released. **Paid**: `.refund(reference)` is
  needed (`Err(Invalid)` names it), records a full refund, and restocks every line, as none left
  the warehouse (owner's decision 2).
- **Expiry** (owner's decision 3): `orders:expire` cancels each unpaid order past `expires_at`
  with a conditional update, so on any number of servers each expires once. It sets
  `expired_at` and `cancelled_at`, releases holds and codes, and publishes `OrderCancelled {
  expired: true }`. `ORDERS_PAY_WITHIN_MINUTES=0` or `never_expires()` leaves `expires_at` empty.

### Errors (✓)

`laravel_orders::Error`, each saying what to do next, with a `message()` a customer can read:

| Variant | Status | Customer message |
| --- | --- | --- |
| `NotFound` | 404 | We can't find that order. |
| `LineNotFound { line }` | 404 | That item isn't in this order. |
| `Cancelled` | 409 | This order has been cancelled. |
| `NotPaid` | 409 | This order hasn't been paid for yet. |
| `NotCancellable` | 409 | This order has already started shipping, so it can't be cancelled. |
| `AmountMismatch { expected, given }` | 422 | The payment doesn't match the order's total. |
| `RefundTooLarge { refundable }` | 422 | That's more than can be refunded on this order. |
| `Invalid { reason, message }` | 422 | the reason, such as "An order needs at least one item." |
| `Config`, `Money` | 500, 422 | as laravel-cart's |

`error.is_cancelled()` and the like test a `laravel::Error`, through the `OrderError` trait. A
JSON request gets `{"message", "error", ..fields}`, and the developer's message is logged at
`debug`. The siblings' errors (`NotEnoughStock`, `UsedUp`, `PriceChanged`, ..) pass through as
theirs.

### Events (✓)

Each is written to the outbox in the transaction that made the change, then dispatched as a
Laravel event every second on every server, at least once: deduplicate on `id` with
`Inbox::once`. All carry `order_id`, `organization_id` and `number`.

```rust,ignore
OrderPlaced { total }                                        // ✓ recorded by place
OrderPaid { gateway, reference, amount }                     // ✓
OrderFulfilled { lines: Vec<(i64, i64)>, fulfilled: bool }   // ✓ (line, quantity) this time
OrderCancelled { expired: bool, reason: Option<String> }     // ✓
OrderRefunded { refund_id, amount, restocked: bool }         // ✓
LatePaymentReceived { gateway, reference, amount }           // ✓
HoldsLapsed { variants: Vec<(i64, i64)>, codes: Vec<String> }   // ✓ paid after a hold or code ran out
Outbox::publish() -> u64   Outbox::pending() -> u64          // ✓
Inbox::once(consumer, event_id, work) -> bool                // ✓
```

### Organizations (✓, feature `organization`)

Every table has an `organization_id`, 0 without the feature, set from `Organization::current()`
on create; the models are laravel-organization's `#[belongs_to_organization]` with its hooks, as
laravel-cart's are. Every query of the package's compares `organization_id`; an app's own read
uses `Order::scoped()`. Numbers count per organization.

### Testing (✓)

```rust,ignore
order.assert_payment(PaymentStatus)  .assert_fulfilment(FulfilmentStatus)
order.assert_cancelled()  .assert_total(Money)
order.assert_history(&[OrderAction]).await       // the actions so far, oldest first
```

## Owner's decisions

Answered 2026-12-15.

1. **Payment is recorded, not taken** (A): `order.mark_paid(Payment::new(..))` and refunds
   recorded the same way, both idempotent. No gateway, fake gateway, pending refund or retry. A
   payment for an expired or cancelled order is recorded and fires `LatePaymentReceived`; nothing
   is refunded automatically.
2. **Stock goes back only with `.restock()`** (A). Cancelling a paid order that hasn't shipped
   records a full refund and restocks its lines, which never left.
3. **Expiry is configurable**: `ORDERS_PAY_WITHIN_MINUTES`, 30 by default, 0 for never; per order
   `.pay_within(2.hours())` or `.never_expires()`. `orders:expire` is safe on any number of
   servers.
4. **The number is configurable**: sequential per organization (the default, `#1001`, prefix and
   start configurable, no gaps), random (`ORD-7KQ2M9XA`) or dated (`2026-001234`), or your own
   with `.numbers(|n| ..)`. `(organization_id, number)` stays unique.
5. **A partly shipped order can't be cancelled** (A): `Err(NotCancellable)`, which says to refund
   the lines instead.
