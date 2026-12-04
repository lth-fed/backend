#![allow(unused_crate_dependencies, reason = "this is a test file")]
#![allow(special_module_name, reason = "test shennanigans")]
#![allow(
    clippy::indexing_slicing,
    reason = "a missing JSON field fails the assertion either way"
)]
#![cfg(test)]

use fed_auth_verifier::EXTERNAL_VALIDATION_USER_ID as USER;
use minilith::Context;
use serde_json::{Value, json};
use sqlx::PgPool;

mod lib;

/// The test user, with a name and language encrypted as the service stores them.
async fn insert_user(db: &PgPool, ctx: &Context) {
    sqlx::query("insert into users (id, name, language) values ($1, $2, $3)")
        .bind(USER)
        .bind(ctx.encrypt("Test Person"))
        .bind(ctx.encrypt("sv"))
        .execute(db)
        .await
        .unwrap();
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

#[sqlx::test]
async fn dietary_preferences_are_saved_encrypted_and_deleted(db: PgPool) -> color_eyre::Result<()> {
    let ctx = Context::new(Some(db.clone().into()), false).await?;
    insert_user(&db, &ctx).await;
    let app = lib::get_test_client(db.clone()).await?;
    let me = async || -> Value {
        let response = app
            .get("/v0/user")
            .header("authorization", format!("Bearer {USER}"))
            .send()
            .await;
        response.assert_status_is_ok();
        response.json().await.value().deserialize::<Value>()
    };

    // Never answered: the apps ask.
    assert_eq!(me().await["dietary_preferences"], Value::Null);

    let response = app
        .patch("/v0/user")
        .header("authorization", format!("Bearer {USER}"))
        .body_json(&json!({ "dietary_preferences": "  Vegetarian \n\n Nut allergy " }))
        .send()
        .await;
    response.assert_status_is_ok();
    assert_eq!(
        me().await["dietary_preferences"],
        json!("Vegetarian\nNut allergy")
    );
    let stored: Vec<u8> = sqlx::query_scalar("select dietary_preferences from users where id = $1")
        .bind(USER)
        .fetch_one(&db)
        .await?;
    assert!(!contains(&stored, "Vegetarian"), "stored in plain text");

    // Answered with none.
    app.patch("/v0/user")
        .header("authorization", format!("Bearer {USER}"))
        .body_json(&json!({ "dietary_preferences": "" }))
        .send()
        .await
        .assert_status_is_ok();
    assert_eq!(me().await["dietary_preferences"], json!(""));

    // Withdrawn: gone, and asked again.
    app.delete("/v0/user/dietary-preferences")
        .header("authorization", format!("Bearer {USER}"))
        .send()
        .await
        .assert_status_is_ok();
    assert_eq!(me().await["dietary_preferences"], Value::Null);
    let stored: Option<Vec<u8>> =
        sqlx::query_scalar("select dietary_preferences from users where id = $1")
            .bind(USER)
            .fetch_one(&db)
            .await?;
    assert_eq!(stored, None);
    Ok(())
}

#[sqlx::test]
async fn dietary_preferences_reject_invalid_lines(db: PgPool) -> color_eyre::Result<()> {
    let ctx = Context::new(Some(db.clone().into()), false).await?;
    insert_user(&db, &ctx).await;
    let app = lib::get_test_client(db.clone()).await?;
    let too_many: String = (0..21)
        .map(|i| format!("Line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    for body in [
        json!({ "dietary_preferences": too_many }),
        json!({ "dietary_preferences": "x".repeat(201) }),
    ] {
        let response = app
            .patch("/v0/user")
            .header("authorization", format!("Bearer {USER}"))
            .body_json(&body)
            .send()
            .await;
        // A client error (the apps check first), like `PUT /v0/user/language`.
        response.assert_status(poem::http::StatusCode::FORBIDDEN);
    }
    Ok(())
}

/// A purchase's add-on text is stored encrypted and listed decrypted, with the dietary flag.
#[sqlx::test(fixtures("../src/fixtures/ticket_capacity.sql"))]
async fn purchased_addon_text_is_encrypted_at_rest(db: PgPool) -> color_eyre::Result<()> {
    let ctx = Context::new(Some(db.clone().into()), false).await?;
    insert_user(&db, &ctx).await;
    let product = uuid::Uuid::parse_str("00000000-0000-0000-0000-000000000004")?;
    let addon = uuid::Uuid::new_v4();
    sqlx::query(
        "insert into product_addons
            (id, set_id, idx, name, multiple_alternatives, has_text_field, required,
                is_dietary_preferences)
        values ($1, $2, 0, '{\"sv\":\"Matpreferens\",\"en\":\"Dietary preferences\"}',
            false, true, false, true)",
    )
    .bind(addon)
    .bind(product)
    .execute(&db)
    .await?;
    sqlx::query("insert into product_addon_links (product_id, addon_id) values ($1, $2)")
        .bind(product)
        .bind(addon)
        .execute(&db)
        .await?;
    let purchase = uuid::Uuid::new_v4();
    sqlx::query(
        "insert into purchases (id, product_id, paid_price, purchaser_id, owner_id, purchased_at)
        values ($1, $2, 0::money, $3, $3, now())",
    )
    .bind(purchase)
    .bind(product)
    .bind(USER)
    .execute(&db)
    .await?;
    sqlx::query(
        "insert into purchase_transactions
            (purchase_id, seller_id, buyer_id, completed_at, transaction_id)
        values ($1, null, $2, now(), $3)",
    )
    .bind(purchase)
    .bind(USER)
    .bind(uuid::Uuid::new_v4())
    .execute(&db)
    .await?;
    sqlx::query(
        "insert into purchased_product_addons
            (addon_id, purchase_id, selected_options, selected_options_prices, selected_text)
        values ($1, $2, '{}', '{}', $3)",
    )
    .bind(addon)
    .bind(purchase)
    .bind(ctx.encrypt_addon_text("Vegetarian\nNut allergy"))
    .execute(&db)
    .await?;

    let app = lib::get_test_client(db.clone()).await?;
    let response = app
        .get("/v1/purchases")
        .header("authorization", format!("Bearer {USER}"))
        .send()
        .await;
    response.assert_status_is_ok();
    let purchases = response.json().await.value().deserialize::<Value>();
    let addons = purchases[0]["purchased_addons"].as_array().unwrap();
    let dietary = addons
        .iter()
        .find(|addon| addon["is_dietary_preferences"] == json!(true))
        .unwrap();
    assert_eq!(dietary["selected_text"], json!("Vegetarian\nNut allergy"));

    let stored: Vec<u8> = sqlx::query_scalar(
        "select selected_text from purchased_product_addons where addon_id = $1",
    )
    .bind(addon)
    .fetch_one(&db)
    .await?;
    assert!(!contains(&stored, "Vegetarian"), "stored in plain text");
    Ok(())
}
