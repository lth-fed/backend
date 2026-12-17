use bin_common::Transaction;
use fed_auth_verifier::User;
use minilith_errors::MinilithErrorOptionExt as _;
use poem_openapi::Object;
use sqlx::types::time::OffsetDateTime;
use uuid::Uuid;

use super::{
    access::ensure_user_may_receive_transferred_ticket,
    app::ProductKind,
    ensure_affected_rows,
    flow::{activity_is_full, reserve_user_purchase_flow, unlist_user_purchase_flow},
    notifications::{TicketNotification, notify_ticket_users},
};
use crate::{ContextWrapper, MinilithEndpointError, MinilithResult};

#[derive(Object)]
pub struct TransferRequest {
    pub purchased_ticket_id: Uuid,
    pub to_user: String,
}

/// How far a purchase has been used. A scanned ticket may already have been used for entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UseState {
    Unused,
    /// A use exists but no verifier has scanned its latest use.
    Activated,
    /// The latest use has been scanned.
    Scanned,
}

impl UseState {
    pub(super) fn new(used: bool, last_use_validated: bool) -> Self {
        match (used, last_use_validated) {
            (false, _) => Self::Unused,
            (true, true) => Self::Scanned,
            (true, false) => Self::Activated,
        }
    }
}

/// Whether a purchase may currently be transferred by its owner. Recipient group membership is
/// per-recipient and checked separately.
///
/// A ticket that has been activated (a use exists) may still be transferred as long as its latest
/// use has not been scanned. Other kinds cannot be transferred once used.
pub(super) fn is_transferable(
    owned_by_me: bool,
    kind: ProductKind,
    use_state: UseState,
    refunded: bool,
    resale_start: OffsetDateTime,
    resale_stop: OffsetDateTime,
    now: OffsetDateTime,
) -> bool {
    owned_by_me
        && !refunded
        && resale_start <= now
        && now < resale_stop
        && match use_state {
            UseState::Unused => true,
            UseState::Activated => kind == ProductKind::Ticket,
            UseState::Scanned => false,
        }
}

/// Moves `purchase_id` from `from_user` to `to_user` and writes the transfer into the purchase's
/// history.
///
/// The history row (no `transaction_id`, as the schema describes for transfers) is what lists the
/// purchase for the recipient: `/v1/purchases` and `/v0/tickets` show purchases the caller appears
/// in as a buyer. Without it a transferred ticket vanished from the recipient's wallet. Every
/// payment lookup filters on `transaction_id is not null`, so the row never reads as a payment.
pub(super) async fn record_transfer(
    txn: &mut Transaction<'_>,
    purchase_id: Uuid,
    from_user: &str,
    to_user: &str,
) -> MinilithResult<()> {
    let affected = sqlx::query!(
        "update purchases set owner_id = $2 where id = $1",
        purchase_id,
        to_user
    )
    .execute(&mut txn.executor())
    .await?;
    ensure_affected_rows(
        affected.rows_affected(),
        1,
        "purchased ticket disappeared while transferring",
    )?;
    sqlx::query!(
        "insert into purchase_transactions
            (purchase_id, seller_id, buyer_id, completed_at, transaction_id)
            values ($1, $2, $3, now(), null)",
        purchase_id,
        from_user,
        to_user,
    )
    .execute(&mut txn.executor())
    .await?;
    Ok(())
}

#[allow(
    clippy::too_many_lines,
    reason = "keeps transfer validation, lock order, and post-commit notification together"
)]
pub(super) async fn transfer(
    ctx: &ContextWrapper,
    auth: User,
    body: TransferRequest,
) -> MinilithResult<()> {
    let to_user = if body.to_user.contains(':') {
        body.to_user.clone()
    } else {
        format!(
            "{}:{}",
            auth.get_id().split(':').next().unwrap_or(auth.get_id()),
            body.to_user
        )
    };
    let mut txn = ctx.db.begin().await?;
    if !sqlx::query_scalar!(
        "select exists (select 1 from users where id = $1) as \"exists!\"",
        to_user
    )
    .fetch_one(&mut txn.executor())
    .await?
    {
        return Err(MinilithEndpointError::bad_user_input(
            "to_user doesn't exist",
            "",
            "to_user doesn't exist",
            "to_user",
        ));
    }
    let ticket_kind = sqlx::query_scalar!(
        "select product_id from purchases
            where id = $1 and owner_id = $2",
        body.purchased_ticket_id,
        auth.get_id()
    )
    .fetch_optional(&mut txn.executor())
    .await?
    .wrap_err_bad_frontend("you don't own this ticket")?;
    if auth.get_id() == to_user {
        return Ok(());
    }

    // `reserve_user_purchase_flow` below enforces this too, but as a 403 meant for buggy clients.
    // A recipient who already holds a ticket for the activity is a user mistake, so say so here
    // the way the other recipient problems are said. The check below still guards the race.
    if activity_is_full(&mut txn, &to_user, ticket_kind).await? {
        return Err(MinilithEndpointError::bad_user_input(
            "transfer",
            "",
            "recipient already has a ticket for this activity",
            "to_user",
        ));
    }

    reserve_user_purchase_flow(
        &mut txn,
        &[auth.get_id().to_owned(), to_user.clone()],
        ticket_kind,
        &[true, false],
    )
    .await?;

    // The ownership check is repeated while locking the ticket. It may have
    // changed while the flow locks above were being acquired.
    let row = sqlx::query!(
        r#"select resale_start, resale_stop, kind.kind as "kind!: ProductKind",
            (purchases.refunded_id is not null) as "refunded!",
            exists (select 1 from purchase_uses
                where purchase_id = purchases.id) as "used!",
            exists (
                select 1 from purchase_use_validations validation
                where validation.use_id = (
                    select used.id from purchase_uses used
                    where used.purchase_id = purchases.id
                    order by used.timestamp desc, used.id desc
                    limit 1
                )
            ) as "last_use_validated!"
            from purchases
            inner join products kind on kind.id = purchases.product_id
            where purchases.id = $1 and owner_id = $2
            for no key update of purchases"#,
        body.purchased_ticket_id,
        auth.get_id()
    )
    .fetch_optional(&mut txn.executor())
    .await?
    .wrap_err_bad_frontend("you don't own this ticket")?;

    if !is_transferable(
        true,
        row.kind,
        UseState::new(row.used, row.last_use_validated),
        row.refunded,
        row.resale_start,
        row.resale_stop,
        OffsetDateTime::now_utc(),
    ) {
        return Err(MinilithEndpointError::bad_frontend_code(
            "cannot transfer ticket at this time",
            "",
        ));
    }
    ensure_user_may_receive_transferred_ticket(&mut txn.executor(), &to_user, ticket_kind).await?;
    record_transfer(&mut txn, body.purchased_ticket_id, auth.get_id(), &to_user).await?;

    unlist_user_purchase_flow(&mut txn, auth.get_id()).await?;
    unlist_user_purchase_flow(&mut txn, &to_user).await?;

    txn.commit().await?;

    notify_ticket_users(
        ctx,
        ticket_kind,
        vec![to_user],
        TicketNotification::Transfer,
    );

    Ok(())
}
