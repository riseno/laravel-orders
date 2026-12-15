use laravel_currency::Money;
use serde::{Deserialize, Serialize};

/// Where an order goes, or who's billed: the fields of laravel-shipping-calculator's `Address`,
/// kept on the order as JSON so it reads as it was when it was placed.
///
/// ```
/// use laravel_orders::Address;
///
/// let home = Address::new("gb").name("Ada Lovelace").line1("12 St James's Square").city("London").postcode("SW1Y 4JH");
/// assert_eq!(home.country, "GB");
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Address {
    /// The ISO 3166-1 alpha-2 code, such as `GB`.
    pub country: String,
    pub name: Option<String>,
    pub company: Option<String>,
    pub line1: Option<String>,
    pub line2: Option<String>,
    pub city: Option<String>,
    /// The state, county or province.
    pub region: Option<String>,
    pub postcode: Option<String>,
    pub phone: Option<String>,
    pub email: Option<String>,
}

/// A setter of each of the address's optional fields, with its doc and example.
macro_rules! setters {
    ($($field:ident => $example:literal,)*) => {
        $(
            #[doc = concat!("The address with its `", stringify!($field), "`.")]
            ///
            /// ```
            /// use laravel_orders::Address;
            ///
            #[doc = concat!("let address = Address::new(\"GB\").", stringify!($field), "(\"", $example, "\");")]
            #[doc = concat!("assert_eq!(address.", stringify!($field), ".as_deref(), Some(\"", $example, "\"));")]
            /// ```
            #[must_use]
            pub fn $field(mut self, $field: impl Into<String>) -> Self {
                self.$field = Some($field.into());
                self
            }
        )*
    };
}

impl Address {
    /// An address in `country`, an ISO 3166-1 alpha-2 code, trimmed and upper-cased.
    ///
    /// ```
    /// use laravel_orders::Address;
    ///
    /// assert_eq!(Address::new(" us ").country, "US");
    /// ```
    #[must_use]
    pub fn new(country: impl AsRef<str>) -> Self {
        Self {
            country: country.as_ref().trim().to_uppercase(),
            ..Self::default()
        }
    }

    setters! {
        name => "Ada Lovelace",
        company => "Analytical Engines Ltd",
        line1 => "12 St James's Square",
        line2 => "Flat 2",
        city => "London",
        region => "Greater London",
        postcode => "SW1Y 4JH",
        phone => "+44 20 7946 0000",
        email => "ada@example.com",
    }
}

/// How an order ships: the service the customer chose, its carrier, and its price, which is the
/// order's shipping.
///
/// ```
/// use laravel_orders::prelude::*;
///
/// let express = ShippingMethod::new("Express", Money::of("9.50", "USD")?).carrier("UPS");
/// assert_eq!(express.carrier.as_deref(), Some("UPS"));
/// # Ok::<(), laravel_currency::Error>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ShippingMethod {
    /// What the customer saw, such as `Express`.
    pub service: String,
    pub carrier: Option<String>,
    /// In the order's currency.
    pub price: Money,
}

impl ShippingMethod {
    /// The `service` the customer chose, at `price`.
    ///
    /// ```
    /// use laravel_orders::prelude::*;
    ///
    /// let standard = ShippingMethod::new("Standard", Money::of("4.00", "USD")?);
    /// # Ok::<(), laravel_currency::Error>(())
    /// ```
    #[must_use]
    pub fn new(service: impl Into<String>, price: Money) -> Self {
        Self {
            service: service.into(),
            carrier: None,
            price,
        }
    }

    /// The method, carried by `carrier`.
    ///
    /// ```
    /// use laravel_orders::prelude::*;
    ///
    /// let express = ShippingMethod::new("Express", Money::of("9.50", "USD")?).carrier("UPS");
    /// # Ok::<(), laravel_currency::Error>(())
    /// ```
    #[must_use]
    pub fn carrier(mut self, carrier: impl Into<String>) -> Self {
        self.carrier = Some(carrier.into());
        self
    }
}
