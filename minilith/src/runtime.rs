use std::sync::Arc;
use std::time::Duration;

use fed_auth_verifier::callbacks::{TransactionCallbackInfo, TransactionInfo};
use minilith_errors::{
    AlertLevel, MinilithErrorResultExt as _, MinilithResult, alert, escape_email_html,
};
use tracing::error;

use crate::accounting;
use crate::push_notifications::{NotificationRow, PushDeviceRow, send_notifications};
use crate::{ContextWrapper, DbInternationalizedString as DIS, product, report, transactions};

const NOTIFICATION_POLL_INTERVAL: Duration = Duration::from_secs(10);
const ACCOUNTING_POLL_INTERVAL: Duration = Duration::from_hours(1);

/// TODO: make these only run 1 instance if multiple instances are deployed from cold-start.
///
/// # Errors
///
/// DB errors.
pub async fn initial_checks(ctx: &ContextWrapper) -> MinilithResult<()> {
    encrypt_plaintext_addon_texts(ctx).await?;
    check_unpaid_transactions(ctx).await
}

/// Encrypts add-on text written before it was encrypted, which the migration that introduced
/// encryption left in `selected_text_plaintext` (the key is the service's, so SQL can't). Each row
/// is written only while its plaintext is still there, so replicas starting together don't clash.
/// Runs before serving: until it has, such text reads as empty.
///
/// TODO(cleanup): once every `selected_text_plaintext` in `purchased_product_addons`,
/// `product_reservation_addons` and `physical_sale_item_addons` is null, delete this function (and
/// its call in `initial_checks` + the test below) and drop the three columns in a migration that
/// raises if any plaintext is still present. A release must not run this function against a schema
/// without the columns.
///
/// # Errors
///
/// DB errors.
pub(crate) async fn encrypt_plaintext_addon_texts(ctx: &ContextWrapper) -> MinilithResult<()> {
    let purchased = sqlx::query!(
        r#"select purchase_id, addon_id, selected_text_plaintext as "text!"
        from purchased_product_addons where selected_text_plaintext is not null"#
    )
    .fetch_all(&ctx.db)
    .await?;
    for row in purchased {
        sqlx::query!(
            "update purchased_product_addons
            set selected_text = $3, selected_text_plaintext = null
            where purchase_id = $1 and addon_id = $2 and selected_text_plaintext is not null",
            row.purchase_id,
            row.addon_id,
            ctx.encrypt_addon_text(&row.text),
        )
        .execute(&ctx.db)
        .await?;
    }
    let reserved = sqlx::query!(
        r#"select reservation_id, addon_id, selected_text_plaintext as "text!"
        from product_reservation_addons where selected_text_plaintext is not null"#
    )
    .fetch_all(&ctx.db)
    .await?;
    for row in reserved {
        sqlx::query!(
            "update product_reservation_addons
            set selected_text = $3, selected_text_plaintext = null
            where reservation_id = $1 and addon_id = $2 and selected_text_plaintext is not null",
            row.reservation_id,
            row.addon_id,
            ctx.encrypt_addon_text(&row.text),
        )
        .execute(&ctx.db)
        .await?;
    }
    let sold = sqlx::query!(
        r#"select item_id, addon_id, selected_text_plaintext as "text!"
        from physical_sale_item_addons where selected_text_plaintext is not null"#
    )
    .fetch_all(&ctx.db)
    .await?;
    for row in sold {
        sqlx::query!(
            "update physical_sale_item_addons
            set selected_text = $3, selected_text_plaintext = null
            where item_id = $1 and addon_id = $2 and selected_text_plaintext is not null",
            row.item_id,
            row.addon_id,
            ctx.encrypt_addon_text(&row.text),
        )
        .execute(&ctx.db)
        .await?;
    }
    Ok(())
}
async fn check_unpaid_transactions(ctx: &ContextWrapper) -> MinilithResult<()> {
    let unpaid_transactions = sqlx::query_scalar!(
        "select transaction_id as \"transaction_id!\"
        from product_reservations
        where transaction_id is not null"
    )
    .fetch_all(&ctx.db)
    .await?;

    if unpaid_transactions.is_empty() {
        return Ok(());
    }

    let resp = match ctx
        .transactions_post("/v0/info")
        .json(&transactions::InfoRequest {
            transaction_ids: unpaid_transactions,
        })
        .send()
        .await
    {
        Ok(resp) => resp,
        Err(err) => {
            alert(
                AlertLevel::L2,
                "connection issues for transaction API when starting up to check txns",
            );
            error!(
                ?err,
                "failed to fetch transaction status due to connection issues"
            );
            return Ok(());
        }
    };
    if !resp.status().is_success() {
        alert(AlertLevel::L1, "transaction status != 200, see logs");
        let status = resp.status();
        let body = resp.text().await;
        error!(
            ?body,
            status_code=%status,
            "transaction status fetch failed!"
        );
        return Ok(());
    }
    let data: Vec<transactions::SingleInfoResponse> = match resp.json().await {
        Ok(data) => data,
        Err(err) => {
            alert(
                AlertLevel::L2,
                "transaction initial fetch failed to parse JSON",
            );
            error!(
                ?err,
                "failed to get body from transaction status \
                    due to parsing json / reading body issues"
            );
            return Ok(());
        }
    };
    for info in data {
        product::callback(
            ctx,
            fed_auth_verifier::callbacks::TransactionsCallbackDataV1::single(
                TransactionCallbackInfo {
                    transaction_id: info.id,
                    inner: TransactionInfo { state: info.state },
                },
            ),
        )
        .await?;
    }

    Ok(())
}

/// Locks and delivers the oldest due notification.
///
/// The row lock is held while messages are being prepared to be sent. Together with `skip locked`,
/// this lets multiple minilith instances process different notifications without intentionally
/// sending the same one. This is not robust; if the service crashes at most 1 notification is sent.
/// But Minilith doesn't crash 😎.
#[allow(
    clippy::too_many_lines,
    reason = "Keeping the recipient rules in one SQL statement makes their precedence explicit."
)]
async fn check_next_notification(ctx: &ContextWrapper) -> MinilithResult<bool> {
    let mut transaction = ctx.db.begin().await?;

    let notification = sqlx::query_as!(
        NotificationRow,
        r#"select
            id,
            kind as "kind!: crate::push_notifications::NotificationKind",
            coalesce(
                (select activity_id from activity_push_notifications
                    where notification_id = push_notifications.id),
                (select activity_id from purchased_ticket_push_notifications
                    where notification_id = push_notifications.id),
                (select activity_id from purchased_ticket_push_notifications
                    where notification_id = push_notifications.id)
            ) as "activity_id?",
            sender as "sender!: DIS",
            title as "title!: DIS",
            content as "content!: DIS"
        from push_notifications
        where send_at <= now()
        and sent = false
        order by send_at, id
        for update skip locked"#
    )
    .fetch_optional(&mut transaction.executor())
    .await?;

    let Some(notification) = notification else {
        transaction.commit().await?;
        return Ok(false);
    };

    // `receives` applies the user's preferences: the bell, tag opt-outs, ticket-holder news.
    let devices = sqlx::query_as!(
        PushDeviceRow,
        r#"select
            push_devices.user_id as "user_id!",
            push_devices.device_id as "device_id!",
            push_devices.push_token,
            push_devices.platform::push_platform
                as "platform!: crate::push_notifications::PushPlatform",
            users.language
        from notification_recipients
        inner join push_devices using (user_id)
        inner join users on users.id = notification_recipients.user_id
        where notification_recipients.notification_id = $1
        and notification_recipients.receives"#,
        notification.id,
    )
    .fetch_all(&mut transaction.executor())
    .await?;
    sqlx::query!(
        "update push_notifications set sent = true where id = $1",
        notification.id
    )
    .execute(&mut transaction.executor())
    .await?;

    transaction.commit().await?;

    let removed_devices = send_notifications(ctx, &notification, devices).await?;

    let mut txn = ctx.db.begin().await?;

    removed_devices.clear_failed(&mut txn).await?;

    txn.commit().await?;

    Ok(true)
}

fn is_accounting_window(now: time::PrimitiveDateTime) -> bool {
    now.weekday() == time::Weekday::Monday && now.hour() >= 17
}

async fn accounting_window(ctx: &ContextWrapper) -> MinilithResult<bool> {
    let now = sqlx::query_scalar!(
        r#"select (now() at time zone 'Europe/Stockholm')
            as "now!: time::PrimitiveDateTime""#,
    )
    .fetch_one(&ctx.db)
    .await?;
    Ok(is_accounting_window(now))
}

async fn check_next_accounting_report(ctx: &ContextWrapper) -> MinilithResult<bool> {
    let Some((email_client, accountant)) = ctx.accounting_email() else {
        return Ok(false);
    };
    let mut transaction = ctx.db.begin().await?;
    let activity_id = sqlx::query_scalar!(
        r#"select id from activities
        where bookkept = false
        and time_end < now() - '3 days'::interval
        order by time_end, id
        limit 1
        for update skip locked"#,
    )
    .fetch_optional(&mut transaction.executor())
    .await?;
    let Some(activity_id) = activity_id else {
        transaction.commit().await?;
        return Ok(false);
    };

    let generated = accounting::generate_activity_report(
        ctx,
        activity_id,
        report::Language::Swedish,
        Vec::new(),
        0,
        true,
    )
    .await?;
    if generated.total_sales != 0 {
        let safe_name = escape_email_html(&generated.activity_name);
        email_client
            .send_html_with_pdf(
                "Teknologappen",
                [accountant],
                &format!("Försäljningsrapport – {}", generated.activity_name),
                format!(
                    "<p>Här kommer den automatiska försäljningsrapporten för \
                    <strong>{safe_name}</strong> i den bifogade PDF-filen.</p>"
                ),
                format!("forsaljningsrapport-{activity_id}.pdf"),
                generated.pdf,
            )
            .await
            .wrap_err_internal("failed to email automatic accounting report")?;
    }

    sqlx::query!(
        "update activities set bookkept = true where id = $1 and bookkept = false",
        activity_id,
    )
    .execute(&mut transaction.executor())
    .await?;
    transaction.commit().await?;
    Ok(true)
}

/// We can scale this, just call it several times.
///
/// # Panics
///
/// If 58 >= 60 or if 0 > 1e9.
pub fn spawn(ctx: &ContextWrapper) {
    let ticket_ctx = Arc::clone(ctx);
    // one runtime task per instance of this, so every function called in `check_all_tickets` has to
    // be safe to be called concurrently from all instances of minilith (i.e. we have to write good
    // sql queries)
    tokio::spawn(async move {
        loop {
            if let Err(err) = product::check_all_tickets(&ticket_ctx).await {
                error!(?err, "Error from runtime->check_all_tickets");
            }

            let now = time::OffsetDateTime::now_utc();
            // next minute on xx:58
            // TODO(frontend-hack: 25/08/2026): revert to :00, this is because the frontend jitters at :00 - :10 and in :00 -
            // :01 we may still be actively releasing it.
            #[allow(clippy::unwrap_used, reason = "bruh")]
            let mut next = now
                .replace_second(58)
                .unwrap()
                .replace_nanosecond(0)
                .unwrap();
            if next <= now {
                next += time::Duration::MINUTE;
            }
            let until = next - now;
            tokio::time::sleep(until.unsigned_abs()).await;
        }
    });

    let unpaid_ctx = Arc::clone(ctx);
    tokio::spawn(async move {
        loop {
            if check_unpaid_transactions(&unpaid_ctx).await.is_err() {
                error!("Error from runtime->check_unpaid_transactions");
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });

    let notification_ctx = Arc::clone(ctx);
    tokio::spawn(async move {
        loop {
            loop {
                match check_next_notification(&notification_ctx).await {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(err) => {
                        error!(?err, "error while checking for push push_notifications");
                        break;
                    }
                }
            }
            tokio::time::sleep(NOTIFICATION_POLL_INTERVAL).await;
        }
    });

    if ctx.accounting_email().is_some() {
        let accounting_ctx = Arc::clone(ctx);
        tokio::spawn(async move {
            loop {
                match accounting_window(&accounting_ctx).await {
                    Ok(true) => loop {
                        match check_next_accounting_report(&accounting_ctx).await {
                            Ok(true) => {}
                            Ok(false) => break,
                            Err(err) => {
                                alert(
                                    AlertLevel::L2,
                                    "automatic accounting report failed; see logs",
                                );
                                error!(?err, "automatic accounting report failed");
                                break;
                            }
                        }
                    },
                    Ok(false) => {}
                    Err(err) => error!(?err, "failed to check the accounting schedule"),
                }
                tokio::time::sleep(ACCOUNTING_POLL_INTERVAL).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use uuid::Uuid;

    use super::encrypt_plaintext_addon_texts;
    use crate::Context;

    /// Text the migration left in plain text is encrypted once, and empty text stays empty bytes.
    #[sqlx::test(fixtures("../src/fixtures/ticket_capacity.sql"))]
    async fn plaintext_addon_text_is_encrypted_on_startup(db: sqlx::PgPool) {
        let ctx = Arc::new(Context::new(Some(db.clone().into()), false).await.unwrap());
        let product = Uuid::parse_str("00000000-0000-0000-0000-000000000004").unwrap();
        let purchase = Uuid::new_v4();
        sqlx::query!(
            "insert into purchases (id, product_id, paid_price, purchaser_id, owner_id, purchased_at)
            values ($1, $2, 0::money, 'test:purchase-flow-1', 'test:purchase-flow-1', now())",
            purchase,
            product,
        )
        .execute(&db)
        .await
        .unwrap();
        let (text_addon, empty_addon) = (Uuid::new_v4(), Uuid::new_v4());
        for addon in [text_addon, empty_addon] {
            sqlx::query!(
                "insert into product_addons
                    (id, set_id, idx, name, multiple_alternatives, has_text_field, required)
                values ($1, $2, 0, '{}', false, true, false)",
                addon,
                product,
            )
            .execute(&db)
            .await
            .unwrap();
        }
        sqlx::query!(
            "insert into purchased_product_addons
                (addon_id, purchase_id, selected_options, selected_options_prices, selected_text,
                    selected_text_plaintext)
            values ($1, $3, '{}', '{}', '', 'Vegan'), ($2, $3, '{}', '{}', '', null)",
            text_addon,
            empty_addon,
            purchase,
        )
        .execute(&db)
        .await
        .unwrap();

        // Twice, as replicas starting together would.
        encrypt_plaintext_addon_texts(&ctx).await.unwrap();
        encrypt_plaintext_addon_texts(&ctx).await.unwrap();

        let rows = sqlx::query!(
            "select addon_id, selected_text, selected_text_plaintext
            from purchased_product_addons where purchase_id = $1",
            purchase,
        )
        .fetch_all(&db)
        .await
        .unwrap();
        for row in rows {
            assert_eq!(row.selected_text_plaintext, None);
            let text = ctx.decrypt_addon_text(row.selected_text.clone()).unwrap();
            if row.addon_id == text_addon {
                assert_eq!(text, "Vegan");
                assert_ne!(row.selected_text, b"Vegan");
            } else {
                assert!(row.selected_text.is_empty());
                assert_eq!(text, "");
            }
        }
    }
}
