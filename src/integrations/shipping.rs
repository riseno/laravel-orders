//! laravel-shipping-calculator's option as an order's shipping: the cart's address and the option
//! the customer chose, confirmed with its provider when the order is placed.

use laravel_shipping_calculator::{Shipping, ShippingOption};

use crate::{Address, NewOrder, ShippingMethod};

/// laravel-shipping-calculator's address as an order's: they have the same fields.
pub(crate) fn address(address: &laravel_shipping_calculator::Address) -> Address {
    let laravel_shipping_calculator::Address {
        country,
        name,
        company,
        line1,
        line2,
        city,
        region,
        postcode,
        phone,
        email,
        ..
    } = address.clone();
    Address {
        country,
        name,
        company,
        line1,
        line2,
        city,
        region,
        postcode,
        phone,
        email,
    }
}

/// The option as an order keeps it: its service, carrier and price.
pub(crate) fn method(option: ShippingOption) -> ShippingMethod {
    let method = ShippingMethod::new(option.service, option.price);
    match option.carrier {
        Some(carrier) => method.carrier(carrier),
        None => method,
    }
}

/// Asks the provider for the option `order`'s checkout chose, as it prices it now, and keeps
/// that as the order's shipping. It's laravel-shipping-calculator's error when the price moved or
/// the option's gone, which rolls the checkout back.
pub(crate) async fn confirm(mut order: NewOrder) -> laravel::Result<NewOrder> {
    if let Some(checkout) = &order.checkout
        && let (Some(shipment), Some(option)) = (&checkout.shipment, &checkout.shipping)
    {
        order.shipping = Some(method(Shipping::confirm(shipment, option).await?));
    }
    Ok(order)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_keeps_every_field() {
        let theirs = laravel_shipping_calculator::Address::new("gb")
            .name("Ada Lovelace")
            .company("Analytical Engines")
            .line1("12 St James's Square")
            .line2("Flat 2")
            .city("London")
            .region("LND")
            .postcode("SW1Y 4JH")
            .phone("+44 20 7946 0000")
            .email("ada@example.com");
        assert_eq!(
            address(&theirs),
            Address::new("GB")
                .name("Ada Lovelace")
                .company("Analytical Engines")
                .line1("12 St James's Square")
                .line2("Flat 2")
                .city("London")
                .region("LND")
                .postcode("SW1Y 4JH")
                .phone("+44 20 7946 0000")
                .email("ada@example.com")
        );
    }
}
