-- External users are invited to individual activities through `product_buyers`; they are not
-- group members. Remove any memberships created for them, then drop the `specific` flag.
delete from group_memberships
where user_id like 'x-external-temporary:%';

-- The notification recipient view read `group_memberships.specific`, so recreate it without it.
drop view notification_recipients;
alter table "public"."group_memberships" drop column "specific";

create view notification_recipients as
with eligible as (
    -- ticket release: members of the groups allowed to buy the ticket (and their descendants),
    -- muted with the ticket's activity
    select
        release_notification.notification_id,
        group_memberships.user_id,
        coalesce(
            (
                select bool_or(follows_activity(group_memberships.user_id, assignment.activity_id))
                from product_activity_assignments assignment
                where assignment.product_id = release_notification.ticket_id
            ),
            true
        ) as receives
    from ticket_release_push_notifications release_notification
    inner join product_allowed_groups
        on product_allowed_groups.product_id = release_notification.ticket_id
    inner join groups allowed_group
        on allowed_group.id = product_allowed_groups.group_id
    inner join groups member_group
        on allowed_group.path @> member_group.path
    inner join group_memberships
        on group_memberships.group_id = member_group.id

    union all

    -- everyone who owns a product for the activity; can't be muted
    select
        purchased_notification.notification_id,
        purchases.owner_id,
        true
    from purchased_ticket_push_notifications purchased_notification
    inner join activities activity
        on activity.id = purchased_notification.activity_id and not activity.is_hidden
    inner join purchases
        on purchases.activity_id = purchased_notification.activity_id

    union all

    -- everyone who can see the activity: members of the groups allowed to buy one of its products
    select
        activity_notification.notification_id,
        group_memberships.user_id,
        follows_activity(group_memberships.user_id, activity_notification.activity_id)
    from activity_push_notifications activity_notification
    inner join activities activity
        on activity.id = activity_notification.activity_id and not activity.is_hidden
    inner join product_activity_assignments assignment
        on assignment.activity_id = activity_notification.activity_id
    inner join product_allowed_groups
        on product_allowed_groups.product_id = assignment.product_id
    inner join groups allowed_group
        on allowed_group.id = product_allowed_groups.group_id
    inner join groups member_group
        on allowed_group.path @> member_group.path
    inner join group_memberships
        on group_memberships.group_id = member_group.id

    union all

    -- the activity's followers
    select
        activity_notification.notification_id,
        activity_followers.user_id,
        true
    from activity_push_notifications activity_notification
    inner join activities activity
        on activity.id = activity_notification.activity_id and not activity.is_hidden
    inner join activity_followers
        on activity_followers.activity_id = activity_notification.activity_id
    where activity_followers.follow

    union all

    -- people who are guaranteed / invited to buy something for the activity
    select
        activity_notification.notification_id,
        product_buyers.user_id,
        follows_activity(product_buyers.user_id, activity_notification.activity_id)
    from activity_push_notifications activity_notification
    inner join activities activity
        on activity.id = activity_notification.activity_id and not activity.is_hidden
    inner join product_buyers
        on product_buyers.activity_id = activity_notification.activity_id

    union all

    -- members of a hosting group (and descendants)
    select
        activity_notification.notification_id,
        group_memberships.user_id,
        follows_activity(group_memberships.user_id, activity_notification.activity_id)
    from activity_push_notifications activity_notification
    inner join activities activity
        on activity.id = activity_notification.activity_id and not activity.is_hidden
    inner join activity_hosts
        on activity_hosts.activity_id = activity_notification.activity_id
    inner join groups host_group
        on host_group.id = activity_hosts.group_id
    inner join groups member_group
        on host_group.path @> member_group.path
    inner join group_memberships
        on group_memberships.group_id = member_group.id

    union all

    -- the random sample of everyone else who can see the activity
    select
        activity_notification.notification_id,
        activity_push_random_selected.user_id,
        follows_activity(activity_push_random_selected.user_id, activity_notification.activity_id)
    from activity_push_notifications activity_notification
    inner join activities activity
        on activity.id = activity_notification.activity_id and not activity.is_hidden
    inner join activity_push_random_selected
        on activity_push_random_selected.activity_id = activity_notification.activity_id

    union all

    -- news: members of the target group (and descendants), muted by news tag
    select
        news_notification.notification_id,
        group_memberships.user_id,
        wants_news(group_memberships.user_id, news.id)
    from news_push_notifications news_notification
    inner join news on news.id = news_notification.news_id
    inner join groups target_group on target_group.id = news.target_group_id
    inner join groups member_group on target_group.path @> member_group.path
    inner join group_memberships
        on group_memberships.group_id = member_group.id
)
select notification_id, user_id, bool_or(receives) as receives
from eligible
group by notification_id, user_id;
