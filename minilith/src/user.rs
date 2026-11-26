use std::ops::Deref;

use fed_auth_verifier::{User, callbacks::AuthCallbackDataV1};
use minilith_errors::{MinilithEndpointError, MinilithErrorOptionExt as _};
use poem_openapi::payload::Response;
use poem_openapi::{Enum, Object, OpenApi, payload::Json};
use sqlx::types::Uuid;
use sqlx::types::time::OffsetDateTime;

use crate::context::ContextWrapper;
use crate::group::Path;
use crate::{DbInternationalizedString as DIS, InternationalizedString, MinilithResult};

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
#[derive(Object)]
struct MyGroup {
    id: Uuid,
    path: Path,
    name: InternationalizedString,
    description: InternationalizedString,
    logo_url: String,
}

#[derive(Object)]
struct Me {
    id: String,
    name: String,
    language: String,
    creation: OffsetDateTime,
    groups: Vec<MyGroup>,
    /// Groups this user directly administers.
    admin_group_ids: Vec<Uuid>,
    /// The user's saved dietary preferences as free text with one preference per line, which the
    /// apps fill into a product's dietary-preferences add-on (`Addon::is_dietary_preferences`).
    /// `None` until the user answers (the apps then ask), empty when they have none.
    dietary_preferences: Option<String>,
}

/// At most this many lines, each at most [`MAX_DIETARY_LINE_CHARS`] characters.
const MAX_DIETARY_LINES: usize = 20;
const MAX_DIETARY_LINE_CHARS: usize = 200;

/// Body of `PATCH /v0/user`. Omitted and `null` fields keep their current value.
#[derive(Debug, Object)]
struct PutMe {
    /// Preferred language; must be non-empty & consist of "0-9a-z-".
    language: Option<String>,
    /// Free-text preferences with one preference per line. Empty clears the lines but keeps the
    /// answer (the apps then know the user has none); use `DELETE /v0/user/dietary-preferences`
    /// to withdraw consent entirely.
    dietary_preferences: Option<String>,
}

impl Router {
    fn validate_language(language: &str) -> MinilithResult<()> {
        if language.is_empty()
            || language.len() > 35
            || !language
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return Err(MinilithEndpointError::bad_frontend_code(
                "invalid language: too long or empty or invalid characters",
                "language",
            ));
        }
        Ok(())
    }

    /// Normalises one preference per line: trim, drop blank lines and reject pathological input.
    fn normalize_dietary_preferences(preferences: &str) -> MinilithResult<String> {
        let lines: Vec<&str> = preferences
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        if lines.len() > MAX_DIETARY_LINES
            || lines
                .iter()
                .any(|line| line.chars().count() > MAX_DIETARY_LINE_CHARS)
        {
            return Err(MinilithEndpointError::bad_frontend_code(
                "invalid dietary preferences: too many lines or a line too long",
                "dietary_preferences",
            ));
        }
        Ok(lines.join("\n"))
    }

    /// Reads the encrypted preferences. Values saved by the first version of this field were a
    /// JSON array; accept those too so an app upgrade does not lose them.
    fn decrypt_dietary_preferences(&self, encrypted: Vec<u8>) -> MinilithResult<String> {
        let value = self
            .decrypt_string(encrypted)
            .wrap_err_encryption("USER_ME_DIETARY_PREFERENCES")?;
        if value.trim_start().starts_with('[')
            && let Ok(lines) = serde_json::from_str::<Vec<String>>(&value)
        {
            return Ok(lines.join("\n"));
        }
        Ok(value)
    }
}

#[derive(Debug, Object)]
struct Notification {
    id: Uuid,
    activity_id: Option<Uuid>,
    sender: InternationalizedString,
    title: InternationalizedString,
    content: InternationalizedString,
    send_at: OffsetDateTime,
}

async fn load_notification_history(
    db: &crate::PgPool,
    user_id: &str,
) -> Result<Vec<Notification>, sqlx::Error> {
    let notifications = crate::push_notifications::load_notification_history(db, user_id).await?;
    Ok(notifications
        .into_iter()
        .map(|notification| Notification {
            id: notification.id,
            activity_id: notification.activity_id,
            sender: notification.sender.0,
            title: notification.title.0,
            content: notification.content.0,
            send_at: notification.send_at,
        })
        .collect())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Enum, sqlx::Type)]
#[oai(rename_all = "lowercase")]
enum NotificationLevel {
    None,
    All,
}

#[derive(Debug, Object)]
struct GroupSetting {
    group_id: Uuid,
    visible: bool,
    notification_level: NotificationLevel,
}
#[derive(Debug, Object)]
struct ActivitySetting {
    activity_id: Uuid,
    follow: bool,
}

#[derive(Debug, Object)]
struct ActivityNotificationState {
    activity_id: Uuid,
    /// Whether the user gets the activity's general news: their own choice for it, otherwise yes
    /// unless they opted out of every tag the activity carries.
    follow: bool,
    /// News for ticket holders reaches them whatever `follow` says.
    holds_ticket: bool,
}

#[OpenApi(prefix_path = "/v0/user")]
impl Router {
    /// Lists notifications from the last six months that the user is currently eligible to
    /// receive according to their memberships and notification settings.
    ///
    /// # Errors
    ///
    /// AUTH, DB.
    #[oai(path = "/push_notifications", method = "get")]
    async fn notifications(&self, user: User) -> MinilithResult<Json<Vec<Notification>>> {
        let notifications = load_notification_history(&self.db, user.get_id()).await?;
        Ok(Json(notifications))
    }

    /// # Errors
    ///
    /// AUTH, DB, ENC.
    #[oai(path = "/", method = "get")]
    async fn me(&self, user: User) -> MinilithResult<Json<Me>> {
        let groups = sqlx::query!(
            r#"select
                groups.id, path as "path!: Path",
                name as "name!: DIS",
                description as "description!: DIS",
                url as logo_url from group_memberships 
            inner join groups on
                groups.id = group_memberships.group_id 
            inner join images logo on
                logo.id = groups.logo_id
            where user_id = $1
                and deleted = false"#,
            user.get_id()
        )
        .map(|group| MyGroup {
            id: group.id,
            path: group.path,
            name: group.name.0,
            description: group.description.0,
            logo_url: group.logo_url,
        })
        .fetch_all(&self.db)
        .await?;

        let user = sqlx::query!("select * from users where id = ($1)", user.get_id())
            .fetch_optional(&self.db)
            .await?
            .wrap_err_internal(
                "Your user object doesn't exist. Try logging out and then in again.",
            )?;

        let admin_group_ids = sqlx::query_scalar!(
            "select group_id from group_adminships where user_id = $1 order by group_id",
            user.id,
        )
        .fetch_all(&self.db)
        .await?;

        let dietary_preferences = user
            .dietary_preferences
            .map(|encrypted| self.decrypt_dietary_preferences(encrypted))
            .transpose()?;

        Ok(Json(Me {
            id: user.id,
            name: self
                .decrypt_string(user.name)
                .wrap_err_encryption("USER_ME_NAME")?,
            language: self
                .decrypt_string(user.language)
                .wrap_err_encryption("USER_ME_LANG")?,
            creation: user.creation,
            groups,
            admin_group_ids,
            dietary_preferences,
        }))
    }

    /// Updates the signed-in user's profile. Omitted or `null` fields keep their current value.
    ///
    /// `dietary_preferences` is free text with one preference per line (`\n` separated), matching
    /// the text recorded for a dietary-preferences add-on. It is health or religious data under
    /// GDPR art. 9, so apps save it only with the user's explicit consent.
    ///
    /// # Errors
    ///
    /// AUTH, DB. BAD (`language`, `dietary_preferences`) for invalid input.
    #[oai(path = "/", method = "patch")]
    async fn update_me(&self, user: User, Json(body): Json<PutMe>) -> MinilithResult<()> {
        if let Some(language) = &body.language {
            Self::validate_language(language)?;
        }
        let dietary_preferences = body
            .dietary_preferences
            .as_deref()
            .map(Self::normalize_dietary_preferences)
            .transpose()?;

        let mut txn = self.db.begin().await?;
        if let Some(language) = body.language {
            sqlx::query!(
                "update users set language = $1 where id = $2",
                self.encrypt(&language),
                user.get_id(),
            )
            .execute(&mut txn.executor())
            .await?;
        }
        if let Some(preferences) = dietary_preferences {
            sqlx::query!(
                "update users set dietary_preferences = $1 where id = $2",
                self.encrypt(&preferences),
                user.get_id(),
            )
            .execute(&mut txn.executor())
            .await?;
        }
        txn.commit().await?;
        Ok(())
    }

    /// Deprecated: use `PATCH /v0/user` instead. Saves the user's dietary preferences as free text
    /// with one preference per line. They are health or religious data (GDPR art. 9), so apps save
    /// them only with the user's explicit consent. Lines are trimmed; blank ones are dropped.
    ///
    /// # Errors
    ///
    /// AUTH, DB. BAD (`dietary_preferences`) for more than 20 lines or a line over 200 characters.
    #[oai(path = "/dietary-preferences", method = "put")]
    async fn update_dietary_preferences(
        &self,
        user: User,
        Json(preferences): Json<String>,
    ) -> MinilithResult<()> {
        let preferences = Self::normalize_dietary_preferences(&preferences)?;
        sqlx::query!(
            "update users set dietary_preferences = $1 where id = $2",
            self.encrypt(&preferences),
            user.get_id(),
        )
        .execute(&self.db)
        .await?;
        Ok(())
    }

    /// Deletes the user's dietary preferences, withdrawing consent to keep them. The apps ask
    /// again before the next purchase that has a dietary-preferences add-on. Purchases already
    /// made keep the text they were bought with.
    ///
    /// # Errors
    ///
    /// AUTH, DB.
    #[oai(path = "/dietary-preferences", method = "delete")]
    async fn delete_dietary_preferences(&self, user: User) -> MinilithResult<()> {
        sqlx::query!(
            "update users set dietary_preferences = null where id = $1",
            user.get_id(),
        )
        .execute(&self.db)
        .await?;
        Ok(())
    }

    /// Deprecated: use `PATCH /v0/user` instead. Stores the user's preferred language. It must be
    /// non-empty & consist of "0-9a-z-".
    ///
    /// # Errors
    ///
    /// AUTH, DB. BAD (`language`) for invalid input.
    #[oai(path = "/language", method = "put")]
    async fn update_language(
        &self,
        user: User,
        Json(language): Json<String>,
    ) -> MinilithResult<()> {
        Self::validate_language(&language)?;
        sqlx::query!(
            "update users set language = $1 where id = $2",
            self.encrypt(&language),
            user.get_id(),
        )
        .execute(&self.db)
        .await?;
        Ok(())
    }

    /// Deprecated: no-ops kept for older clients. Activity filtering happens on the client.
    ///
    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/group-settings", method = "get")]
    #[allow(clippy::unused_async, reason = "kept async for the OpenAPI signature")]
    async fn group_settings(&self, _user: User) -> MinilithResult<Json<Vec<GroupSetting>>> {
        Ok(Json(Vec::new()))
    }

    /// Deprecated: no-op kept for older clients.
    ///
    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/group-settings", method = "put")]
    #[allow(clippy::unused_async, reason = "kept async for the OpenAPI signature")]
    async fn update_group_setting(
        &self,
        _user: User,
        Json(_body): Json<GroupSetting>,
    ) -> MinilithResult<()> {
        Ok(())
    }

    /// Deprecated: no-op kept for older clients.
    ///
    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/group-settings/:group_id", method = "delete")]
    #[allow(clippy::unused_async, reason = "kept async for the OpenAPI signature")]
    async fn delete_group_setting(
        &self,
        _user: User,
        _group_id: poem_openapi::param::Path<Uuid>,
    ) -> MinilithResult<()> {
        Ok(())
    }

    /// Lists the user's own choices about following upcoming activities (the activity's bell).
    /// An activity without one follows the default; see `/activity-settings/{activity_id}`.
    #[oai(path = "/activity-settings", method = "get")]
    async fn activity_settings(&self, user: User) -> MinilithResult<Json<Vec<ActivitySetting>>> {
        let settings = sqlx::query_as!(
            ActivitySetting,
            r#"select
                activity_id,
                follow
            from activity_followers
            join activities on activities.id = activity_id
            where user_id = $1
            and activities.time_start > now() - '1 day'::interval
            order by activities.time_start, activities.id"#,
            user.get_id(),
        )
        .fetch_all(&self.db)
        .await?;
        Ok(Json(settings))
    }

    /// Whether the user gets this activity's news: their own choice for it if they made one,
    /// otherwise yes unless they opted out of every tag the activity carries.
    ///
    /// # Errors
    ///
    /// AUTH, DB.
    #[oai(path = "/activity-settings/:activity_id", method = "get")]
    async fn activity_setting(
        &self,
        user: User,
        activity_id: poem_openapi::param::Path<Uuid>,
    ) -> MinilithResult<Json<ActivityNotificationState>> {
        let state = sqlx::query!(
            r#"select
                follows_activity($1, $2) as "follow!",
                exists (
                    select 1 from purchases
                    where purchases.activity_id = $2 and purchases.owner_id = $1
                ) as "holds_ticket!""#,
            user.get_id(),
            activity_id.0,
        )
        .fetch_one(&self.db)
        .await?;
        Ok(Json(ActivityNotificationState {
            activity_id: activity_id.0,
            follow: state.follow,
            holds_ticket: state.holds_ticket,
        }))
    }

    /// Creates or replaces the user's choice for one activity (its bell), overriding what its
    /// tags would give.
    #[oai(path = "/activity-settings", method = "put")]
    #[allow(trivial_casts, reason = "sqlx custom enum parameter type override")]
    async fn update_activity_setting(
        &self,
        user: User,
        Json(body): Json<ActivitySetting>,
    ) -> MinilithResult<()> {
        sqlx::query!(
            "insert into activity_followers
                (user_id, activity_id, follow)
            values ($1, $2, $3)
            on conflict (user_id, activity_id) do update set
                follow = excluded.follow",
            user.get_id(),
            body.activity_id,
            body.follow,
        )
        .execute(&self.db)
        .await?;
        Ok(())
    }
    /// # Errors
    ///
    /// DB, PARAM.
    #[oai(path = "/auth-callback/v1", method = "post")]
    async fn auth_callback_v1(&self, cb_data: AuthCallbackDataV1) -> MinilithResult<Response<()>> {
        if let Some(name) = cb_data.full_name {
            let name = self.encrypt(&name);

            sqlx::query!(
                "insert into users (id, name, language)
                values ($1, $2, $3) on conflict (id) do update
                    set name = excluded.name",
                cb_data.sub,
                name,
                self.encrypt(cb_data.language.as_deref().unwrap_or(""))
            )
            .execute(&self.db)
            .await?;

            // todo: deleted in favour of tlth
            sqlx::query!(
                "insert into group_memberships (user_id, group_id)
                select $1 as user_id, id as group_id from groups where path = 'tlth'
                on conflict (user_id, group_id) do nothing",
                cb_data.sub,
            )
            .execute(&self.db)
            .await?;

            Ok(Response::new(()))
        } else {
            let has_user = sqlx::query_scalar!(
                "select exists (
                    select 1 from users where id = $1
                ) as \"exists!\"",
                cb_data.sub
            )
            .fetch_one(&self.db)
            .await?;
            if !has_user {
                return Ok(Response::new(()).status(poem::http::StatusCode::CREATED));
            }
            Ok(Response::new(()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::PgPool;

    async fn history_ids(db: &PgPool, user_id: &str) -> Vec<Uuid> {
        let db = sqlx_tracing::Pool::from(db.clone());
        load_notification_history(&db, user_id)
            .await
            .unwrap()
            .into_iter()
            .map(|notification| notification.id)
            .collect()
    }

    #[sqlx::test(fixtures("notification_history"))]
    async fn notification_history_uses_recipient_access_rules(db: PgPool) {
        assert_eq!(
            history_ids(&db, "eligible").await,
            vec![Uuid::parse_str("30000000-0000-0000-0000-000000000001").unwrap()]
        );
        assert_eq!(
            history_ids(&db, "muted").await,
            vec![Uuid::parse_str("30000000-0000-0000-0000-000000000001").unwrap()]
        );
        assert_eq!(
            history_ids(&db, "private-member").await,
            vec![Uuid::parse_str("30000000-0000-0000-0000-000000000004").unwrap()]
        );
        assert_eq!(
            history_ids(&db, "owner-muted").await,
            vec![Uuid::parse_str("30000000-0000-0000-0000-000000000005").unwrap()]
        );
        assert_eq!(
            history_ids(&db, "owner-overridden").await,
            vec![Uuid::parse_str("30000000-0000-0000-0000-000000000005").unwrap()]
        );

        let rules = sqlx::query_scalar!(
            r#"select user_id as "user_id!"
            from notification_recipients where notification_id = $1 order by user_id"#,
            Uuid::parse_str("30000000-0000-0000-0000-000000000006").unwrap(),
        )
        .fetch_all(&db)
        .await
        .unwrap();
        assert_eq!(rules, vec!["owner-muted", "owner-overridden"]);
    }
}
