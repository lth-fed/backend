use bin_common::PgPool;
use uuid::Uuid;

use super::{
    access::{ensure_user_may_purchase_ticket, ensure_user_may_receive_transferred_ticket},
    allocation::{give_reservations, reserve_ticket_capacity},
    flow::{
        reserve_user_purchase_flow, set_user_purchase_flow_release_queue,
        set_user_purchase_flow_reservation_queue,
    },
    release::{release_group, remove_expired_release_queuers, update_misplaced_queuer},
    transfer::record_transfer,
};
use crate::MinilithResult;

async fn start_release_flow(db: &PgPool, user_id: &str, ticket_kind: Uuid) -> MinilithResult<()> {
    let mut txn = db.begin().await?;
    reserve_user_purchase_flow(&mut txn, &[user_id.to_owned()], ticket_kind, &[false]).await?;
    sqlx::query!(
        "insert into product_release_queuers
            (user_id, product_id, started_queueing)
            values ($1, $2, now())",
        user_id,
        ticket_kind,
    )
    .execute(&mut txn.executor())
    .await?;
    set_user_purchase_flow_release_queue(&mut txn, user_id).await?;
    txn.commit().await?;
    Ok(())
}

async fn start_reservation_queue_flow(
    db: &PgPool,
    user_id: &str,
    ticket_kind: Uuid,
    placement: i32,
) -> MinilithResult<()> {
    let mut txn = db.begin().await?;
    reserve_user_purchase_flow(&mut txn, &[user_id.to_owned()], ticket_kind, &[false]).await?;
    sqlx::query!(
        "insert into product_reservation_queuers
            (user_id, product_id, placement)
            values ($1, $2, $3)",
        user_id,
        ticket_kind,
        placement,
    )
    .execute(&mut txn.executor())
    .await?;
    set_user_purchase_flow_reservation_queue(&mut txn, user_id).await?;
    txn.commit().await?;
    Ok(())
}

#[sqlx::test(fixtures("../fixtures/ticket_capacity.sql"))]
async fn reservation_capacity_comes_from_product_stock(db: sqlx::PgPool) {
    let db = sqlx_tracing::Pool::from(db);
    let first = Uuid::parse_str("00000000-0000-0000-0000-000000000004").unwrap();
    let second = Uuid::parse_str("00000000-0000-0000-0000-000000000005").unwrap();

    let mut txn = db.begin().await.unwrap();
    assert_eq!(
        reserve_ticket_capacity(&mut txn, first, 2, true)
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        reserve_ticket_capacity(&mut txn, second, 2, true)
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        reserve_ticket_capacity(&mut txn, first, 1, true)
            .await
            .unwrap(),
        1
    );
    txn.commit().await.unwrap();

    let total = sqlx::query_scalar!(
        r#"select sum(coalesce(products.sales_stock, 0))::int
            from products
            inner join product_activity_assignments assignment
                on assignment.product_id = products.id
            where assignment.activity_id =
                '00000000-0000-0000-0000-000000000003'"#
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(total, Some(1));
}

/// Inserting the purchase flow takes a `FOR KEY SHARE` lock on the product through the
/// foreign key. Reserving the product's capacity has to be compatible with that lock,
/// otherwise two concurrent queue entries deadlock while upgrading it.
#[sqlx::test(fixtures("../fixtures/ticket_capacity.sql"))]
async fn concurrent_purchase_flows_do_not_deadlock_reserving_capacity(db: sqlx::PgPool) {
    let db = sqlx_tracing::Pool::from(db);
    let ticket_kind = Uuid::parse_str("00000000-0000-0000-0000-000000000004").unwrap();
    let mut first = db.begin().await.unwrap();
    let mut second = db.begin().await.unwrap();
    reserve_user_purchase_flow(
        &mut first,
        &["test:purchase-flow-1".to_owned()],
        ticket_kind,
        &[false],
    )
    .await
    .unwrap();
    reserve_user_purchase_flow(
        &mut second,
        &["test:purchase-flow-2".to_owned()],
        ticket_kind,
        &[false],
    )
    .await
    .unwrap();

    let (first_granted, second_granted) =
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let first = async {
                let granted = reserve_ticket_capacity(&mut first, ticket_kind, 1, true).await;
                first.rollback().await.unwrap();
                granted
            };
            let second = async {
                let granted = reserve_ticket_capacity(&mut second, ticket_kind, 1, true).await;
                second.rollback().await.unwrap();
                granted
            };
            tokio::join!(first, second)
        })
        .await
        .expect("reserving capacity timed out");
    assert_eq!(first_granted.unwrap(), 1);
    assert_eq!(second_granted.unwrap(), 1);
}

#[sqlx::test(fixtures("../fixtures/ticket_capacity.sql"))]
async fn concurrent_ticket_kinds_cannot_exceed_activity_capacity(db: sqlx::PgPool) {
    let db = sqlx_tracing::Pool::from(db);
    let first = Uuid::parse_str("00000000-0000-0000-0000-000000000004").unwrap();
    let second = Uuid::parse_str("00000000-0000-0000-0000-000000000005").unwrap();

    let reserve = |ticket_kind| {
        let db = db.clone();
        async move {
            let mut txn = db.begin().await.unwrap();
            let granted = reserve_ticket_capacity(&mut txn, ticket_kind, 2, true)
                .await
                .unwrap();
            txn.commit().await.unwrap();
            granted
        }
    };
    let (first_granted, second_granted) = tokio::join!(reserve(first), reserve(second));
    assert_eq!(first_granted + second_granted, 4);

    let total = sqlx::query_scalar!(
        r#"select sum(coalesce(products.sales_stock, 0))::int
            from products
            inner join product_activity_assignments assignment
                on assignment.product_id = products.id
            where assignment.activity_id =
                '00000000-0000-0000-0000-000000000003'"#
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(total, Some(2));
}

#[sqlx::test(fixtures("../fixtures/ticket_capacity.sql"))]
async fn only_one_concurrent_purchase_flow_can_commit(db: sqlx::PgPool) {
    let db = sqlx_tracing::Pool::from(db);
    let first = Uuid::parse_str("00000000-0000-0000-0000-000000000004").unwrap();
    let second = Uuid::parse_str("00000000-0000-0000-0000-000000000005").unwrap();

    let (first_result, second_result) = tokio::join!(
        start_release_flow(&db, "test:purchase-flow-1", first),
        start_release_flow(&db, "test:purchase-flow-1", second),
    );
    assert_ne!(
        first_result.is_ok(),
        second_result.is_ok(),
        "exactly one concurrent flow should commit"
    );

    let flow_count = sqlx::query_scalar!(
        "select count(*) from users_in_purchase_flow where user_id = $1",
        "test:purchase-flow-1"
    )
    .fetch_one(&db)
    .await
    .unwrap();
    let child_count = sqlx::query_scalar!(
        "select count(*) from product_release_queuers where user_id = $1",
        "test:purchase-flow-1"
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(flow_count, Some(1));
    assert_eq!(child_count, Some(1));
}

#[sqlx::test(fixtures("../fixtures/ticket_capacity.sql"))]
async fn release_moves_every_flow_and_removes_release_rows(db: sqlx::PgPool) {
    let db = sqlx_tracing::Pool::from(db);
    let ticket_kind = Uuid::parse_str("00000000-0000-0000-0000-000000000004").unwrap();
    start_release_flow(&db, "test:purchase-flow-1", ticket_kind)
        .await
        .unwrap();
    start_release_flow(&db, "test:purchase-flow-2", ticket_kind)
        .await
        .unwrap();

    let txn = db.begin().await.unwrap();
    release_group(None, txn, ticket_kind, vec![ticket_kind])
        .await
        .unwrap();

    let release_count = sqlx::query_scalar!(
        "select count(*) from product_release_queuers where product_id = $1",
        ticket_kind
    )
    .fetch_one(&db)
    .await
    .unwrap();
    let reservations = sqlx::query_scalar!(
        "select count(*) from product_reservations where product_id = $1",
        ticket_kind
    )
    .fetch_one(&db)
    .await
    .unwrap();
    let reservation_flows = sqlx::query_scalar!(
        "select count(*) from users_in_purchase_flow
            where product_id = $1 and reservation = user_id",
        ticket_kind
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(release_count, Some(0));
    assert_eq!(reservations, Some(2));
    assert_eq!(reservation_flows, Some(2));
}

/// A release that dies after claiming its group leaves release queuers behind
/// but never writes the base ticket's placement tail. The recovery pass has to
/// create it, or the group never gets a reservation queue.
#[sqlx::test(fixtures("../fixtures/ticket_capacity.sql"))]
async fn misplaced_queuer_recovers_without_a_placement_tail(db: sqlx::PgPool) {
    let db = sqlx_tracing::Pool::from(db);
    let base_ticket = Uuid::parse_str("00000000-0000-0000-0000-000000000008").unwrap();
    let extra_kind = Uuid::parse_str("00000000-0000-0000-0000-000000000004").unwrap();
    sqlx::query!(
        "update products set tickets_been_released = true where id = any($1)",
        &[base_ticket, extra_kind]
    )
    .execute(&db)
    .await
    .unwrap();
    start_release_flow(&db, "test:purchase-flow-1", extra_kind)
        .await
        .unwrap();

    let mut txn = db.begin().await.unwrap();
    update_misplaced_queuer("test:purchase-flow-1", extra_kind, &mut txn)
        .await
        .unwrap();
    txn.commit().await.unwrap();

    let placement = sqlx::query_scalar!(
        "select placement from product_reservation_queuers
            where user_id = $1 and product_id = $2 and original_product_id = $3",
        "test:purchase-flow-1",
        base_ticket,
        extra_kind
    )
    .fetch_one(&db)
    .await
    .unwrap();
    let tail = sqlx::query_scalar!(
        "select placement_tail from product_reservation_placement_tails where product_id = $1",
        base_ticket
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(placement, 1);
    assert_eq!(tail, 2);
}

/// The extra kind is sold out, so its queuers are pushed down into the base
/// ticket's draw and can win its units. Their release-queuer rows are deleted by
/// the push-down, which the reservation bookkeeping has to account for.
#[sqlx::test(fixtures("../fixtures/ticket_capacity.sql"))]
async fn push_down_into_the_base_ticket_keeps_the_bookkeeping_consistent(db: sqlx::PgPool) {
    let db = sqlx_tracing::Pool::from(db);
    let base_ticket = Uuid::parse_str("00000000-0000-0000-0000-000000000008").unwrap();
    let extra_kind = Uuid::parse_str("00000000-0000-0000-0000-000000000004").unwrap();
    sqlx::query!(
        "update products set kind = 'ticket'::text::product_kind, sales_stock = 1 where id = $1",
        base_ticket
    )
    .execute(&db)
    .await
    .unwrap();
    sqlx::query!(
        "update products set sales_stock = 0 where id = $1",
        extra_kind
    )
    .execute(&db)
    .await
    .unwrap();
    start_release_flow(&db, "test:purchase-flow-1", extra_kind)
        .await
        .unwrap();
    start_release_flow(&db, "test:purchase-flow-2", extra_kind)
        .await
        .unwrap();

    let txn = db.begin().await.unwrap();
    release_group(None, txn, base_ticket, vec![base_ticket, extra_kind])
        .await
        .unwrap();

    let base_reservations = sqlx::query_scalar!(
        "select count(*) from product_reservations where product_id = $1",
        base_ticket
    )
    .fetch_one(&db)
    .await
    .unwrap();
    let extra_reservations = sqlx::query_scalar!(
        "select count(*) from product_reservations where product_id = $1",
        extra_kind
    )
    .fetch_one(&db)
    .await
    .unwrap();
    let queued = sqlx::query_scalar!(
        "select count(*) from product_reservation_queuers
            where product_id = $1 and original_product_id = $2",
        base_ticket,
        extra_kind
    )
    .fetch_one(&db)
    .await
    .unwrap();
    let release_queuers = sqlx::query_scalar!(
        "select count(*) from product_release_queuers where product_id = any($1)",
        &[base_ticket, extra_kind]
    )
    .fetch_one(&db)
    .await
    .unwrap();
    let tails = sqlx::query_scalar!(
        "select count(*) from product_reservation_placement_tails where product_id = $1",
        base_ticket
    )
    .fetch_one(&db)
    .await
    .unwrap();
    // One unit went to a fallen-through user, the other one queued for the extra kind.
    assert_eq!(base_reservations, Some(1));
    assert_eq!(extra_reservations, Some(0));
    assert_eq!(queued, Some(1));
    assert_eq!(release_queuers, Some(0));
    assert_eq!(tails, Some(1));
}

#[sqlx::test(fixtures("../fixtures/ticket_capacity.sql"))]
async fn expired_release_queue_removes_child_and_flow(db: sqlx::PgPool) {
    let db = sqlx_tracing::Pool::from(db);
    let ticket_kind = Uuid::parse_str("00000000-0000-0000-0000-000000000004").unwrap();
    start_release_flow(&db, "test:purchase-flow-1", ticket_kind)
        .await
        .unwrap();
    sqlx::query!(
        "update product_release_queuers
            set started_queueing = now() - '21 minutes'::interval
            where user_id = $1",
        "test:purchase-flow-1"
    )
    .execute(&db)
    .await
    .unwrap();

    let mut txn = db.begin().await.unwrap();
    remove_expired_release_queuers(&mut txn).await.unwrap();
    txn.commit().await.unwrap();

    let has_flow = sqlx::query_scalar!(
        "select exists (
                select 1 from users_in_purchase_flow where user_id = $1
            ) as \"exists!\"",
        "test:purchase-flow-1"
    )
    .fetch_one(&db)
    .await
    .unwrap();
    let has_child = sqlx::query_scalar!(
        "select exists (
                select 1 from product_release_queuers where user_id = $1
            ) as \"exists!\"",
        "test:purchase-flow-1"
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert!(!has_flow);
    assert!(!has_child);
}

#[sqlx::test(fixtures("../fixtures/ticket_capacity.sql"))]
async fn reservation_queue_promotion_moves_child_and_flow(db: sqlx::PgPool) {
    let db = sqlx_tracing::Pool::from(db);
    let ticket_kind = Uuid::parse_str("00000000-0000-0000-0000-000000000004").unwrap();
    start_reservation_queue_flow(&db, "test:purchase-flow-1", ticket_kind, 1)
        .await
        .unwrap();

    let mut txn = db.begin().await.unwrap();
    let promoted = give_reservations(ticket_kind, 1, &mut txn).await.unwrap();
    assert_eq!(promoted, ["test:purchase-flow-1"]);
    assert!(
        give_reservations(ticket_kind, 1, &mut txn)
            .await
            .unwrap()
            .is_empty()
    );
    txn.commit().await.unwrap();

    let state = sqlx::query!(
        "select release_queue, reservation_queue, reservation
            from users_in_purchase_flow where user_id = $1",
        "test:purchase-flow-1"
    )
    .fetch_one(&db)
    .await
    .unwrap();
    let queue_exists = sqlx::query_scalar!(
        "select exists (
                select 1 from product_reservation_queuers where user_id = $1
            ) as \"exists!\"",
        "test:purchase-flow-1"
    )
    .fetch_one(&db)
    .await
    .unwrap();
    let reservation_exists = sqlx::query_scalar!(
        "select exists (
                select 1 from product_reservations where user_id = $1
            ) as \"exists!\"",
        "test:purchase-flow-1"
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert!(state.release_queue.is_none());
    assert!(state.reservation_queue.is_none());
    assert_eq!(state.reservation.as_deref(), Some("test:purchase-flow-1"));
    assert!(!queue_exists);
    assert!(reservation_exists);
}

#[sqlx::test(fixtures("../fixtures/ticket_capacity.sql"))]
// The activity allows `max_tickets_per_user` (3 in the fixture) tickets per person.
async fn purchase_flow_rejects_ticket_beyond_activity_limit(db: sqlx::PgPool) {
    let db = sqlx_tracing::Pool::from(db);
    let first = Uuid::parse_str("00000000-0000-0000-0000-000000000004").unwrap();
    let second = Uuid::parse_str("00000000-0000-0000-0000-000000000005").unwrap();
    for _ in 0..3 {
        let purchase = Uuid::new_v4();
        sqlx::query!(
            "insert into purchases
                (id, product_id, paid_price, purchaser_id, owner_id, purchased_at)
                values ($1, $2, 0::money, $3, $3, now())",
            purchase,
            first,
            "test:purchase-flow-1",
        )
        .execute(&db)
        .await
        .unwrap();
        sqlx::query!(
            "insert into purchase_transactions
                (purchase_id, seller_id, buyer_id, completed_at, transaction_id)
                values ($1, null, $2, now(), $3)",
            purchase,
            "test:purchase-flow-1",
            Uuid::new_v4(),
        )
        .execute(&db)
        .await
        .unwrap();
    }

    let mut txn = db.begin().await.unwrap();
    assert!(
        reserve_user_purchase_flow(
            &mut txn,
            &["test:purchase-flow-1".to_owned()],
            second,
            &[false]
        )
        .await
        .is_err(),
        "the purchase flow should reject a ticket beyond the activity's per-user limit"
    );
}

#[sqlx::test(fixtures("../fixtures/ticket_capacity.sql"))]
async fn database_rejects_committed_flow_without_state(db: sqlx::PgPool) {
    let db = sqlx_tracing::Pool::from(db);
    let ticket_kind = Uuid::parse_str("00000000-0000-0000-0000-000000000004").unwrap();
    let mut txn = db.begin().await.unwrap();
    sqlx::query!(
        "insert into users_in_purchase_flow (user_id, product_id)
            values ($1, $2)",
        "test:purchase-flow-1",
        ticket_kind,
    )
    .execute(&mut txn.executor())
    .await
    .unwrap();
    assert!(
        txn.commit().await.is_err(),
        "the deferred state constraint should reject a state-less flow"
    );
}

#[sqlx::test(fixtures("../fixtures/ticket_capacity.sql"))]
async fn transfer_groups_include_descendant_members(db: sqlx::PgPool) {
    let ticket_kind = Uuid::parse_str("00000000-0000-0000-0000-000000000004").unwrap();
    let root = Uuid::parse_str("00000000-0000-0000-0000-000000000002").unwrap();
    let child = Uuid::parse_str("00000000-0000-0000-0000-000000000006").unwrap();
    sqlx::query!(
        "insert into groups (id, path, name, description, logo_id)
            values ($1, 'root.child', '{}'::jsonb, '{}'::jsonb, $2)",
        child,
        Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap(),
    )
    .execute(&db)
    .await
    .unwrap();
    sqlx::query!(
        "insert into group_memberships (user_id, group_id) values ($1, $2)",
        "test:purchase-flow-1",
        child,
    )
    .execute(&db)
    .await
    .unwrap();
    sqlx::query!(
        "insert into product_transfer_groups (product_id, group_id)
            values ($1, $2)",
        ticket_kind,
        root,
    )
    .execute(&db)
    .await
    .unwrap();

    ensure_user_may_receive_transferred_ticket(&db, "test:purchase-flow-1", ticket_kind)
        .await
        .unwrap();

    sqlx::query!(
        "delete from product_transfer_groups where product_id = $1",
        ticket_kind,
    )
    .execute(&db)
    .await
    .unwrap();
    assert!(
        ensure_user_may_receive_transferred_ticket(&db, "test:purchase-flow-1", ticket_kind,)
            .await
            .is_err()
    );
}

#[sqlx::test(fixtures("../fixtures/ticket_capacity.sql"))]
async fn cannot_purchase_ticket_after_activity_ends(db: sqlx::PgPool) {
    let ticket_kind = Uuid::parse_str("00000000-0000-0000-0000-000000000004").unwrap();
    let group = Uuid::parse_str("00000000-0000-0000-0000-000000000002").unwrap();
    sqlx::query!(
        "insert into group_memberships (user_id, group_id) values ($1, $2)",
        "test:purchase-flow-1",
        group,
    )
    .execute(&db)
    .await
    .unwrap();
    sqlx::query!(
        "insert into product_allowed_groups (product_id, group_id) values ($1, $2)",
        ticket_kind,
        group,
    )
    .execute(&db)
    .await
    .unwrap();

    ensure_user_may_purchase_ticket(&db, "test:purchase-flow-1", ticket_kind)
        .await
        .unwrap();

    sqlx::query!(
        "update activities set time_end = now() - interval '1 second',
            time_start = now() - interval '1 hour'
        where id = '00000000-0000-0000-0000-000000000003'"
    )
    .execute(&db)
    .await
    .unwrap();

    assert!(
        ensure_user_may_purchase_ticket(&db, "test:purchase-flow-1", ticket_kind)
            .await
            .is_err()
    );
}

/// The purchase listings (`/v1/purchases`, `/v0/tickets`) show what the caller appears in as a
/// buyer, so a transfer has to write the recipient into the history or the ticket vanishes from
/// their wallet.
#[sqlx::test(fixtures("../fixtures/ticket_capacity.sql"))]
async fn transferred_purchase_is_listed_for_recipient_and_sender(db: sqlx::PgPool) {
    let db = sqlx_tracing::Pool::from(db);
    let product = Uuid::parse_str("00000000-0000-0000-0000-000000000004").unwrap();
    let purchase = Uuid::new_v4();
    let paid_with = Uuid::new_v4();
    sqlx::query!(
        "insert into purchases
            (id, product_id, paid_price, purchaser_id, owner_id, purchased_at)
            values ($1, $2, 0::money, $3, $3, now())",
        purchase,
        product,
        "test:purchase-flow-1",
    )
    .execute(&db)
    .await
    .unwrap();
    sqlx::query!(
        "insert into purchase_transactions
            (purchase_id, seller_id, buyer_id, completed_at, transaction_id)
            values ($1, null, $2, now(), $3)",
        purchase,
        "test:purchase-flow-1",
        paid_with,
    )
    .execute(&db)
    .await
    .unwrap();

    let mut txn = db.begin().await.unwrap();
    record_transfer(
        &mut txn,
        purchase,
        "test:purchase-flow-1",
        "test:purchase-flow-2",
    )
    .await
    .unwrap();
    txn.commit().await.unwrap();

    for user in ["test:purchase-flow-1", "test:purchase-flow-2"] {
        let listed = sqlx::query_scalar!(
            r#"select exists (
                select 1 from purchase_transactions history
                where history.purchase_id = $1 and history.buyer_id = $2
            ) as "listed!""#,
            purchase,
            user,
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert!(listed, "{user} should still see the transferred purchase");
    }

    let owner = sqlx::query_scalar!("select owner_id from purchases where id = $1", purchase)
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(owner, "test:purchase-flow-2");

    // The transfer is not a payment: the only paid transaction is still the original one, so
    // receipts and refunds keep resolving to it.
    let payments: Vec<Uuid> = sqlx::query_scalar!(
        r#"select transaction_id as "transaction_id!" from purchase_transactions
            where purchase_id = $1 and transaction_id is not null"#,
        purchase,
    )
    .fetch_all(&db)
    .await
    .unwrap();
    assert_eq!(payments, vec![paid_with]);
}
/// `price_min` adds the cheapest option of each required add-on without a text field; `price_max`
/// adds the most expensive option of every add-on.
#[sqlx::test(fixtures("../fixtures/ticket_capacity.sql"))]
async fn price_range_counts_required_addons_at_their_cheapest(db: sqlx::PgPool) {
    use sqlx::postgres::types::PgMoney;

    let db = sqlx_tracing::Pool::from(db);
    let product = Uuid::parse_str("00000000-0000-0000-0000-000000000004").unwrap();
    let plain = Uuid::parse_str("00000000-0000-0000-0000-000000000005").unwrap();
    sqlx::query!(
        "update product_addon_options set price = $2
        where product_addon_id = (select id from product_addons
            where set_id = $1 and is_base_price)",
        product,
        PgMoney(25_000),
    )
    .execute(&db)
    .await
    .unwrap();
    // (required, has a text field, option prices in öre)
    let addons: [(bool, bool, &[i64]); 5] = [
        (true, false, &[0, 2_000]),
        (true, false, &[5_000, 3_000]),
        (true, true, &[4_000]),
        (false, false, &[1_500]),
        (true, false, &[]),
    ];
    for (idx, (required, has_text_field, prices)) in addons.into_iter().enumerate() {
        let addon = Uuid::new_v4();
        sqlx::query!(
            "insert into product_addons
                (id, set_id, idx, name, multiple_alternatives, has_text_field, required)
            values ($1, $2, $3, '{}'::jsonb, false, $4, $5)",
            addon,
            product,
            i32::try_from(idx).unwrap(),
            has_text_field,
            required,
        )
        .execute(&db)
        .await
        .unwrap();
        sqlx::query!(
            "insert into product_addon_links (product_id, addon_id) values ($1, $2)",
            product,
            addon,
        )
        .execute(&db)
        .await
        .unwrap();
        for (option_idx, price) in prices.iter().enumerate() {
            sqlx::query!(
                "insert into product_addon_options (id, product_addon_id, idx, name, price)
                values ($1, $2, $3, '{}'::jsonb, $4)",
                Uuid::new_v4(),
                addon,
                i32::try_from(option_idx).unwrap(),
                PgMoney(*price),
            )
            .execute(&db)
            .await
            .unwrap();
        }
    }
    let range = |id: Uuid| {
        let db = db.clone();
        async move {
            let row = sqlx::query!(
                r#"select price_min as "price_min!", price_max as "price_max!"
                from product_price_ranges where product_id = $1"#,
                id,
            )
            .fetch_one(&db)
            .await
            .unwrap();
            (row.price_min.0, row.price_max.0)
        }
    };

    // 250 + 0 + 30 (the text-field add-on, the optional one and the empty one add nothing).
    // 250 + 20 + 50 + 40 + 15.
    assert_eq!(range(product).await, (28_000, 37_500));
    assert_eq!(
        range(plain).await,
        (0, 0),
        "no add-ons: the base price both ways"
    );
}
