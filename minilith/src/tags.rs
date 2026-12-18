//! Notification tag APIs: activity tags and news tags, including per-user opt-outs.
//!
//! Tags are owned by the group that created them. A user sees the tags of every group that is an
//! ancestor of (or equal to) one of their direct memberships, i.e. "current group and all parents".

#![allow(
    clippy::module_name_repetitions,
    reason = "`ActivityTag`/`NewsTag` keep the public DTOs unambiguous"
)]

use std::ops::Deref;

use fed_auth_verifier::User;
use minilith_errors::MinilithErrorOptionExt as _;
use poem_openapi::param::Path;
use poem_openapi::payload::Json;
use poem_openapi::{Object, OpenApi};
use uuid::Uuid;

use crate::context::ContextWrapper;
use crate::group::admin::check_direct_adminship;
use crate::{
    DbInternationalizedString as DIS, InternationalizedString as IS, MinilithEndpointError,
    MinilithResult, PgPool,
};

#[derive(Clone, Debug)]
pub struct Router {
    pub context: ContextWrapper,
}

impl Deref for Router {
    type Target = ContextWrapper;

    fn deref(&self) -> &Self::Target {
        &self.context
    }
}

#[derive(Debug, Clone, Object)]
pub struct AppTag {
    pub id: Uuid,
    pub title: IS,
    pub creator_id: Uuid,
    pub creator_path: String,
    /// Whether the caller has opted out of notifications for this tag.
    pub opted_out: bool,
    /// False for tags everyone gets, such as "Important"; opting out of one is refused.
    pub can_opt_out: bool,
}

#[OpenApi(prefix_path = "/v1")]
impl Router {
    /// Activity tags the caller can opt out of.
    ///
    /// # Errors
    ///
    /// AUTH, DB.
    #[oai(path = "/activity-tags", method = "get")]
    async fn activity_tags(&self, user: User) -> MinilithResult<Json<Vec<AppTag>>> {
        Ok(Json(load_activity_tags(&self.db, user.get_id()).await?))
    }

    /// Opt out of notifications for an activity tag.
    ///
    /// # Errors
    ///
    /// AUTH, DB.
    #[oai(path = "/activity-tags/:id/opt-out", method = "put")]
    async fn opt_out_activity_tag(&self, user: User, Path(id): Path<Uuid>) -> MinilithResult<()> {
        let tag = sqlx::query!(
            r#"select
                exists (
                    select 1 from user_visible_groups visible
                    where visible.user_id = $1 and visible.group_id = tag.creator_id
                ) as "visible!",
                tag.can_opt_out
            from activity_tags tag
            where tag.id = $2"#,
            user.get_id(),
            id,
        )
        .fetch_optional(&self.db)
        .await?
        .wrap_err_not_found()?;
        if !tag.visible {
            return Err(MinilithEndpointError::unauthorized("unknown tag", ""));
        }
        if !tag.can_opt_out {
            return Err(MinilithEndpointError::bad_user_input(
                "tag can't be opted out of",
                "",
                "everyone gets this tag",
                "id",
            ));
        }
        sqlx::query!(
            "insert into activity_opt_out_tags (user_id, tag_id) values ($1, $2)
            on conflict do nothing",
            user.get_id(),
            id,
        )
        .execute(&self.db)
        .await?;
        Ok(())
    }

    /// Start receiving notifications for an activity tag again.
    ///
    /// # Errors
    ///
    /// AUTH, DB.
    #[oai(path = "/activity-tags/:id/opt-out", method = "delete")]
    async fn opt_in_activity_tag(&self, user: User, Path(id): Path<Uuid>) -> MinilithResult<()> {
        sqlx::query!(
            "delete from activity_opt_out_tags where user_id = $1 and tag_id = $2",
            user.get_id(),
            id,
        )
        .execute(&self.db)
        .await?;
        Ok(())
    }

    /// News tags the caller can opt out of.
    ///
    /// # Errors
    ///
    /// AUTH, DB.
    #[oai(path = "/news-tags", method = "get")]
    async fn news_tags(&self, user: User) -> MinilithResult<Json<Vec<AppTag>>> {
        Ok(Json(load_news_tags(&self.db, user.get_id()).await?))
    }

    /// Opt out of push notifications for a news tag.
    ///
    /// # Errors
    ///
    /// AUTH, DB.
    #[oai(path = "/news-tags/:id/opt-out", method = "put")]
    async fn opt_out_news_tag(&self, user: User, Path(id): Path<Uuid>) -> MinilithResult<()> {
        let tag = sqlx::query!(
            r#"select
                exists (
                    select 1 from user_visible_groups visible
                    where visible.user_id = $1 and visible.group_id = tag.creator_id
                ) as "visible!",
                tag.can_opt_out
            from news_tags tag
            where tag.id = $2"#,
            user.get_id(),
            id,
        )
        .fetch_optional(&self.db)
        .await?
        .wrap_err_not_found()?;
        if !tag.visible {
            return Err(MinilithEndpointError::unauthorized("unknown tag", ""));
        }
        if !tag.can_opt_out {
            return Err(MinilithEndpointError::bad_user_input(
                "tag can't be opted out of",
                "",
                "everyone gets this tag",
                "id",
            ));
        }
        sqlx::query!(
            "insert into news_push_opt_out_tags (user_id, tag_id) values ($1, $2)
            on conflict do nothing",
            user.get_id(),
            id,
        )
        .execute(&self.db)
        .await?;
        Ok(())
    }

    /// Start receiving push notifications for a news tag again.
    ///
    /// # Errors
    ///
    /// AUTH, DB.
    #[oai(path = "/news-tags/:id/opt-out", method = "delete")]
    async fn opt_in_news_tag(&self, user: User, Path(id): Path<Uuid>) -> MinilithResult<()> {
        sqlx::query!(
            "delete from news_push_opt_out_tags where user_id = $1 and tag_id = $2",
            user.get_id(),
            id,
        )
        .execute(&self.db)
        .await?;
        Ok(())
    }
}

/// Admin tag management for a group's own tags (the Tags tab). Inherited tags are picked in the
/// news/activity/product editors, not edited here.
#[derive(Clone, Debug)]
pub struct AdminRouter {
    pub context: ContextWrapper,
}

impl Deref for AdminRouter {
    type Target = ContextWrapper;

    fn deref(&self) -> &Self::Target {
        &self.context
    }
}

#[derive(Debug, Clone, Object)]
pub struct AdminTag {
    pub id: Uuid,
    pub creator_id: Uuid,
    pub creator_path: String,
    pub title: IS,
    pub hidden: bool,
}

#[derive(Debug, Object)]
pub struct PutAdminTag {
    /// The group that owns the tag; must be directly administered by the caller.
    pub creator_id: Uuid,
    pub title: IS,
}

/// Every tag kind shares `(id, owner, title, hidden)`, but `product_tags` names the owner
/// `group_id` and the title `name`. The `admin_tags` view unifies the three tables for reading;
/// the writes (no view is updatable) match on the kind. Tags are hidden instead of deleted, so
/// existing assignments and opt-outs stay valid.
#[derive(Clone, Copy)]
enum TagKind {
    Activity,
    News,
    Product,
}

impl TagKind {
    fn from_query(kind: &str) -> MinilithResult<Self> {
        Ok(match kind {
            "activity" => Self::Activity,
            "news" => Self::News,
            "product" => Self::Product,
            _ => {
                return Err(MinilithEndpointError::bad_user_input(
                    "unknown tag kind",
                    "",
                    "kind must be activity, news or product",
                    "kind",
                ));
            }
        })
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Activity => "activity",
            Self::News => "news",
            Self::Product => "product",
        }
    }
}

#[OpenApi(prefix_path = "/v0/admin")]
impl AdminRouter {
    /// Lists the tags a group itself owns, including hidden ones, for the group's Tags tab.
    ///
    /// # Errors
    ///
    /// `AUTH`, `DB`, `BAD_REQUEST` (unknown kind).
    #[oai(path = "/groups/:group_id/tags/:kind", method = "get")]
    async fn list_group_tags(
        &self,
        user: User,
        Path(group_id): Path<Uuid>,
        Path(kind): Path<String>,
    ) -> MinilithResult<Json<Vec<AdminTag>>> {
        check_direct_adminship(&self.db, user.get_id(), group_id).await?;
        let kind = TagKind::from_query(&kind)?;
        let rows = sqlx::query!(
            r#"select tag.id as "id!", tag.owner_id as "owner_id!",
                tag.title as "title!: DIS", tag.hidden as "hidden!",
                creator.path::text as "creator_path!"
            from admin_tags tag
            inner join groups creator on creator.id = tag.owner_id
            where tag.owner_id = $1 and tag.kind = $2
            order by tag.title->>'en'"#,
            group_id,
            kind.as_str(),
        )
        .fetch_all(&self.db)
        .await?;
        let tags = rows
            .into_iter()
            .map(|row| AdminTag {
                id: row.id,
                creator_id: row.owner_id,
                creator_path: row.creator_path,
                title: row.title.0,
                hidden: row.hidden,
            })
            .collect();
        Ok(Json(tags))
    }

    /// Creates or renames a tag owned by a group the caller directly administers.
    ///
    /// # Errors
    ///
    /// `AUTH`, `DB`, `BAD_REQUEST` (unknown kind), `NOT_FOUND` (tag exists under another group).
    #[oai(path = "/tags/:kind/:id", method = "put")]
    async fn put_tag(
        &self,
        user: User,
        Path(kind): Path<String>,
        Path(id): Path<Uuid>,
        Json(body): Json<PutAdminTag>,
    ) -> MinilithResult<Json<AdminTag>> {
        check_direct_adminship(&self.db, user.get_id(), body.creator_id).await?;
        let kind = TagKind::from_query(&kind)?;
        // Ownership can't change: a tag id owned by another group is refused by the WHERE.
        match kind {
            TagKind::Activity => {
                sqlx::query!(
                    "insert into activity_tags (id, creator_id, title) values ($1, $2, $3)
                on conflict (id) do update set title = excluded.title
                where activity_tags.creator_id = excluded.creator_id",
                    id,
                    body.creator_id,
                    body.title.to_json_value(),
                )
                .execute(&self.db)
                .await?
            }
            TagKind::News => {
                sqlx::query!(
                    "insert into news_tags (id, creator_id, title) values ($1, $2, $3)
                on conflict (id) do update set title = excluded.title
                where news_tags.creator_id = excluded.creator_id",
                    id,
                    body.creator_id,
                    body.title.to_json_value(),
                )
                .execute(&self.db)
                .await?
            }
            TagKind::Product => {
                sqlx::query!(
                    "insert into product_tags (id, group_id, name) values ($1, $2, $3)
                on conflict (id) do update set name = excluded.name
                where product_tags.group_id = excluded.group_id",
                    id,
                    body.creator_id,
                    body.title.to_json_value(),
                )
                .execute(&self.db)
                .await?
            }
        };
        let row = sqlx::query!(
            r#"select tag.id as "id!", tag.owner_id as "owner_id!",
                tag.title as "title!: DIS", tag.hidden as "hidden!",
                creator.path::text as "creator_path!"
            from admin_tags tag
            inner join groups creator on creator.id = tag.owner_id
            where tag.kind = $1 and tag.id = $2"#,
            kind.as_str(),
            id,
        )
        .fetch_optional(&self.db)
        .await?
        .wrap_err_not_found()?;
        Ok(Json(AdminTag {
            id: row.id,
            creator_id: row.owner_id,
            creator_path: row.creator_path,
            title: row.title.0,
            hidden: row.hidden,
        }))
    }

    /// Hides a tag so it can no longer be picked. Tags are never removed, because existing
    /// assignments and opt-outs reference them.
    ///
    /// # Errors
    ///
    /// `AUTH`, `DB`, `BAD_REQUEST` (unknown kind), `NOT_FOUND`.
    #[oai(path = "/tags/:kind/:id/hidden", method = "put")]
    async fn hide_tag(
        &self,
        user: User,
        Path(kind): Path<String>,
        Path(id): Path<Uuid>,
        Json(hidden): Json<bool>,
    ) -> MinilithResult<()> {
        let kind = TagKind::from_query(&kind)?;
        let creator_id = sqlx::query_scalar!(
            r#"select owner_id as "owner_id!" from admin_tags where kind = $1 and id = $2"#,
            kind.as_str(),
            id,
        )
        .fetch_optional(&self.db)
        .await?
        .wrap_err_not_found()?;
        check_direct_adminship(&self.db, user.get_id(), creator_id).await?;
        match kind {
            TagKind::Activity => {
                sqlx::query!(
                    "update activity_tags set hidden = $2 where id = $1",
                    id,
                    hidden,
                )
                .execute(&self.db)
                .await?
            }
            TagKind::News => {
                sqlx::query!("update news_tags set hidden = $2 where id = $1", id, hidden,)
                    .execute(&self.db)
                    .await?
            }
            TagKind::Product => {
                sqlx::query!(
                    "update product_tags set hidden = $2 where id = $1",
                    id,
                    hidden,
                )
                .execute(&self.db)
                .await?
            }
        };
        Ok(())
    }
}
/// The activity tags `user_id` can see, with whether they opted out of each.
pub(crate) async fn load_activity_tags(db: &PgPool, user_id: &str) -> sqlx::Result<Vec<AppTag>> {
    let rows = sqlx::query!(
        r#"select tag.id, tag.title as "title!: DIS", tag.creator_id,
            creator.path::text as "creator_path!",
            exists (
                select 1 from activity_opt_out_tags opt_out
                where opt_out.user_id = $1 and opt_out.tag_id = tag.id
            ) as "opted_out!",
            tag.can_opt_out
        from activity_tags tag
        inner join groups creator on creator.id = tag.creator_id
        where exists (
            select 1 from user_visible_groups visible
            where visible.user_id = $1 and visible.group_id = tag.creator_id
        )
        order by tag.title->>'en'"#,
        user_id,
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| AppTag {
            id: row.id,
            title: row.title.0,
            creator_id: row.creator_id,
            creator_path: row.creator_path,
            opted_out: row.opted_out,
            can_opt_out: row.can_opt_out,
        })
        .collect())
}

/// The news tags `user_id` can see, with whether they opted out of each.
pub(crate) async fn load_news_tags(db: &PgPool, user_id: &str) -> sqlx::Result<Vec<AppTag>> {
    let rows = sqlx::query!(
        r#"select tag.id, tag.title as "title!: DIS", tag.creator_id,
            creator.path::text as "creator_path!",
            exists (
                select 1 from news_push_opt_out_tags opt_out
                where opt_out.user_id = $1 and opt_out.tag_id = tag.id
            ) as "opted_out!",
            tag.can_opt_out
        from news_tags tag
        inner join groups creator on creator.id = tag.creator_id
        where exists (
            select 1 from user_visible_groups visible
            where visible.user_id = $1 and visible.group_id = tag.creator_id
        )
        order by tag.title->>'en'"#,
        user_id,
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| AppTag {
            id: row.id,
            title: row.title.0,
            creator_id: row.creator_id,
            creator_path: row.creator_path,
            opted_out: row.opted_out,
            can_opt_out: row.can_opt_out,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[sqlx::test(fixtures("notification_history", "notification_preferences"))]
    async fn lists_the_tags_a_user_can_see_with_their_opt_outs(db: sqlx::PgPool) {
        let db = sqlx_tracing::Pool::from(db);
        sqlx::query!(
            "update activity_tags set can_opt_out = false
            where id = '60000000-0000-0000-0000-000000000001'"
        )
        .execute(&db)
        .await
        .unwrap();

        let tags = load_activity_tags(&db, "important-off").await.unwrap();
        let summary: Vec<(String, bool, bool)> = tags
            .into_iter()
            .map(|tag| {
                (
                    tag.title.resolve_intl("en", "").to_owned(),
                    tag.opted_out,
                    tag.can_opt_out,
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                ("Important".to_owned(), true, false),
                ("Party".to_owned(), false, true),
            ]
        );

        let news = load_news_tags(&db, "eligible").await.unwrap();
        let opted_out: Vec<bool> = news.iter().map(|tag| tag.opted_out).collect();
        assert_eq!(opted_out, vec![true]);
    }
}
