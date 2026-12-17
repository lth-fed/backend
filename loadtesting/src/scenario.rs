//! Builds the scenario a run needs, over the admin API: a test group, an
//! activity whose base ticket is converted into a real ticket, and the extra
//! ticket kinds that share its `sales_start`.
//!
//! Everything shares one activity and one `sales_start`, so Minilith draws them
//! as a single release group: the extra kinds first, then their leftovers are
//! pushed down into the base ticket. That is the code path this tool exists to
//! exercise.

use std::sync::Arc;

use time::OffsetDateTime;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::admin::{
    AdminClient, I18n, PutActivity, PutGroup, PutLocation, PutProduct, Timestamp, i18n,
};
use crate::error::{Result, ResultContext as _, error};

/// Membership grants are one admin request per generated account.
const MEMBERSHIP_CONCURRENCY: usize = 32;

/// The base ticket plus the `--kinds` extra kinds, in queue preference order
/// (the base ticket first).
#[derive(Clone, Debug)]
pub struct Kind {
    pub product_id: Uuid,
    pub label: String,
    pub initial_stock: i32,
}

#[derive(Debug)]
pub struct Scenario {
    pub group_id: Uuid,
    pub group_path: String,
    pub activity_id: Uuid,
    pub kinds: Vec<Kind>,
}

impl Scenario {
    #[must_use]
    pub fn product_ids(&self) -> Vec<Uuid> {
        self.kinds.iter().map(|kind| kind.product_id).collect()
    }
}

#[derive(Debug)]
pub struct ScenarioRequest<'a> {
    /// A group the admin token's user directly administers and that has a sales target.
    pub creator_group_path: &'a str,
    pub release_at: OffsetDateTime,
    pub extra_kinds: usize,
    pub stock_per_kind: i32,
}

#[allow(
    clippy::too_many_lines,
    reason = "the scenario is one ordered sequence of admin calls and easier to audit in one place"
)]
pub async fn create(admin: &AdminClient, request: &ScenarioRequest<'_>) -> Result<Scenario> {
    let targets = admin.sales_targets().await?;
    let target = targets
        .iter()
        .find(|target| target.group_path == request.creator_group_path)
        .ok_or_else(|| {
            let available: Vec<&str> = targets
                .iter()
                .map(|target| target.group_path.as_str())
                .collect();
            error(format!(
                "the admin token does not directly administer a group with a sales target at {}, available: {available:?}",
                request.creator_group_path
            ))
        })?;
    let creator_group_id = target.group_id;
    let sales_target_id = target.id;

    let image_id = admin.upload_image().await?;
    println!("image: {image_id}");

    let group_id = Uuid::new_v4();
    let suffix: String = Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(8)
        .collect();
    let group_path = format!("{}.loadtest_{suffix}", request.creator_group_path);
    admin
        .put_group(
            group_id,
            &PutGroup {
                path: group_path.clone(),
                name: i18n("Load test"),
                description: i18n("Throwaway group created by the load tester"),
                propagate_member_visibility_access: false,
                parent_members_can_join: false,
                logo_id: image_id,
            },
        )
        .await?;

    let activity_id = Uuid::new_v4();
    let title = i18n("Load test activity");
    let description = i18n("Throwaway activity created by the load tester");
    admin
        .put_activity(
            activity_id,
            &PutActivity {
                responsible_name: "Load test".to_owned(),
                responsible_contact: "mailto:loadtest@example.invalid".to_owned(),
                sales_target_group_id: creator_group_id,
                title,
                description: description.clone(),
                location: PutLocation {
                    name: None,
                    directions: None,
                    coordinate_wgs84: None,
                    url: None,
                },
                time_start: Timestamp(request.release_at - time::Duration::HOUR),
                time_end: Timestamp(request.release_at + time::Duration::DAY),
                image_id,
                is_hidden: true,
                is_hidden_for_other_admins: false,
                max_tickets_per_user: 1,
                stock_group_id: None,
                host_ids: Vec::new(),
            },
        )
        .await?;
    println!("activity: {activity_id}");

    let base_ticket = admin.activity(activity_id).await?.base_ticket;

    // The base ticket starts as an `activity_visibility` placeholder. Converting
    // it into a `ticket` makes it part of the release group (the release only
    // draws `ticket` kinds) and gives it the stock the leftovers land in.
    let mut product_ids = vec![base_ticket];
    product_ids.extend((0..request.extra_kinds).map(|_| Uuid::new_v4()));

    let mut kinds = Vec::with_capacity(product_ids.len());
    for (index, product_id) in product_ids.into_iter().enumerate() {
        let label = if index == 0 {
            "base".to_owned()
        } else {
            format!("kind {index}")
        };
        admin
            .put_product(
                product_id,
                &PutProduct {
                    kind: "ticket",
                    group_id,
                    sales_target_id,
                    image_id: None,
                    name: product_name(&label),
                    description: description.clone(),
                    price: 0,
                    sales_stock: Some(request.stock_per_kind),
                    stock_real: 0,
                    stock_unit: "st".to_owned(),
                    stock_price: 0,
                    bookkeeping_tag_ids: Vec::new(),
                    bookkeeping_prices: Vec::new(),
                    max_uses: 1,
                    sales_start: Timestamp(request.release_at),
                    sales_stop: Timestamp(request.release_at + time::Duration::HOUR),
                    resale_start: Timestamp(request.release_at),
                    resale_stop: Timestamp(request.release_at + time::Duration::HOUR),
                    store_general_sales: false,
                    store_online_self_serve: false,
                    store_internal_id: None,
                    store_alcohol_by_volume: None,
                    ui_specialization: String::new(),
                    tickets_guaranteed: false,
                    tickets_require_other: false,
                    activity_ids: vec![activity_id],
                    transfer_group_ids: vec![group_id],
                    allowed_group_ids: vec![group_id],
                    addon_ids: Vec::new(),
                },
            )
            .await?;
        kinds.push(Kind {
            product_id,
            label,
            initial_stock: request.stock_per_kind,
        });
    }

    Ok(Scenario {
        group_id,
        group_path,
        activity_id,
        kinds,
    })
}

fn product_name(label: &str) -> I18n {
    i18n(&format!("Load test activity {label}"))
}

/// Adds every generated account as a direct member of the scenario's group. One
/// request per account, `MEMBERSHIP_CONCURRENCY` at a time.
pub async fn grant_memberships(
    admin: &AdminClient,
    group_id: Uuid,
    user_ids: &[String],
) -> Result<()> {
    let semaphore = Arc::new(Semaphore::new(MEMBERSHIP_CONCURRENCY));
    let mut tasks = JoinSet::new();
    for user_id in user_ids {
        let permit = Arc::clone(&semaphore)
            .acquire_owned()
            .await
            .context("acquire a membership permit")?;
        let admin = admin.clone();
        let user_id = user_id.clone();
        tasks.spawn(async move {
            let _permit = permit;
            admin.put_member(group_id, &user_id).await
        });
    }

    let mut failures = Vec::new();
    while let Some(result) = tasks.join_next().await {
        match result {
            Ok(Ok(())) => {}
            Ok(Err(source)) => failures.push(source.to_string()),
            Err(source) => failures.push(source.to_string()),
        }
    }
    if let Some(first) = failures.first() {
        return Err(error(format!(
            "{} membership grants failed, first: {first}",
            failures.len()
        )));
    }

    let members: std::collections::HashSet<String> = admin
        .members(group_id)
        .await?
        .into_iter()
        .map(|member| member.user_id)
        .collect();
    let missing = user_ids
        .iter()
        .filter(|user_id| !members.contains(*user_id))
        .count();
    if missing != 0 {
        return Err(error(format!(
            "{missing} of {} generated accounts are not members of the scenario group",
            user_ids.len()
        )));
    }
    Ok(())
}
