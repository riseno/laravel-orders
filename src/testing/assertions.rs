//! A test's checks of an order, each panicking with what the order is.

use laravel_currency::Money;

use crate::{FulfilmentStatus, Order, OrderAction, PaymentStatus};

impl Order {
    /// Panics unless the order's payment status is `status`.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # async fn example(order: NewOrder) -> laravel::Result<()> {
    /// Order::place(order).await?.assert_payment(PaymentStatus::Pending);
    /// # Ok(()) }
    /// ```
    ///
    /// # Panics
    ///
    /// When its payment status is another.
    #[track_caller]
    pub fn assert_payment(&self, status: PaymentStatus) -> &Self {
        assert!(
            self.payment_status == status,
            "The order's payment is {:?}, not {status:?}. {}",
            self.payment_status,
            self.described()
        );
        self
    }

    /// Panics unless the order's fulfilment status is `status`.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # async fn example(order: NewOrder) -> laravel::Result<()> {
    /// Order::place(order).await?.assert_fulfilment(FulfilmentStatus::Unfulfilled);
    /// # Ok(()) }
    /// ```
    ///
    /// # Panics
    ///
    /// When its fulfilment status is another.
    #[track_caller]
    pub fn assert_fulfilment(&self, status: FulfilmentStatus) -> &Self {
        assert!(
            self.fulfilment_status == status,
            "The order's fulfilment is {:?}, not {status:?}. {}",
            self.fulfilment_status,
            self.described()
        );
        self
    }

    /// Panics unless the order was cancelled, or expired.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # fn example(order: Order) {
    /// order.assert_cancelled();
    /// # }
    /// ```
    ///
    /// # Panics
    ///
    /// When it wasn't cancelled.
    #[track_caller]
    pub fn assert_cancelled(&self) -> &Self {
        assert!(
            self.is_cancelled(),
            "The order isn't cancelled. {}",
            self.described()
        );
        self
    }

    /// Panics unless the order's total is `total`.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # async fn example(order: NewOrder) -> laravel::Result<()> {
    /// Order::place(order).await?.assert_total(Money::of("38.00", "USD")?);
    /// # Ok(()) }
    /// ```
    ///
    /// # Panics
    ///
    /// When its total is another.
    #[track_caller]
    pub fn assert_total(&self, total: Money) -> &Self {
        assert!(
            self.total == total,
            "The order's total is {}, not {total}. {}",
            self.total,
            self.described()
        );
        self
    }

    /// Panics unless the order's history is `actions`, oldest first.
    ///
    /// ```no_run
    /// use laravel_orders::prelude::*;
    ///
    /// # async fn example(order: NewOrder) -> laravel::Result<()> {
    /// Order::place(order).await?.assert_history(&[OrderAction::Placed]).await;
    /// # Ok(()) }
    /// ```
    ///
    /// # Panics
    ///
    /// When its history is another, or can't be read.
    pub async fn assert_history(&self, actions: &[OrderAction]) -> &Self {
        let history: Vec<_> = match self.history().await {
            Ok(history) => history.into_iter().map(|change| change.action).collect(),
            Err(error) => panic!("The order's history can't be read: {error}"),
        };
        assert!(
            history == actions,
            "The order's history is {history:?}, not {actions:?}. {}",
            self.described()
        );
        self
    }

    fn described(&self) -> String {
        let lines: Vec<_> = self
            .lines
            .iter()
            .map(|line| format!("{} × {}", line.quantity, line.title))
            .collect();
        format!(
            "Order {} is {:?} and {:?}{}, {} in all, with {}.",
            self.number,
            self.payment_status,
            self.fulfilment_status,
            if self.is_cancelled() {
                ", cancelled"
            } else {
                ""
            },
            self.total,
            if lines.is_empty() {
                "no lines".to_owned()
            } else {
                lines.join(", ")
            }
        )
    }
}
