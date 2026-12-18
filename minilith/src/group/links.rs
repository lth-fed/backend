//! Group contact links: one ordered list of named links, where phone numbers are `tel:` links.

use std::ops::Deref;

use fed_auth_verifier::User;
use minilith_errors::MinilithErrorOptionExt as _;
use poem_openapi::param::Path;
use poem_openapi::payload::Json;
use poem_openapi::{Object, OpenApi};
use uuid::Uuid;

use crate::group::admin::check_direct_adminship;
use crate::{ContextWrapper, DbInternationalizedString as DIS, InternationalizedString as IS};
use crate::{MinilithEndpointError, MinilithResult};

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

#[derive(Debug, Object)]
pub struct GroupLink {
    pub id: Uuid,
    pub name: IS,
    /// An `http(s):`, `tel:` or `mailto:` URI.
    pub link: String,
}

#[derive(Debug, Object)]
pub struct PutGroupLink {
    pub name: IS,
    /// An `http(s):`, `tel:` or `mailto:` URI. Phone numbers use `tel:+46...`.
    pub link: String,
}

async fn load_links(db: &crate::PgPool, group_id: Uuid) -> MinilithResult<Vec<GroupLink>> {
    sqlx::query!(
        r#"select id, name as "name!: DIS", link
        from group_links
        where group_id = $1
        order by idx"#,
        group_id,
    )
    .map(|row| GroupLink {
        id: row.id,
        name: row.name.0,
        link: row.link,
    })
    .fetch_all(db)
    .await
    .map_err(Into::into)
}

fn validate_link(link: &str) -> MinilithResult<()> {
    if link.len() > 2048
        || !["http://", "https://", "tel:", "mailto:"]
            .iter()
            .any(|prefix| link.starts_with(prefix))
    {
        return Err(MinilithEndpointError::bad_frontend_code(
            "link must start with http://, https://, tel: or mailto:",
            "link",
        ));
    }
    Ok(())
}

#[OpenApi]
impl Router {
    /// Lists a group's contact links and phone numbers for its direct members.
    ///
    /// # Errors
    ///
    /// AUTH, DB, NOT FOUND.
    #[oai(path = "/v1/groups/:group_id/links", method = "get")]
    async fn member_links(
        &self,
        user: User,
        Path(group_id): Path<Uuid>,
    ) -> MinilithResult<Json<Vec<GroupLink>>> {
        let is_member = sqlx::query_scalar!(
            r#"select exists (
                select 1
                from group_memberships membership
                inner join groups target on target.id = membership.group_id
                where membership.user_id = $1
                and membership.group_id = $2
                and not target.deleted
            ) as "exists!""#,
            user.get_id(),
            group_id,
        )
        .fetch_one(&self.db)
        .await?;
        if !is_member {
            return Err(MinilithEndpointError::not_found());
        }
        Ok(Json(load_links(&self.db, group_id).await?))
    }

    /// Lists a group's contact links for its direct administrators.
    ///
    /// # Errors
    ///
    /// AUTH, DB.
    #[oai(path = "/v0/admin/groups/:group_id/links", method = "get")]
    async fn admin_links(
        &self,
        user: User,
        Path(group_id): Path<Uuid>,
    ) -> MinilithResult<Json<Vec<GroupLink>>> {
        check_direct_adminship(&self.db, user.get_id(), group_id).await?;
        Ok(Json(load_links(&self.db, group_id).await?))
    }

    /// Replaces a group's contact links. Phone numbers are ordinary entries with a `tel:` link.
    ///
    /// # Errors
    ///
    /// AUTH, DB. BAD (`link`) for a URI without one of the allowed schemes.
    #[oai(path = "/v0/admin/groups/:group_id/links", method = "put")]
    async fn put_links(
        &self,
        user: User,
        Path(group_id): Path<Uuid>,
        Json(links): Json<Vec<PutGroupLink>>,
    ) -> MinilithResult<Json<Vec<GroupLink>>> {
        check_direct_adminship(&self.db, user.get_id(), group_id).await?;
        for link in &links {
            validate_link(&link.link)?;
            if link.name.resolve_intl("en", "").trim().is_empty()
                && link.name.resolve_intl("sv", "").trim().is_empty()
            {
                return Err(MinilithEndpointError::bad_frontend_code(
                    "a link needs a name",
                    "name",
                ));
            }
        }

        let mut txn = self.db.begin().await?;
        // Serialize two admins replacing the list so the unique (group_id, idx) cannot collide.
        sqlx::query_scalar!(
            "select id from groups where id = $1 for no key update",
            group_id
        )
        .fetch_optional(&mut txn.executor())
        .await?
        .wrap_err_not_found()?;
        sqlx::query!("delete from group_links where group_id = $1", group_id)
            .execute(&mut txn.executor())
            .await?;
        for (idx, link) in links.iter().enumerate() {
            let idx = i32::try_from(idx)
                .ok()
                .wrap_err_internal("too many group links")?;
            sqlx::query!(
                "insert into group_links (group_id, idx, name, link) values ($1, $2, $3, $4)",
                group_id,
                idx,
                link.name.to_json_value(),
                link.link,
            )
            .execute(&mut txn.executor())
            .await?;
        }
        txn.commit().await?;
        Ok(Json(load_links(&self.db, group_id).await?))
    }
}
