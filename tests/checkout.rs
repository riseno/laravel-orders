//! With `cart`: laravel-cart's checkout becomes an order, placed in the checkout's transaction,
//! once per cart, with the cart's holds, codes and shipping option taken over.

#![cfg(feature = "cart")]

mod common;

use common::{Cluster, cluster_of, usd};
use laravel_cart::{CartError, CartServiceProvider, Checkout, Item};
use laravel_orders::prelude::*;

type Cart = laravel_cart::Cart;

/// `n` servers with the package's and laravel-cart's providers, and each sibling's the features
/// turn on, shipping by the `fake` driver: Standard at 5.00 and Express at 15.00.
async fn shop(n: usize) -> Cluster {
    cluster_of(n, |app| {
        app.with_envs([
            ("SHIPPING_DRIVER", "fake"),
            ("SHIPPING_FALLBACK", "none"),
            ("SHIPPING_CACHE_MINUTES", "0"),
        ])
        .with_providers(|providers| {
            #[cfg(feature = "inventory")]
            providers.add(laravel_inventory::InventoryServiceProvider::new());
            #[cfg(feature = "discount")]
            providers.add(laravel_discount::DiscountServiceProvider::new());
            #[cfg(feature = "shipping")]
            providers.add(laravel_shipping_calculator::ShippingServiceProvider::new());
            providers.add(OrdersServiceProvider::new());
            providers.add(CartServiceProvider::new());
        })
    })
    .await
}

/// The order `cart`'s checkout places.
async fn check_out(cart: &mut Cart) -> laravel::Result<Order> {
    cart.checkout(async |checkout: Checkout| Order::place(checkout).await)
        .await
}

/// Whether `a` is `seconds` after `b`, give or take the seconds between the app's clock and the
/// database's.
#[cfg(any(feature = "inventory", feature = "discount"))]
fn about(a: laravel::time::Timestamp, b: laravel::time::Timestamp, seconds: i64) -> bool {
    (a.duration_since(b).as_secs() - seconds).abs() < 30
}

async fn orders() -> u64 {
    Order::query().count().await.unwrap()
}

#[tokio::test]
async fn an_order_from_a_checkout_has_the_carts_lines_totals_and_customer() {
    let cluster = shop(1).await;
    let shirt = Item::new("orders-from-shirt", "Shirt", usd("19.00"));
    let mug = Item::new("orders-from-mug", "Mug", usd("8.50"));
    cluster
        .on(0, async || {
            let mut cart = Cart::for_user(42).await.unwrap();
            cart.add(&shirt, 2).options([("size", "M")]).await.unwrap();
            cart.add(&mug, 1).await.unwrap();

            let (order, checkout) = cart
                .checkout(async |checkout: Checkout| {
                    let order =
                        Order::place(NewOrder::from(checkout.clone()).email("ada@example.com"));
                    Ok((order.await?, checkout))
                })
                .await
                .unwrap();
            assert_eq!(order.cart_id, Some(cart.id));
            assert_eq!(order.customer_id.as_deref(), Some("42"));
            assert_eq!(order.email.as_deref(), Some("ada@example.com"));
            assert_eq!(order.number, "#1001");
            assert_eq!(order.lines.len(), 2);
            for (line, theirs) in order.lines.iter().zip(&checkout.cart.lines) {
                assert_eq!(
                    (
                        &line.title,
                        line.sku.as_deref(),
                        &line.options.0,
                        line.unit_price,
                        line.quantity
                    ),
                    (
                        &theirs.title,
                        Some(theirs.sku.as_str()),
                        &theirs.options.0,
                        theirs.unit_price,
                        theirs.quantity
                    )
                );
                assert_eq!(
                    (line.buyable_type.as_deref(), line.buyable_id.as_deref()),
                    (
                        Some(theirs.buyable_type.as_str()),
                        Some(theirs.buyable_id.as_str())
                    )
                );
            }
            assert_eq!(order.lines[0].options.0["size"], "M");
            let totals = &checkout.totals;
            assert_eq!(
                (order.subtotal, order.discount, order.total),
                (totals.subtotal, totals.discount, totals.total)
            );
            assert_eq!((order.subtotal, order.total), (usd("46.50"), usd("46.50")));

            assert!(cart.checked_out_at.is_some(), "the cart is closed");
            let next = Cart::for_user(42).await.unwrap();
            assert!(next.id != cart.id && next.is_empty());
        })
        .await;
}

#[tokio::test]
async fn an_order_from_a_checkout_takes_the_users_email_unless_its_given_one() {
    let cluster = shop(1).await;
    let shirt = Item::new("emailed-shirt", "Shirt", usd("19.00"));
    cluster
        .on(0, async || {
            let order_for = async |user: i64, email: Option<&str>| {
                let mut cart = Cart::for_user(user).await.unwrap();
                cart.add(&shirt, 1).await.unwrap();
                cart.checkout(async |checkout: Checkout| {
                    let order = NewOrder::from(checkout);
                    Order::place(match email {
                        Some(email) => order.email(email),
                        None => order,
                    })
                    .await
                })
                .await
                .unwrap()
            };
            // No users table: no email, and the checkout goes on.
            assert_eq!(order_for(42, None).await.email, None);

            laravel::db::default_connection()
                .unwrap()
                .schema()
                .create("users", |table| {
                    table.id();
                    table.string("email");
                })
                .await
                .unwrap();
            laravel::db::table("users")
                .insert(laravel::db::values! { id: 7, email: "grace@example.com" })
                .await
                .unwrap();
            assert_eq!(
                order_for(7, None).await.email.as_deref(),
                Some("grace@example.com")
            );
            let given = order_for(7, Some("ada@example.com")).await;
            assert_eq!(
                given.email.as_deref(),
                Some("ada@example.com"),
                "the order's wins"
            );
            assert_eq!(order_for(8, None).await.email, None, "no user 8");
        })
        .await;
}

#[tokio::test]
async fn an_error_after_placing_rolls_back_the_order_and_leaves_the_cart_open() {
    let cluster = shop(1).await;
    let shirt = Item::new("declined-shirt", "Shirt", usd("19.00"));
    cluster
        .on(0, async || {
            let mut cart = Cart::for_user(42).await.unwrap();
            cart.add(&shirt, 2).await.unwrap();

            let declined = cart
                .checkout(async |checkout: Checkout| -> laravel::Result<()> {
                    Order::place(checkout).await?;
                    Err(laravel::Error::msg("the card was declined"))
                })
                .await
                .unwrap_err();
            assert_eq!(declined.to_string(), "the card was declined");
            assert_eq!(orders().await, 0, "no order");
            assert!(cart.checked_out_at.is_none(), "the cart is open");
            let saved = Cart::for_user(42).await.unwrap();
            assert_eq!((saved.id, saved.count()), (cart.id, 2));

            let order = check_out(&mut cart).await.unwrap();
            assert_eq!(order.number, "#1001", "the number came back");
        })
        .await;
}

#[tokio::test]
async fn two_servers_checking_out_one_cart_place_one_order() {
    let cluster = shop(2).await;
    let shirt = Item::new("raced-shirt", "Shirt", usd("19.00"));
    let cart = cluster
        .on(0, async || {
            let mut cart = Cart::for_user(42).await.unwrap();
            cart.add(&shirt, 1).await.unwrap();
            cart
        })
        .await;

    let results = cluster
        .race(4, |_| {
            let mut cart = cart.clone();
            Box::pin(async move { check_out(&mut cart).await })
        })
        .await;
    let (mut placed, refused): (Vec<_>, Vec<_>) = results.into_iter().partition(Result::is_ok);
    assert_eq!(placed.len(), 1, "one order");
    let placed = placed.pop().unwrap().unwrap();
    for refused in refused {
        let refused = refused.unwrap_err();
        assert!(refused.is_closed(), "{refused}");
    }
    cluster
        .on(1, async || {
            assert_eq!(orders().await, 1);
            // What a refused request answers with.
            let found = Order::for_cart(&cart).await.unwrap().unwrap();
            assert_eq!((found.id, found.lines.len()), (placed.id, 1));
            let next = Cart::for_user(42).await.unwrap();
            assert!(Order::for_cart(&next).await.unwrap().is_none(), "it's open");
        })
        .await;
}

#[tokio::test]
async fn a_second_order_from_one_checkout_is_refused_and_the_first_stands() {
    let cluster = shop(1).await;
    let shirt = Item::new("twice-shirt", "Shirt", usd("19.00"));
    cluster
        .on(0, async || {
            let mut cart = Cart::for_user(42).await.unwrap();
            cart.add(&shirt, 1).await.unwrap();

            let (first, refused) = cart
                .checkout(async |checkout: Checkout| {
                    let first = Order::place(checkout.clone()).await?;
                    let refused = Order::place(checkout).await.unwrap_err();
                    Ok((first, refused))
                })
                .await
                .unwrap();
            assert!(refused.is_invalid_argument(), "{refused}");
            let refused = common::error(&refused);
            assert_eq!(refused.message(), "This cart has already been ordered.");
            assert!(refused.to_string().contains("place it once per checkout"));

            assert_eq!(orders().await, 1);
            let found = Order::find_for(42, first.id).await.unwrap();
            assert_eq!((found.number.as_str(), found.lines.len()), ("#1001", 1));
            assert!(cart.checked_out_at.is_some());
        })
        .await;
}

#[cfg(feature = "discount")]
#[tokio::test]
async fn the_discount_on_the_lines_adds_up_to_the_checkouts_and_its_codes_are_reserved() {
    use laravel_discount::{Discount, RedeemsDiscounts, RedemptionStatus};

    let cluster = shop(1).await;
    let shirt = Item::new("spread-shirt", "Shirt", usd("19.00"));
    let mug = Item::new("spread-mug", "Mug", usd("8.50"));
    let card = Item::new("spread-card", "Card", usd("3.00"));
    cluster
        .on(0, async || {
            let ten = Discount::code("TENOFF").amount(usd("10.00")).await.unwrap();
            let mut cart = Cart::for_user(42).await.unwrap();
            cart.add(&shirt, 1).await.unwrap();
            cart.add(&mug, 2).await.unwrap();
            cart.add(&card, 1).await.unwrap();
            cart.apply_code("tenoff").await.unwrap();

            let (order, checkout) = cart
                .checkout(async |checkout: Checkout| {
                    Ok((Order::place(checkout.clone()).await?, checkout))
                })
                .await
                .unwrap();
            let spread: Vec<_> = order.lines.iter().map(|line| line.discount).collect();
            let theirs: Vec<_> = checkout
                .pricing
                .lines
                .iter()
                .map(|line| line.discount)
                .collect();
            assert_eq!(spread, theirs, "each line has what the code took off it");
            assert_eq!(
                spread.iter().filter(|discount| !discount.is_zero()).count(),
                3
            );
            assert_eq!(Money::sum(&spread).unwrap(), usd("10.00"));
            assert_eq!(
                (order.discount, order.total),
                (checkout.totals.discount, checkout.totals.total)
            );
            assert_eq!(order.total, usd("29.00"));

            let reserved = order.redemptions().get().await.unwrap();
            assert_eq!(reserved.len(), 1);
            assert_eq!(
                (
                    reserved[0].code.as_deref(),
                    reserved[0].status,
                    reserved[0].amount
                ),
                (Some("TENOFF"), RedemptionStatus::Reserved, usd("10.00"))
            );
            assert!(about(reserved[0].expires_at, order.expires_at.unwrap(), 60));
            laravel_discount::testing::assert_uses(&ten, 1).await;
        })
        .await;
}

#[cfg(feature = "inventory")]
#[tokio::test]
async fn holds_move_to_the_order_and_expire_with_it() {
    use laravel_inventory::HoldsStock;
    use laravel_inventory::testing::{assert_held, variant};

    let cluster = shop(1).await;
    cluster
        .on(0, async || {
            let shirt = variant(10).await;
            let mut cart = Cart::for_user(42).await.unwrap();
            cart.add(&shirt, 3).await.unwrap();

            let order = check_out(&mut cart).await.unwrap();
            assert_eq!(
                cart.holds().count().await.unwrap(),
                0,
                "none left on the cart"
            );
            let holds = order.holds().get().await.unwrap();
            assert_eq!(holds.len(), 1);
            assert_eq!((holds[0].variant_id, holds[0].quantity), (shirt.id, 3));
            assert!(about(holds[0].expires_at, order.expires_at.unwrap(), 60));
            assert_held(&shirt, 3).await;

            let mut cart = Cart::for_user(42).await.unwrap();
            cart.add(&shirt, 2).await.unwrap();
            let order = cart
                .checkout(async |checkout: Checkout| Order::place(checkout).never_expires().await)
                .await
                .unwrap();
            assert!(order.expires_at.is_none());
            let holds = order.holds().get().await.unwrap();
            assert!(about(
                holds[0].expires_at,
                order.created_at,
                30 * 24 * 60 * 60
            ));
            assert_held(&shirt, 5).await;
        })
        .await;
}

#[cfg(feature = "shipping")]
mod shipping {
    use laravel_shipping_calculator::{Address, Shipping, ShippingOption};

    use super::*;

    #[tokio::test]
    async fn the_option_is_confirmed_and_kept() {
        let cluster = shop(1).await;
        let shirt = Item::new("shipped-shirt", "Shirt", usd("19.00")).weight_grams(200);
        cluster
            .on(0, async || {
                let mut cart = Cart::for_user(42).await.unwrap();
                cart.add(&shirt, 2).await.unwrap();
                cart.ship_to(Address::new("gb").name("Ada Lovelace").city("London"))
                    .await
                    .unwrap();
                let express = cart.shipping_options().await.unwrap().options[1].clone();
                cart.choose_shipping(&express.id).await.unwrap();

                let order = check_out(&mut cart).await.unwrap();
                assert_eq!(
                    order.shipping_method.map(|method| method.0),
                    Some(ShippingMethod::new("Express", usd("15.00")).carrier("Fake"))
                );
                assert_eq!(
                    order.shipping_address.map(|address| address.0),
                    Some(
                        laravel_orders::Address::new("GB")
                            .name("Ada Lovelace")
                            .city("London")
                    )
                );
                assert_eq!((order.shipping, order.total), (usd("15.00"), usd("53.00")));
            })
            .await;
    }

    #[tokio::test]
    async fn an_option_repriced_by_the_time_the_order_confirms_it_rolls_the_checkout_back() {
        let cluster = shop(1).await;
        let shirt = Item::new("repriced-shirt", "Shirt", usd("19.00")).weight_grams(200);
        cluster
            .on(0, async || {
                let mut cart = Cart::for_user(42).await.unwrap();
                cart.add(&shirt, 1).await.unwrap();
                cart.ship_to(Address::new("GB")).await.unwrap();
                let express = cart.shipping_options().await.unwrap().options[1].clone();
                cart.choose_shipping(&express.id).await.unwrap();

                let refused = cart
                    .checkout(async |checkout: Checkout| {
                        // Between the cart's quote and the order's confirmation.
                        Shipping::fake().await.respond(
                            "fake",
                            [ShippingOption::new("Express", usd("16.00")).carrier("Fake")],
                        );
                        Order::place(checkout).await
                    })
                    .await
                    .unwrap_err();
                let Some(laravel_shipping_calculator::Error::PriceChanged { was, now, .. }) =
                    refused.downcast_ref()
                else {
                    panic!("not PriceChanged: {refused}");
                };
                assert_eq!((*was, *now), (usd("15.00"), usd("16.00")));
                assert_eq!(orders().await, 0, "no order");
                assert!(cart.checked_out_at.is_none(), "the cart is open");
            })
            .await;
    }
}
