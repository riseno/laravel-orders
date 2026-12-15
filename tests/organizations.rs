//! With laravel-organization's guard on, as an app with its `OrganizationServiceProvider` has it:
//! each shop has orders of its own, numbered from its own start.

#![cfg(feature = "organization")]

mod common;

use common::{cluster_of, organization, usd};
use laravel::auth::{Authenticatable, RememberToken};
use laravel::hash::PasswordHash;
use laravel::model::model;
use laravel_orders::prelude::*;
use laravel_organization::OrganizationServiceProvider;
use laravel_organization::prelude::*;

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
async fn each_shop_numbers_its_own_orders() {
    let (bow, leith) = (organization(1, "Bow"), organization(2, "Leith"));
    let cluster = cluster_of(1, |app| {
        app.with_env("ORGANIZATION_PROJECTS", "false")
            .with_providers(|providers| {
                providers.add(OrganizationServiceProvider::<User>::new());
                providers.add(OrdersServiceProvider::new());
            })
    })
    .await;
    cluster
        .on(0, async || {
            let place = || Order::place(NewOrder::new().line(NewLine::new("Shirt", usd("19.00"))));
            let bows = bow.execute(place).await.unwrap();
            let leiths = leith.execute(place).await.unwrap();
            assert_eq!((bows.organization_id, bows.number.as_str()), (1, "#1001"));
            assert_eq!(
                (leiths.organization_id, leiths.number.as_str()),
                (2, "#1001")
            );
            assert!(leiths.lines.iter().all(|line| line.organization_id == 2));
            assert_eq!(bow.execute(place).await.unwrap().number, "#1002");

            let history = leith.execute(|| bows.history()).await.unwrap();
            assert!(
                history.is_empty(),
                "another shop's order has no history here"
            );
            let history = bow.execute(|| bows.history()).await.unwrap();
            assert_eq!(history.len(), 1);
            assert_eq!(history[0].organization_id, 1);
        })
        .await;
}
