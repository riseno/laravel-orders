# Changelog

## 0.4.0

Laravel Rust 0.7.0 support. For laravel-rust 0.5, stay on 0.3.

- Built on `laravel-rust =0.7.0`, `laravel-currency` 0.4 and, behind their features,
  `laravel-cart`, `laravel-discount`, `laravel-inventory`, `laravel-shipping-calculator` 0.4 and
  `laravel-organization` 0.6.
- Nothing needed a fix to build; the public API is unchanged, and there is no migration. Laravel
  Rust 0.6 and 0.7 have changes of their own for an app: see its upgrade guide.

## 0.3.0

Laravel Rust 0.5.0 support. 0.2 is for laravel-rust 0.4.

- Built on `laravel-rust =0.5.0`, `laravel-currency` 0.3 and, behind their features,
  `laravel-cart`, `laravel-discount`, `laravel-inventory`, `laravel-shipping-calculator` 0.3 and
  `laravel-organization` 0.5.
- Nothing needed a fix to build, with the default features and with `--all-features`; the public
  API is unchanged.
- Laravel 0.5 runs a write outside a transaction again after a dropped connection. Every update
  here either sets fixed values or sits in a transaction, so a repeat changes nothing. The one
  exception is the outbox's lease (`orders_outbox.attempts`, `locked_until`): a repeated claim finds
  the row already leased and skips it, so after a drop an event is retried when the lease ends,
  and its `attempts` can count one more than the deliveries made.

## 0.2.0

Laravel Rust 0.4.0 support. 0.1 is for laravel-rust 0.3.

- Built on `laravel-rust =0.4.0`, `laravel-currency` 0.2 and, behind their features,
  `laravel-cart`, `laravel-discount`, `laravel-inventory`, `laravel-shipping-calculator` 0.2 and
  `laravel-organization` 0.3.
- Forced by 0.4.0: `laravel::str::ulid()` is lowercase, so the random order number
  (`ORDERS_NUMBER_FORMAT=random`, `ORD-7KQ2M9XA`) is uppercased again to stay as 0.1 gave it, and
  new event ids (`OrderPlaced::id` and the rest) are lowercase ULIDs. Ids already stored keep their
  case, and nothing compares them by case.
- Nothing else needed a fix to build, with the default features and with `--all-features`; the
  public API is unchanged.
- `Inbox::once` refuses a `consumer` over 128 characters or an `event_id` over 26 with
  `Error::Invalid`, before it records anything: on MySQL `insert_or_ignore` cut a longer one and then
  skipped the work as a repeat of another event's. The order number counter's `insert_or_ignore`
  takes the organization's id, a scope the package makes (empty or a year) and a number, so it needs
  no check.

## 0.1.0

2026-12-15. The first version: orders for Laravel Rust. A cart checked out once becomes an order with
its lines and totals kept as they were, then paid, shipped, refunded and cancelled through one
state machine under the order's row lock, safe on any number of servers.

- Placing: `Order::place(NewOrder::new().customer(id).line(NewLine::new(title, price)))`, or
  `Order::place(checkout)` inside laravel-cart's checkout, once per cart. Lines keep their title,
  SKU, options and price; the order keeps its subtotal, discount, shipping, total and addresses.
- Numbers: sequential per shop with no gaps (`#1001`, the default), random (`ORD-7KQ2M9XA`) or
  dated (`2026-000001`), set by `ORDERS_NUMBER_FORMAT`, `ORDERS_NUMBER_PREFIX` and
  `ORDERS_NUMBER_START`.
- Waiting for payment: an unpaid order expires `ORDERS_PAY_WITHIN_MINUTES` after it's placed (30
  by default, 0 never), or `.pay_within(..)` and `.never_expires()` per order. `orders:expire`,
  scheduled every minute, cancels each order past its time once, and releases its holds and codes.
- Finding: `Order::find_for(customer, id)` reaches only that customer's order, else `NotFound`;
  `Order::find_by_number` for staff; `OrderPolicy::view` for `authorize`, a 404 for another's.
- Payments, recorded rather than taken: `order.mark_paid(Payment::new(gateway, reference, amount))`,
  idempotent per gateway and reference, and `Invalid` for a reference another order has. Paid,
  the order sells its holds and redeems its codes; a hold or code that ran out first doesn't
  refuse the payment, and `HoldsLapsed` names it. A late payment is recorded, not applied, and
  fires `LatePaymentReceived`.
- Fulfilment: `order.fulfil().line(id, n)` or `.all()`, `Partial` then `Fulfilled` once every
  unit not refunded has shipped.
- Refunds: `order.refund(reference).line(id, n)`, `.amount(m)` or `.all()`, with `.restock()` and
  `.because(..)`, idempotent per reference, and `RefundTooLarge` with what's left to refund.
- Cancelling: `order.cancel().because(..)` releases an unpaid order's holds and codes; a paid one
  that hasn't shipped is refunded in full with `.refund(reference)`, its stock restocked.
- History and events: `order.history()`, a row per change, and `OrderPlaced`, `OrderPaid`,
  `OrderFulfilled`, `OrderRefunded`, `OrderCancelled`, `LatePaymentReceived` and `HoldsLapsed` as
  Laravel events through a transactional outbox, at least once, with `Inbox::once` for listeners.
- Refusals that say what to do next: the package's `Error` in a `laravel::Error`, the
  `OrderError` checks, and 404, 409 or 422 with a JSON body a client can show.
- Features: `cart`, `inventory`, `discount`, `shipping` and `organization`, each order of a
  laravel-organization organization its own, numbered from its own start.
- Testing helpers: `assert_payment`, `assert_fulfilment`, `assert_cancelled`, `assert_total` and
  `assert_history`. `tests/distributed.rs` runs three servers on thirty orders at once, and
  `tests/shop.rs` a shop with every sibling, on SQLite, PostgreSQL and MySQL.

From running a shop on it:

- `Invalid`'s JSON `error` code is `invalid`, as the siblings name theirs, not `invalid_argument`.
  The check is still `is_invalid_argument`.
- `NoShop`: with `organization`, a lookup by id or number outside any shop says no shop is
  current and to run it in `shop.execute(..)`, in place of a bare `NotFound`. Its code and 404
  are `NotFound`'s, and `is_order_not_found` covers both.
- An order placed from a checkout takes its email from the cart's user's `users.email`;
  `.email(..)` wins.
- `Order::for_cart(&cart)` (`cart`): the order a cart's checkout placed, to answer a repeated
  checkout laravel-cart refused as `Closed`.
- `event.order().await` on every event reads its order, with its lines, in its own shop.
- `order.expire_now()`, in the new `testing` feature for `[dev-dependencies]`: runs an order's time
  to pay out, as `app.travel(..)` doesn't move the database's clock.
- `orders:expire` logs an order that fails to expire, with its id and the error, and expires the
  rest, then exits non-zero.
- Docs: the providers in order, a format per shop through `.numbers(..)`, encoding `#` in URLs, a
  refund by amount can't restock, the webhook in `shop.execute(..)`, and each error's code.

Not in this version: tax, returns, exchanges, invoices, order editing, shipments with tracking,
cash on delivery, and payment through a gateway; [the reference](docs/api.md#not-in-pass-1) says
where each would go.
