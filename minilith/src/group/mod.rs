use std::ops::Deref;

use fed_auth_verifier::User;
use poem_openapi::payload::Json;
use poem_openapi::{Object, OpenApi};
use sqlx::PgExecutor;
use uuid::Uuid;

pub mod admin;
pub mod links;
pub mod member;
mod path;

pub use path::Path;

use crate::context::ContextWrapper;
use crate::{InternationalizedString as IS, MinilithResult};

/// Looks up a group's uuid by its path.
///
/// # Errors
///
/// Returns an error if the database query fails.
pub async fn id_by_path(db: impl PgExecutor<'_>, path: &Path) -> MinilithResult<Option<Uuid>> {
    sqlx::query_scalar!("select id from groups where path = $1", path.0)
        .fetch_optional(db)
        .await
        .map_err(Into::into)
}

#[derive(Clone, Debug)]
pub struct AppRouter {
    pub context: ContextWrapper,
}

impl Deref for AppRouter {
    type Target = ContextWrapper;

    fn deref(&self) -> &Self::Target {
        &self.context
    }
}

#[OpenApi(prefix_path = "/v1")]
impl AppRouter {
    /// Lists every group the caller is a direct or transitive member of.
    ///
    /// # Errors
    ///
    /// DB, AUTH.
    #[oai(path = "/groups/tree", method = "get")]
    async fn tree(&self, user: User) -> MinilithResult<Json<Vec<FatGroup>>> {
        member::user_groups_tree(&self.context.db, user.get_id())
            .await
            .map(Json)
    }
}

#[derive(Debug, Object)]
#[allow(clippy::struct_excessive_bools, reason = "independent group switches")]
pub struct Group {
    pub id: Uuid,
    pub path: Path,
    pub limit_membership_visibility: bool,
    pub stock_tracking: bool,
    pub propagate_member_visibility_access: bool,
    /// Direct members of the parent group may join this one without a request.
    pub parent_members_can_join: bool,
    pub name: IS,
    pub description: IS,
    pub deleted: bool,
    pub logo_id: Uuid,
    pub logo_url: String,
}
#[derive(Debug, Object)]
#[allow(clippy::module_name_repetitions, reason = "ye")]
#[allow(clippy::struct_excessive_bools, reason = "independent group switches")]
pub struct FatGroup {
    pub id: Uuid,
    pub path: Path,
    pub limit_membership_visibility: bool,
    pub stock_tracking: bool,
    pub propagate_member_visibility_access: bool,
    /// Direct members of the parent group may join this one without a request.
    pub parent_members_can_join: bool,
    pub name: IS,
    pub description: IS,
    pub deleted: bool,
    pub logo_id: Uuid,
    pub logo_url: String,
    pub admin_ids: Option<Vec<String>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::PgPool;

    #[sqlx::test(fixtures("adminship"))]
    async fn adminship_email_reaches_target_and_parent_admins(db: PgPool) {
        sqlx::query!(
            r#"insert into users (id, name, language) values
                ('email:board@example.com', ''::bytea, ''::bytea),
                ('email:peer@example.com', ''::bytea, ''::bytea),
                ('email:new@example.com', ''::bytea, ''::bytea)"#,
        )
        .execute(&db)
        .await
        .unwrap();

        let e_id = id_by_path(&db, &"tlth.e".parse().unwrap())
            .await
            .unwrap()
            .unwrap();
        let nolla_id = id_by_path(&db, &"tlth.e.nolla".parse().unwrap())
            .await
            .unwrap()
            .unwrap();
        for user_id in ["email:user_a", "email:board@example.com"] {
            admin::create_adminship(&db, user_id, e_id).await.unwrap();
        }
        for user_id in ["email:peer@example.com", "email:new@example.com"] {
            admin::create_adminship(&db, user_id, nolla_id)
                .await
                .unwrap();
        }

        let recipients = crate::admin::change_admin_email_recipients(
            &db,
            nolla_id,
            "email:user_a",
            "email:new@example.com",
        )
        .await
        .unwrap()
        .into_iter()
        .map(|recipient| recipient.user_id)
        .collect::<Vec<_>>();
        assert_eq!(
            recipients,
            [
                "email:board@example.com",
                "email:new@example.com",
                "email:peer@example.com",
            ],
            "the acting parent admin is omitted, while another parent admin, the affected admin, \
            and existing target admins are notified",
        );
    }
}
