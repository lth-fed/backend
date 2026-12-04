use sqlx::PgExecutor;
use uuid::Uuid;

use crate::{MinilithEndpointError, MinilithResult};

/// Ensure that the user may purchase a ticket of the specified `ticket_kind`
/// with regard to their group memberships.
///
/// If no allowed groups are configured for the ticket kind, no one may
/// purchase. Otherwise the user must be a (transitive) member of at least one
/// allowed group — membership in a parent group covers all descendant groups.
/// Purchases are also rejected once the activity has ended.
///
/// # Errors
///
/// Returns 403 if the user is not allowed to purchase, or an internal error if
/// the database query fails.
pub(super) async fn ensure_user_may_purchase_ticket(
    db: impl PgExecutor<'_>,
    user_id: &str,
    ticket_kind: Uuid,
) -> MinilithResult<()> {
    let row = sqlx::query!(
        r#"select (
            exists (
                select 1
                from group_memberships
                inner join groups member_group on member_group.id = group_memberships.group_id
                inner join product_allowed_groups tk_ag on tk_ag.product_id = $1
                inner join groups allowed_group on allowed_group.id = tk_ag.group_id
                    and allowed_group.path @> member_group.path

                where group_memberships.user_id = $2
                and (
                    not group_memberships.specific
                    or tk_ag.group_id = group_memberships.group_id
                )
            )
            or exists (
                select 1 from product_buyers
                where product_id = $1 and user_id = $2
            )
        ) and not exists (
            select 1
            from product_activity_assignments assignment
            inner join activities ended on ended.id = assignment.activity_id
            where assignment.product_id = $1 and ended.time_end <= now()
        ) as "may_purchase!",
        (
            exists (
                select 1 from products target
                where target.id = $1 and target.tickets_require_other
            )
            and exists (
                select 1 from product_activity_assignments
                where product_id = $1
            )
            and not exists (
                select 1
                from purchases owned
                inner join products owned_product on owned_product.id = owned.product_id
                inner join product_activity_assignments owned_assignment
                    on owned_assignment.product_id = owned.product_id
                where owned.owner_id = $2
                and owned_product.kind = 'ticket'
                and owned.refunded_id is null
                and owned_assignment.activity_id in (
                    select activity_id from product_activity_assignments
                    where product_id = $1
                )
            )
        ) as "requires_other!"
        "#,
        ticket_kind,
        user_id,
    )
    .fetch_one(db)
    .await?;

    if !row.may_purchase {
        return Err(MinilithEndpointError::bad_user_input(
            "purchase",
            "",
            "not allowed to purchase this ticket kind OR \
            you have already purchased one ticket for this activity",
            "ticket_kind",
        ));
    }

    if row.requires_other {
        return Err(MinilithEndpointError::bad_user_input(
            "purchase",
            "",
            "this product requires you to own another ticket to the activity",
            "ticket_kind",
        ));
    }

    Ok(())
}

/// Transfer groups include all descendant groups in the path tree. An empty
/// transfer-group set therefore permits no recipient.
pub(super) async fn ensure_user_may_receive_transferred_ticket(
    db: impl PgExecutor<'_>,
    user_id: &str,
    ticket_kind: Uuid,
) -> MinilithResult<()> {
    let may_receive = sqlx::query_scalar!(
        r#"select exists (
            select 1
            from group_memberships
            inner join groups member_group on member_group.id = group_memberships.group_id
            inner join product_transfer_groups transfer
                on transfer.product_id = $1
            inner join groups transfer_group on transfer_group.id = transfer.group_id
                and transfer_group.path @> member_group.path
            where group_memberships.user_id = $2
        ) as "may_receive!""#,
        ticket_kind,
        user_id,
    )
    .fetch_one(db)
    .await?;

    if !may_receive {
        return Err(MinilithEndpointError::bad_user_input(
            "transfer",
            "",
            "recipient is not a member of an allowed transfer group or descendant",
            "to_user",
        ));
    }

    Ok(())
}
