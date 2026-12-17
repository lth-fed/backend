use std::collections::HashMap;

use minilith_errors::{AlertLevel, MinilithEndpointError, MinilithResult, alert};
use serde::Serialize;
use sqlx::postgres::types::PgMoney;
use tracing::{error, warn};
use uuid::Uuid;

use crate::context::Context;
use crate::{CallbackEvent, CallbackInfo, TransactionInfo, TransactionState, swish};

pub async fn send_callbacks(ctx: &Context, events: impl Iterator<Item = CallbackEvent>) {
    let mut endpoints: HashMap<String, (String, Vec<CallbackInfo>)> = HashMap::new();
    for event in events {
        let entry = endpoints.entry(event.callback_url_v1.clone());
        entry
            .or_insert_with(|| (event.client_id.clone(), Vec::new()))
            .1
            .push(event.inner);
    }
    for (endpoint, (client_id, infos)) in endpoints {
        #[derive(Serialize)]
        pub struct StandardClaims {
            pub exp: u64,
            pub iat: u64,
            pub nbf: u64,
            pub aud: String,
            pub events: Vec<CallbackInfo>,
        }

        let now = jsonwebtoken::get_current_timestamp();
        let claims = StandardClaims {
            exp: now + 60,
            iat: now,
            nbf: now,
            aud: client_id,
            events: infos,
        };

        let mut header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::EdDSA);
        header.kid = Some("main".to_owned());
        let Ok(token) = jsonwebtoken::encode(&header, &claims, &ctx.signing_key) else {
            continue;
        };

        // retrying this only fucks more with minilith. Preferably, we should change to QUIC or a
        // similar protocol or pooling for communication between the services to avoid the issues
        // with multiple sets of 3K connections. Minilith polls every 5 seconds, but for normal
        // usage it's nicer with push so we keep this, just trying once & being fine with failure on
        // high load scenarios.
        // The permit bounds how many connections a callback burst opens to this client.
        let Ok(_permit) = ctx.callback_permits.acquire().await else {
            continue;
        };
        match ctx
            .client
            .post(&endpoint)
            .body(token)
            .send()
            .await
            .map(reqwest::Response::error_for_status)
        {
            Err(err) => {
                warn!(?err, "Failed to send callback to {endpoint}");
            }
            Ok(Err(err)) => {
                warn!(?err, "Failed to send callback to {endpoint}, status bad");
            }
            Ok(Ok(_resp)) => {}
        }
    }
}

/// Tells the client that a purchase has been refunded.
pub async fn send_refunded(
    ctx: &Context,
    transaction_id: Uuid,
    callback_url_v1: &str,
    client_id: &str,
) {
    send_callbacks(
        ctx,
        [CallbackEvent {
            callback_url_v1: callback_url_v1.to_owned(),
            client_id: client_id.to_owned(),
            inner: CallbackInfo {
                transaction_id,
                inner: TransactionInfo {
                    state: TransactionState::Refunded,
                },
            },
        }]
        .into_iter(),
    )
    .await;
}

/// # Errors
///
/// DB errors & `callback_identifier` validation error.
pub async fn handle_callback_to_us(
    ctx: &Context,
    data: swish::Callback,
    validate_callback_identifier: Option<Uuid>,
    // The fee to record for this payment, in ören; `None` keeps the stored one. Only `SumUp`
    // knows its fee after the fact (their pricing depends on the card).
    fee: Option<i64>,
) -> MinilithResult<()> {
    let Some(transaction) = sqlx::query!(
        "select id, callback_identifier, callback_url_v1, client_id
        from transactions where id = $1",
        data.id
    )
    .fetch_optional(&ctx.db)
    .await?
    else {
        if data.status == Some(swish::Status::Paid) {
            error!(
                ?data,
                "We don't have a transaction a callback told us they paid for!"
            );
            alert(
                AlertLevel::L1,
                "We don't have a transaction a callback told us they paid for!",
            );
        }
        return Ok(());
    };

    if validate_callback_identifier
        .is_some_and(|callback_identifier| callback_identifier != transaction.callback_identifier)
    {
        return Err(MinilithEndpointError::unauthorized(
            "callbackIdentifier not valid",
            "",
        ));
    }
    match data.status {
        None | Some(swish::Status::Created) => {}
        Some(swish::Status::Paid) if let Some(payment_reference) = data.payment_reference => {
            send_callbacks(
                ctx,
                [CallbackEvent {
                    callback_url_v1: transaction.callback_url_v1.clone(),
                    client_id: transaction.client_id.clone(),
                    inner: CallbackInfo {
                        transaction_id: transaction.id,
                        inner: TransactionInfo {
                            state: TransactionState::Paid,
                        },
                    },
                }]
                .into_iter(),
            )
            .await;
            let mut db_transaction = ctx.db.begin().await?;
            sqlx::query!(
                "update transactions
                set payment_reference = coalesce(payment_reference, $2),
                    paid_at = coalesce(paid_at, now()),
                    total_transaction_fee = coalesce($3, total_transaction_fee)
                where id = $1",
                data.id,
                payment_reference,
                fee.map(PgMoney)
            )
            .execute(&mut db_transaction.executor())
            .await?;
            db_transaction.commit().await?;
        }
        Some(swish::Status::Paid) => {
            return Err(MinilithEndpointError::bad_frontend_code(
                "paymentReference has to be non-null when PAID.",
                "",
            ));
        }
        _ => {
            send_callbacks(
                ctx,
                [CallbackEvent {
                    callback_url_v1: transaction.callback_url_v1,
                    client_id: transaction.client_id,
                    inner: CallbackInfo {
                        transaction_id: transaction.id,
                        inner: TransactionInfo {
                            state: TransactionState::Cancelled,
                        },
                    },
                }]
                .into_iter(),
            )
            .await;
            // it's important that we write after! If we are stopped or crash, we want to send
            // the callback, then when we start up again realize this should be cancelled and
            // send another callback.
            sqlx::query!(
                "update transactions set cancelled_at = now()
                where id = $1 and cancelled_at is null",
                data.id
            )
            .execute(&ctx.db)
            .await?;
        }
    }
    Ok(())
}
