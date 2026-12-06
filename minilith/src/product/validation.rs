use std::collections::HashMap;

use fed_auth_verifier::User;
use minilith_errors::MinilithErrorOptionExt as _;
use poem_openapi::Object;
use sqlx::types::time::OffsetDateTime;
use uuid::Uuid;

use super::models::{Addon, AddonOption, PurchasedAddon};
use crate::{
    ContextWrapper, DbInternationalizedString as DIS, InternationalizedString as IS, MinilithResult,
};

#[derive(Object)]
pub struct ValidateActivity {
    id: Uuid,
    title: IS,
    description: IS,
    time_start: OffsetDateTime,
    time_end: OffsetDateTime,
    image_url: String,
}

/// What a scanned ticket QR says. The codes are JSON, and exactly one of `created_at` and
/// `owner_id` is needed:
///
/// - The app's own code, `{"tid": "<use id>", "t": <unix time, seconds>}`, which the app writes
///   every time it shows the ticket, so a screenshot goes stale. Send `tid` as `use_id` and `t` as
///   `created_at`; it is accepted within a few minutes of the server's clock.
/// - A Wallet pass's code, `{"tid": "<use id>", "uid": "<owner id>"}`
///   (`/v1/purchases/{id}/apple-pass`), which cannot change. Send `uid` as `owner_id`; it is
///   accepted for as long as the ticket has that owner, so a transfer invalidates the passes
///   already in Wallet.
#[derive(Object)]
pub struct ValidateRequest {
    /// The id of the `purchase_uses` row encoded in the QR. Old QR codes carried the
    /// purchase id; the products migration backfills that as a use id.
    pub purchased_ticket_id: Uuid,
    pub created_at: OffsetDateTime,
}

/// Current shape of the validation request (`POST /v1/purchase-uses/validate`). The QR payloads
/// are described on [`ValidateRequest`].
#[derive(Object)]
pub struct ValidateUseRequest {
    /// `tid`: the id of the `purchase_uses` row encoded in the QR.
    pub use_id: Uuid,
    /// `t`: when the app made the code. `None` for a wallet pass, whose barcode carries no time.
    pub created_at: Option<OffsetDateTime>,
    /// `uid`: the ticket's owner when a wallet pass was made.
    pub owner_id: Option<String>,
}
#[derive(Object)]
pub struct Validation {
    at: OffsetDateTime,
}
#[derive(Object)]
pub struct ValidateResponse {
    verified: bool,
    ticket_kind_name: IS,
    owner_id: Option<String>,
    owner_name: Option<String>,
    has_been_transfered: bool,
    purchaser_name: Option<String>,
    /// Scans of this same use (a repeat scan is allowed and shown as a warning).
    previous_verifications: Vec<Validation>,
    /// When the use was started (when the QR was generated).
    use_activated_at: Option<OffsetDateTime>,
    purchased_addons: Vec<PurchasedAddon>,
}
impl ValidateResponse {
    pub fn not_valid() -> Self {
        Self {
            verified: false,
            ticket_kind_name: IS::empty(),
            owner_id: None,
            owner_name: None,
            has_been_transfered: false,
            purchaser_name: None,
            previous_verifications: vec![],
            use_activated_at: None,
            purchased_addons: vec![],
        }
    }
}

pub(super) async fn validatable_activities(
    ctx: &ContextWrapper,
    auth: User,
) -> MinilithResult<Vec<ValidateActivity>> {
    sqlx::query!(
        "select title as \"title!: DIS\", description as \"description!: DIS\",
            a.id, url, time_start, time_end
            from activity_verifiers
            inner join activities a on a.id = activity_verifiers.activity_id
            inner join images on images.id = a.image_id
            where user_id = $1
            and a.time_end > now() - '24 hours'::interval",
        auth.get_id()
    )
    .map(|row| ValidateActivity {
        id: row.id,
        title: row.title.0,
        description: row.description.0,
        time_start: row.time_start,
        time_end: row.time_end,
        image_url: row.url,
    })
    .fetch_all(&ctx.db)
    .await
    .map_err(Into::into)
}
#[allow(
    clippy::too_many_lines,
    reason = "linear validation and response mapping"
)]
pub(super) async fn validate(
    ctx: &ContextWrapper,
    auth: User,
    use_id: Uuid,
    created_at: Option<OffsetDateTime>,
    owner_id: Option<&str>,
) -> MinilithResult<ValidateResponse> {
    let now = OffsetDateTime::now_utc();
    // TODO(frontend-hack: 25/08/2026): some people are insane and don't have accurate time on their phone, so we have to
    // increase leeway before we implement server side time adjustment
    let leeway = 5 * time::Duration::MINUTE;
    match (created_at, owner_id) {
        // A pass carries no time; the owner is checked below, once the ticket is known.
        (_, Some(_)) => {}
        (Some(created_at), None)
            if created_at >= now.saturating_sub(leeway)
                && created_at <= now.saturating_add(leeway) => {}
        _ => return Ok(ValidateResponse::not_valid()),
    }
    let Some(row) = sqlx::query!(
        "select purchases.id as \"purchase_id!\", purchases.owner_id, purchases.purchaser_id,
            owner.name as oname, purchaser.name as pname,
            purchases.product_id as \"product_id!\", kind.name as \"ticket_kind_name: DIS\",
            used.timestamp as \"use_activated_at!\",
            (purchases.refunded_id is not null) as \"refunded!\"
            from purchase_uses used
            inner join purchases on purchases.id = used.purchase_id
            inner join products kind on kind.id = purchases.product_id
            inner join product_activity_assignments assignment
                on assignment.product_id = purchases.product_id
            inner join activity_verifiers
                on activity_verifiers.activity_id = assignment.activity_id
            inner join users owner on owner.id = purchases.owner_id
            inner join users purchaser on purchaser.id = purchases.purchaser_id
            where used.id = $1
                and activity_verifiers.user_id = $2",
        use_id,
        auth.get_id()
    )
    .fetch_optional(&ctx.db)
    .await?
    else {
        return Ok(ValidateResponse::not_valid());
    };
    if let Some(owner_id) = owner_id
        && owner_id != row.owner_id
    {
        // A pass made for an earlier owner.
        return Ok(ValidateResponse::not_valid());
    }
    // A refunded purchase must not be usable.
    if row.refunded {
        return Ok(ValidateResponse::not_valid());
    }
    let previous_verifications = sqlx::query!(
        "select validation.timestamp
        from purchase_use_validations validation
        where validation.use_id = $1
        order by validation.timestamp",
        use_id
    )
    .map(|row| Validation { at: row.timestamp })
    .fetch_all(&ctx.db)
    .await?;
    let mut available_options: HashMap<Uuid, Vec<AddonOption>> = sqlx::query!(
        "select opt.id, opt.idx, opt.name as \"name!: DIS\", opt.price,
            (select coalesce(array_agg(bk.price order by bk.id), '{}'::money[])
                from product_addon_option_bookkeepings bk where bk.option_id = opt.id) as \"bp!: Vec<i64>\",
            (select coalesce(array_agg(tag.name->>'en' order by bk.id), '{}'::text[])
                from product_addon_option_bookkeepings bk
                inner join product_tags tag on tag.id = bk.category
                where bk.option_id = opt.id) as \"bc!: Vec<String>\",
            add.id as add_id
            from products kind
            inner join product_addon_links links on links.product_id = kind.id
            inner join product_addons add on add.id = links.addon_id
            inner join product_addon_options opt on opt.product_addon_id = add.id
            where kind.id = $1",
        row.product_id
    )
    .map(|row| {
        (
            row.add_id,
            AddonOption {
                id: row.id,
                idx: row.idx,
                name: row.name.0,
                price: row.price.0,
                bookkeeping_prices: row.bp,
                bookkeeping_price_categories: row.bc,
            },
        )
    })
    .fetch_all(&ctx.db)
    .await?
    .into_iter()
    .fold(HashMap::new(), |mut map, (addon_id, option)| {
        map.entry(addon_id).or_default().push(option);
        map
    });
    let purchased_addons: Vec<PurchasedAddon> = sqlx::query!(
        r#"select
                purchased_product_addons.purchase_id as "purchase_id",
                product_addons.id as "addon_id",
                product_addons.name as "addon_name: DIS",
                product_addons.multiple_alternatives as "multiple_alternatives",
                product_addons.has_text_field as "has_text_field",
                product_addons.required as "required",
                product_addons.is_dietary_preferences as "is_dietary_preferences",
                purchased_product_addons.selected_options as "selected_options",
                purchased_product_addons.selected_text as "selected_text"
            from purchased_product_addons
            inner join product_addons on
                product_addons.id = purchased_product_addons.addon_id
            where purchased_product_addons.purchase_id = $1
            and not product_addons.is_base_price
            order by product_addons.idx
            "#,
        row.purchase_id
    )
    .fetch_all(&ctx.db)
    .await?
    .into_iter()
    .map(|row| {
        Ok(PurchasedAddon {
            inner: Addon {
                id: row.addon_id,
                name: row.addon_name.0,
                multiple_alternatives: row.multiple_alternatives,
                has_text_field: row.has_text_field,
                required: row.required,
                is_dietary_preferences: row.is_dietary_preferences,
            },
            selected_options: row.selected_options,
            selected_text: ctx
                .decrypt_addon_text(row.selected_text)
                .wrap_err_encryption("validated add-on text")?,
            options: available_options.remove(&row.addon_id).unwrap_or_default(),
        })
    })
    .collect::<MinilithResult<Vec<_>>>()?;
    let mut txn = ctx.db.begin().await?;
    // Serialize with resale listing/purchase and transfer so a ticket cannot be sold after it has
    // been scanned for entry.
    let resale_transaction_id = sqlx::query_scalar!(
        "select resale_transaction_id from purchases where id = $1 for update",
        row.purchase_id
    )
    .fetch_one(&mut txn.executor())
    .await?;
    if resale_transaction_id.is_some() {
        return Ok(ValidateResponse::not_valid());
    }
    // A scan makes the ticket used for real, so it can no longer be offered for resale.
    sqlx::query!(
        "update purchases set for_resale = null where id = $1",
        row.purchase_id
    )
    .execute(&mut txn.executor())
    .await?;
    sqlx::query!(
        "insert into purchase_use_validations (id, use_id) values ($1, $2)",
        Uuid::new_v4(),
        use_id
    )
    .execute(&mut txn.executor())
    .await?;
    txn.commit().await?;
    Ok(ValidateResponse {
        verified: true,
        ticket_kind_name: row.ticket_kind_name.0,
        has_been_transfered: row.owner_id != row.purchaser_id,
        owner_id: Some(row.owner_id),
        owner_name: Some(
            ctx.decrypt_string(row.oname)
                .wrap_err_encryption("validate name")?,
        ),
        purchaser_name: Some(
            ctx.decrypt_string(row.pname)
                .wrap_err_encryption("validate purchaser name")?,
        ),
        previous_verifications,
        use_activated_at: Some(row.use_activated_at),
        purchased_addons,
    })
}
