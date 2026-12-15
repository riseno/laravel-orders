use std::collections::BTreeMap;
use std::fmt::Display;

use laravel_currency::Money;

use crate::{Address, Error, ShippingMethod};

const MOST_UNITS: i64 = 1_000_000_000;
const MOST_LINES: usize = 250;
const MOST_OPTIONS: usize = 20;
/// The longest title, SKU, option name or value, and email.
const LONGEST_TEXT: usize = 255;
/// The longest customer id, buyable kind and buyable id, as laravel-cart's.
const LONGEST_ID: usize = 64;

/// Whether `email` is one an order takes: with an `@`, of [`LONGEST_TEXT`] characters at most.
pub(crate) fn is_email(email: &str) -> bool {
    email.contains('@') && email.chars().count() <= LONGEST_TEXT
}

/// What an order is placed from: its customer, lines, shipping and addresses. Build one from the
/// app's own lines, or, with the `cart` feature, give [`Order::place`](crate::Order::place)
/// laravel-cart's `Checkout`, which becomes one.
///
/// ```
/// use laravel_orders::prelude::*;
///
/// let order = NewOrder::new()
///     .customer(42)
///     .email("ada@example.com")
///     .line(NewLine::new("Shirt", Money::of("19.00", "USD")?).quantity(2))
///     .shipping(ShippingMethod::new("Standard", Money::of("4.00", "USD")?))
///     .ship_to(Address::new("GB").name("Ada Lovelace").postcode("SW1Y 4JH"));
/// # Ok::<(), laravel_currency::Error>(())
/// ```
#[derive(Clone, Debug, Default)]
#[must_use]
pub struct NewOrder {
    /// The cart it's from, set by laravel-cart's `Checkout`.
    pub(crate) cart_id: Option<i64>,
    pub(crate) customer_id: Option<String>,
    pub(crate) email: Option<String>,
    pub(crate) lines: Vec<NewLine>,
    pub(crate) shipping: Option<ShippingMethod>,
    pub(crate) ship_to: Option<Address>,
    pub(crate) bill_to: Option<Address>,
    /// The checkout it's from, for what placing takes over: the cart's holds, the codes and the
    /// shipping option.
    #[cfg(feature = "cart")]
    pub(crate) checkout: Option<laravel_cart::Checkout>,
}

/// What a [`NewOrder`] comes to: each line's total, and the order's totals, all in the first
/// line's currency.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Totals {
    pub(crate) subtotal: Money,
    pub(crate) discount: Money,
    pub(crate) shipping: Money,
    pub(crate) total: Money,
    pub(crate) lines: Vec<Money>,
}

impl NewOrder {
    /// An order with nothing in it yet.
    ///
    /// ```
    /// let order = laravel_orders::NewOrder::new();
    /// ```
    pub fn new() -> Self {
        Self::default()
    }

    /// The order is customer `id`'s, such as a user's id: 1 to 64 characters.
    ///
    /// ```
    /// let order = laravel_orders::NewOrder::new().customer(42);
    /// ```
    pub fn customer(mut self, id: impl Display) -> Self {
        self.customer_id = Some(id.to_string());
        self
    }

    /// Where the order's emails go: up to 255 characters, with an `@`.
    ///
    /// ```
    /// let order = laravel_orders::NewOrder::new().email("ada@example.com");
    /// ```
    pub fn email(mut self, email: impl Into<String>) -> Self {
        self.email = Some(email.into());
        self
    }

    /// Adds a line: an order has 1 to 250, all in one currency, which is the order's.
    ///
    /// ```
    /// use laravel_orders::prelude::*;
    ///
    /// let order = NewOrder::new().line(NewLine::new("Shirt", Money::of("19.00", "USD")?));
    /// # Ok::<(), laravel_currency::Error>(())
    /// ```
    pub fn line(mut self, line: NewLine) -> Self {
        self.lines.push(line);
        self
    }

    /// How the order ships: its price is the order's shipping, in the lines' currency.
    ///
    /// ```
    /// use laravel_orders::prelude::*;
    ///
    /// let order = NewOrder::new().shipping(ShippingMethod::new("Express", Money::of("9.50", "USD")?));
    /// # Ok::<(), laravel_currency::Error>(())
    /// ```
    pub fn shipping(mut self, method: ShippingMethod) -> Self {
        self.shipping = Some(method);
        self
    }

    /// Where the order goes.
    ///
    /// ```
    /// use laravel_orders::{Address, NewOrder};
    ///
    /// let order = NewOrder::new().ship_to(Address::new("GB").postcode("SW1Y 4JH"));
    /// ```
    pub fn ship_to(mut self, address: Address) -> Self {
        self.ship_to = Some(address);
        self
    }

    /// Who's billed for the order.
    ///
    /// ```
    /// use laravel_orders::{Address, NewOrder};
    ///
    /// let order = NewOrder::new().bill_to(Address::new("GB").company("Analytical Engines Ltd"));
    /// ```
    pub fn bill_to(mut self, address: Address) -> Self {
        self.bill_to = Some(address);
        self
    }

    /// What the order comes to, or the error that says what's wrong with it. Subtotal is the
    /// lines' unit prices times their quantities, discount the lines' discounts, and total the
    /// subtotal less the discount, plus shipping. Tax, when there is one, is added here, beside
    /// shipping, with a tax per line, so a refund by lines refunds its tax.
    pub(crate) fn totals(&self) -> Result<Totals, Error> {
        if let Some(id) = &self.customer_id
            && (id.is_empty() || id.chars().count() > LONGEST_ID)
        {
            return Err(Error::invalid(
                "Your account can't place an order.",
                format!(
                    "NewOrder::new().customer({id:?}) can't place an order: give a customer id of 1 to {LONGEST_ID} characters"
                ),
            ));
        }
        if let Some(email) = &self.email
            && !is_email(email)
        {
            return Err(Error::invalid(
                "That email address isn't valid.",
                format!(
                    "NewOrder::new().email({email:?}) isn't an email address: give one with an @, of {LONGEST_TEXT} characters at most"
                ),
            ));
        }
        let Some(first) = self.lines.first() else {
            return Err(Error::invalid(
                "An order needs at least one item.",
                "Order::place(..) has no lines: add one with .line(NewLine::new(title, price))",
            ));
        };
        if self.lines.len() > MOST_LINES {
            return Err(Error::invalid(
                "An order can't have that many items.",
                format!(
                    "Order::place(..) has {} lines: give {MOST_LINES} at most",
                    self.lines.len()
                ),
            ));
        }
        let zero = Money::zero(first.unit_price.currency)?;
        let mut totals = Totals {
            subtotal: zero,
            discount: zero,
            shipping: zero,
            total: zero,
            lines: Vec::with_capacity(self.lines.len()),
        };
        for line in &self.lines {
            let (subtotal, discount) = line.check()?;
            totals.subtotal = totals.subtotal.add(subtotal)?;
            totals.discount = totals.discount.add(discount)?;
            totals.lines.push(subtotal.subtract(discount)?);
        }
        if let Some(method) = &self.shipping {
            if method.price.is_negative() {
                return Err(Error::invalid(
                    "Shipping can't cost less than nothing.",
                    format!(
                        "ShippingMethod::new({:?}, {}) has a negative price: give zero or more",
                        method.service, method.price
                    ),
                ));
            }
            totals.shipping = method.price;
        }
        totals.total = totals
            .subtotal
            .subtract(totals.discount)?
            .add(totals.shipping)?;
        Ok(totals)
    }
}

/// One line of a [`NewOrder`]: what was bought, at what price, and how many. The order keeps it
/// as it is, so the order doesn't change when the catalogue does.
///
/// ```
/// use laravel_orders::prelude::*;
///
/// let shirt = NewLine::new("Shirt", Money::of("19.00", "USD")?)
///     .quantity(2)
///     .sku("SHIRT-M")
///     .buyable("products", 7)
///     .option("size", "M");
/// # Ok::<(), laravel_currency::Error>(())
/// ```
#[derive(Clone, Debug)]
#[must_use]
pub struct NewLine {
    pub(crate) title: String,
    pub(crate) unit_price: Money,
    pub(crate) quantity: i64,
    pub(crate) sku: Option<String>,
    pub(crate) buyable: Option<(String, String)>,
    pub(crate) options: BTreeMap<String, String>,
    pub(crate) discount: Option<Money>,
}

impl NewLine {
    /// One of `title` at `unit_price`: a title of 1 to 255 characters, and a price of zero or
    /// more.
    ///
    /// ```
    /// use laravel_orders::prelude::*;
    ///
    /// let mug = NewLine::new("Mug", Money::of("8.50", "USD")?);
    /// # Ok::<(), laravel_currency::Error>(())
    /// ```
    pub fn new(title: impl Into<String>, unit_price: Money) -> Self {
        Self {
            title: title.into(),
            unit_price,
            quantity: 1,
            sku: None,
            buyable: None,
            options: BTreeMap::new(),
            discount: None,
        }
    }

    /// How many: 1 to 1,000,000,000, and 1 if it isn't given.
    ///
    /// ```
    /// use laravel_orders::prelude::*;
    ///
    /// let mugs = NewLine::new("Mug", Money::of("8.50", "USD")?).quantity(4);
    /// # Ok::<(), laravel_currency::Error>(())
    /// ```
    pub const fn quantity(mut self, quantity: i64) -> Self {
        self.quantity = quantity;
        self
    }

    /// Its SKU, up to 255 characters.
    ///
    /// ```
    /// use laravel_orders::prelude::*;
    ///
    /// let mug = NewLine::new("Mug", Money::of("8.50", "USD")?).sku("MUG-WHITE");
    /// # Ok::<(), laravel_currency::Error>(())
    /// ```
    pub fn sku(mut self, sku: impl Into<String>) -> Self {
        self.sku = Some(sku.into());
        self
    }

    /// What it was in the catalogue: its kind, such as `"products"`, and its id among them, each
    /// 1 to 64 characters. With `inventory`, a kind of `"inventory_variants"` is a variant whose
    /// stock a refund with `.restock()` puts back.
    ///
    /// ```
    /// use laravel_orders::prelude::*;
    ///
    /// let mug = NewLine::new("Mug", Money::of("8.50", "USD")?).buyable("products", 7);
    /// # Ok::<(), laravel_currency::Error>(())
    /// ```
    pub fn buyable(mut self, kind: impl Into<String>, id: impl Display) -> Self {
        self.buyable = Some((kind.into(), id.to_string()));
        self
    }

    /// An option the customer chose, such as a size: up to 20, each name 1 to 255 characters
    /// and each value up to 255.
    ///
    /// ```
    /// use laravel_orders::prelude::*;
    ///
    /// let shirt = NewLine::new("Shirt", Money::of("19.00", "USD")?).option("size", "M").option("colour", "red");
    /// # Ok::<(), laravel_currency::Error>(())
    /// ```
    pub fn option(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.options.insert(name.into(), value.into());
        self
    }

    /// What came off the line, from a code or the app's own: zero or more, up to its subtotal.
    ///
    /// ```
    /// use laravel_orders::prelude::*;
    ///
    /// let shirts = NewLine::new("Shirt", Money::of("19.00", "USD")?)
    ///     .quantity(2)
    ///     .discount(Money::of("3.80", "USD")?);
    /// # Ok::<(), laravel_currency::Error>(())
    /// ```
    pub const fn discount(mut self, discount: Money) -> Self {
        self.discount = Some(discount);
        self
    }

    /// Its subtotal and discount, or the error that says what's wrong with it.
    pub(crate) fn check(&self) -> Result<(Money, Money), Error> {
        let Self {
            title,
            unit_price,
            quantity,
            ..
        } = self;
        let characters = title.chars().count();
        if !(1..=LONGEST_TEXT).contains(&characters) {
            return Err(Error::invalid(
                "An item's name must be 1 to 255 characters.",
                format!(
                    "NewLine::new(title, {unit_price}) has a title of {characters} characters: give 1 to {LONGEST_TEXT}"
                ),
            ));
        }
        let call = format!("NewLine::new({title:?}, {unit_price})");
        if unit_price.is_negative() {
            return Err(Error::invalid(
                "An item's price can't be negative.",
                format!("{call} has a negative price: give zero or more"),
            ));
        }
        if *quantity < 1 {
            return Err(Error::invalid(
                "A quantity must be at least 1.",
                format!("{call}.quantity({quantity}) orders nothing: give 1 or more"),
            ));
        }
        if *quantity > MOST_UNITS {
            return Err(Error::invalid(
                "A quantity can't be over 1,000,000,000.",
                format!("{call}.quantity({quantity}) is too many: give 1,000,000,000 at most"),
            ));
        }
        let long = |text: &str, most: usize| text.is_empty() || text.chars().count() > most;
        if self
            .sku
            .as_deref()
            .is_some_and(|sku| sku.chars().count() > LONGEST_TEXT)
            || self
                .buyable
                .as_ref()
                .is_some_and(|(kind, id)| long(kind, LONGEST_ID) || long(id, LONGEST_ID))
        {
            return Err(Error::invalid(
                "That item can't be ordered.",
                format!(
                    "{call} has a SKU over {LONGEST_TEXT} characters, or a buyable kind or id that isn't 1 to {LONGEST_ID}: give shorter ones"
                ),
            ));
        }
        if self.options.len() > MOST_OPTIONS {
            return Err(Error::invalid(
                "An item can't have that many options.",
                format!(
                    "{call} has {} options: give {MOST_OPTIONS} at most",
                    self.options.len()
                ),
            ));
        }
        if self
            .options
            .iter()
            .any(|(name, value)| long(name, LONGEST_TEXT) || value.chars().count() > LONGEST_TEXT)
        {
            return Err(Error::invalid(
                "An option can't be that long.",
                format!(
                    "{call} has an option that's too long: give each name 1 to {LONGEST_TEXT} characters, and each value up to {LONGEST_TEXT}"
                ),
            ));
        }
        let subtotal = unit_price.times(*quantity)?;
        let discount = self
            .discount
            .map_or_else(|| Money::zero(unit_price.currency), Ok)?;
        if discount.is_negative() {
            return Err(Error::invalid(
                "A discount can't be negative.",
                format!("{call}.discount({discount}) is negative: give zero or more"),
            ));
        }
        if discount.greater_than(subtotal)? {
            return Err(Error::invalid(
                "A discount can't be more than the item costs.",
                format!(
                    "{call}.discount({discount}) is more than the line's {subtotal}: give {subtotal} at most"
                ),
            ));
        }
        Ok((subtotal, discount))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::usd;

    fn shirt() -> NewLine {
        NewLine::new("Shirt", usd("19.00"))
    }

    #[test]
    fn adds_up_the_lines_their_discounts_and_shipping() {
        let totals = NewOrder::new()
            .line(shirt().quantity(2).discount(usd("3.80")))
            .line(NewLine::new("Mug", usd("8.50")))
            .shipping(ShippingMethod::new("Standard", usd("4.00")))
            .totals()
            .unwrap();
        assert_eq!(
            totals,
            Totals {
                subtotal: usd("46.50"),
                discount: usd("3.80"),
                shipping: usd("4.00"),
                total: usd("46.70"),
                lines: vec![usd("34.20"), usd("8.50")],
            }
        );
        assert_eq!(
            NewOrder::new().line(shirt()).totals().unwrap().shipping,
            usd("0.00")
        );
    }

    #[test]
    fn refuses_an_order_it_cant_place() {
        let refused = |order: NewOrder| order.totals().unwrap_err();
        assert_eq!(
            refused(NewOrder::new()).message(),
            "An order needs at least one item."
        );
        let many = (0..=MOST_LINES).fold(NewOrder::new(), |order, _| order.line(shirt()));
        assert_eq!(
            refused(many).message(),
            "An order can't have that many items."
        );
        let nobody = "Your account can't place an order.";
        assert_eq!(
            refused(NewOrder::new().customer("").line(shirt())).message(),
            nobody
        );
        assert_eq!(
            refused(NewOrder::new().customer("x".repeat(65)).line(shirt())).message(),
            nobody
        );
        assert_eq!(
            refused(NewOrder::new().email("ada").line(shirt())).message(),
            "That email address isn't valid."
        );
        assert!(
            NewOrder::new()
                .customer("x".repeat(64))
                .email("ada@example.com")
                .line(shirt())
                .totals()
                .is_ok()
        );

        let euros = Money::of("5.00", "EUR").unwrap();
        assert!(matches!(
            refused(
                NewOrder::new()
                    .line(shirt())
                    .line(NewLine::new("Mug", euros))
            ),
            Error::Money(laravel_currency::Error::CurrencyMismatch { .. })
        ));
        assert!(matches!(
            refused(
                NewOrder::new()
                    .line(shirt())
                    .shipping(ShippingMethod::new("Express", euros))
            ),
            Error::Money(laravel_currency::Error::CurrencyMismatch { .. })
        ));
        assert_eq!(
            refused(
                NewOrder::new()
                    .line(shirt())
                    .shipping(ShippingMethod::new("Express", usd("-1.00")))
            )
            .message(),
            "Shipping can't cost less than nothing."
        );
    }

    #[test]
    fn refuses_a_line_it_cant_keep() {
        let refused = |line: NewLine| line.check().unwrap_err().message();
        assert_eq!(
            refused(NewLine::new("", usd("1.00"))),
            "An item's name must be 1 to 255 characters."
        );
        assert!(NewLine::new("x".repeat(255), usd("1.00")).check().is_ok());
        assert!(NewLine::new("x".repeat(256), usd("1.00")).check().is_err());
        assert_eq!(
            refused(NewLine::new("Shirt", usd("-1.00"))),
            "An item's price can't be negative."
        );
        assert!(NewLine::new("Gift", usd("0.00")).check().is_ok());
        assert_eq!(
            refused(shirt().quantity(0)),
            "A quantity must be at least 1."
        );
        assert_eq!(
            shirt()
                .quantity(MOST_UNITS + 1)
                .check()
                .unwrap_err()
                .to_string(),
            "NewLine::new(\"Shirt\", 19.00 USD).quantity(1000000001) is too many: give 1,000,000,000 at most"
        );
        assert!(
            NewLine::new("Pin", usd("0.01"))
                .quantity(MOST_UNITS)
                .check()
                .is_ok()
        );
        assert_eq!(
            refused(shirt().sku("x".repeat(256))),
            "That item can't be ordered."
        );
        assert_eq!(
            refused(shirt().buyable("", 7)),
            "That item can't be ordered."
        );
        assert_eq!(
            refused(shirt().buyable("products", "x".repeat(65))),
            "That item can't be ordered."
        );

        let options = (0..=MOST_OPTIONS).fold(shirt(), |line, n| line.option(format!("o{n}"), "M"));
        assert_eq!(refused(options), "An item can't have that many options.");
        assert_eq!(
            refused(shirt().option("", "M")),
            "An option can't be that long."
        );
        assert_eq!(
            refused(shirt().option("size", "x".repeat(256))),
            "An option can't be that long."
        );
        assert!(shirt().option("note", "").check().is_ok());

        assert_eq!(
            refused(shirt().discount(usd("-1.00"))),
            "A discount can't be negative."
        );
        assert_eq!(
            refused(shirt().quantity(2).discount(usd("38.01"))),
            "A discount can't be more than the item costs."
        );
        assert_eq!(
            shirt().quantity(2).discount(usd("38.00")).check().unwrap(),
            (usd("38.00"), usd("38.00")),
            "a line can be free"
        );
    }
}
