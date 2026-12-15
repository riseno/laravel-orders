//! Finding an order for a customer, by its number, and the policy that lets a customer see their
//! own: anyone else's is not found, never forbidden.

mod common;

use common::{cluster, error, usd};
use laravel::auth::{Authenticatable, Authorizable};
use laravel::hash::PasswordHash;
use laravel_orders::OrderPolicy;
use laravel_orders::prelude::*;

/// A signed-in customer, as an app's user model would be.
#[derive(Clone)]
struct Customer(i64);

impl Authenticatable for Customer {
    type Id = i64;

    fn auth_id(&self) -> i64 {
        self.0
    }

    fn auth_password(&self) -> Option<&PasswordHash> {
        None
    }

    fn remember_token(&self) -> Option<&str> {
        None
    }
}

/// Customer `customer`'s order of a shirt and a mug.
async fn place(customer: i64) -> Order {
    Order::place(
        NewOrder::new()
            .customer(customer)
            .line(NewLine::new("Shirt", usd("19.00")))
            .line(NewLine::new("Mug", usd("8.50"))),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn a_customer_finds_their_own_order_and_no_one_elses() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let (ours, theirs) = (place(42).await, place(7).await);

            let found = Order::find_for(42, ours.id).await.unwrap();
            assert_eq!(found.id, ours.id);
            let titles: Vec<_> = found.lines.iter().map(|line| line.title.as_str()).collect();
            assert_eq!(titles, ["Shirt", "Mug"]);
            let refused = Order::find_for(42, theirs.id).await.unwrap_err();
            assert!(refused.is_order_not_found(), "{refused}");
            assert_eq!(refused.status().as_u16(), 404);
            assert!(
                Order::find_for(42, 0)
                    .await
                    .unwrap_err()
                    .is_order_not_found()
            );
        })
        .await;
}

#[tokio::test]
async fn an_order_is_found_by_its_number() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let (first, second) = (place(42).await, place(7).await);

            let found = Order::find_by_number("#1002").await.unwrap();
            assert_eq!((found.id, found.lines.len()), (second.id, 2));
            assert_eq!(Order::find_by_number("#1001").await.unwrap().id, first.id);
            let missing = Order::find_by_number("#1003").await.unwrap_err();
            assert!(matches!(error(&missing), Error::NotFound), "{missing}");
            assert!(
                Order::find_by_number("1001")
                    .await
                    .unwrap_err()
                    .is_order_not_found()
            );
        })
        .await;
}

#[tokio::test]
async fn the_policy_lets_a_customer_see_their_own_order_and_answers_404_for_anyone_elses() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let order = place(42).await;
            let (owner, other) = (Customer(42), Customer(7));

            owner.authorize(OrderPolicy::view, &order).await.unwrap();
            assert!(owner.can(OrderPolicy::view, &order).await.unwrap());
            let refused = other
                .authorize(OrderPolicy::view, &order)
                .await
                .unwrap_err();
            assert_eq!(refused.status().as_u16(), 404);
            assert!(!other.can(OrderPolicy::view, &order).await.unwrap());

            let guests = Order::place(NewOrder::new().line(NewLine::new("Mug", usd("8.50"))))
                .await
                .unwrap();
            assert!(
                !owner.can(OrderPolicy::view, &guests).await.unwrap(),
                "a guest's order is no customer's"
            );
        })
        .await;
}

#[cfg(feature = "organization")]
mod organizations {
    use laravel::auth::{Authenticatable, RememberToken};
    use laravel::hash::PasswordHash;
    use laravel::model::model;
    use laravel_orders::prelude::*;
    use laravel_organization::OrganizationServiceProvider;
    use laravel_organization::prelude::*;

    use super::{common, place};

    #[model]
    #[derive(Authenticatable)]
    pub struct User {
        pub id: i64,
        pub email: String,
        #[serde(skip)]
        pub password: PasswordHash,
        #[serde(skip)]
        pub remember_token: Option<RememberToken>,
    }

    impl HasOrganizations for User {}

    #[tokio::test]
    async fn another_shops_order_is_not_found() {
        let (bow, leith) = (
            common::organization(1, "Bow"),
            common::organization(2, "Leith"),
        );
        let cluster = common::cluster_of(1, |app| {
            app.with_env("ORGANIZATION_PROJECTS", "false")
                .with_providers(|providers| {
                    providers.add(OrganizationServiceProvider::<User>::new());
                    providers.add(OrdersServiceProvider::new());
                })
        })
        .await;
        cluster
            .on(0, async || {
                let bows = bow.execute(|| async { Ok(place(42).await) }).await.unwrap();
                let leiths = leith
                    .execute(|| async { Ok(place(42).await) })
                    .await
                    .unwrap();
                assert_eq!(
                    (bows.number.as_str(), leiths.number.as_str()),
                    ("#1001", "#1001")
                );

                let refused = leith
                    .execute(|| Order::find_for(42, bows.id))
                    .await
                    .unwrap_err();
                assert!(refused.is_order_not_found(), "{refused}");
                let found = bow.execute(|| Order::find_for(42, bows.id)).await.unwrap();
                assert_eq!(found.id, bows.id);
                let found = leith
                    .execute(|| Order::find_by_number("#1001"))
                    .await
                    .unwrap();
                assert_eq!(found.id, leiths.id, "the shop's own #1001");
                assert_eq!(found.lines.len(), 2);
            })
            .await;
    }
}
