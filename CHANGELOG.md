# Changelog

## Unreleased

0.1.0, the first version: orders for Laravel Rust. A cart checked out once becomes an order with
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

Not in this version: tax, returns, exchanges, invoices, order editing, shipments with tracking,
cash on delivery, and payment through a gateway; [the reference](docs/api.md#not-in-pass-1) says
where each would go.
