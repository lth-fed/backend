-- Views backing the compile-time-checked (`sqlx::query!`) tag and news queries. They keep the
-- shared column/predicate definitions in SQL instead of splicing them into query strings with
-- `format!`.

-- The groups whose tags a user can see: a group is visible to a user when it is an ancestor of
-- (or equal to) one of their member groups.
create view user_visible_groups as
select distinct
    membership.user_id,
    creator.id as group_id
from group_memberships membership
inner join groups member_group on member_group.id = membership.group_id
inner join groups creator on creator.path @> member_group.path;

-- Every tag kind shares `(id, owner, title, hidden)`, but `product_tags` names the owner
-- `group_id` and the title `name`.
create view admin_tags as
select 'activity'::text as kind, id, creator_id as owner_id, title, hidden from activity_tags
union all
select 'news', id, creator_id, title, hidden from news_tags
union all
select 'product', id, group_id, name, hidden from product_tags;

-- News posts with their target group and push/questionnaire statistics, for the admin endpoints.
create view admin_news_summaries as
select
    news.id,
    news.target_group_id as group_id,
    groups.path::text as group_path,
    groups.name as group_name,
    news.title,
    news.content,
    news.published_at,
    coalesce(notification.sent, false) as sent,
    coalesce(stats.n_sent, 0)::bigint as n_sent,
    coalesce(stats.n_opened, 0)::bigint as n_opened,
    coalesce(stats.n_dismissed, 0)::bigint as n_dismissed,
    news.questionnaire_product,
    news.questionnaire_product is not null as has_questionnaire,
    coalesce((select count(*) from purchases
        where purchases.product_id = news.questionnaire_product), 0)::bigint as responses
from news
inner join groups on groups.id = news.target_group_id
left join news_push_notifications link on link.news_id = news.id
left join push_notifications notification on notification.id = link.notification_id
left join notification_stats stats on stats.notification_id = notification.id;

-- News posts with their target group, without notification or questionnaire statistics, for the
-- app endpoints.
create view app_news_summaries as
select
    news.id,
    news.target_group_id as group_id,
    groups.path::text as group_path,
    groups.name as group_name,
    news.title,
    news.content,
    news.published_at,
    news.questionnaire_product,
    news.questionnaire_product is not null as has_questionnaire
from news
inner join groups on groups.id = news.target_group_id;
