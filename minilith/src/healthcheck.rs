use std::ops::Deref;

use minilith_errors::MinilithResult;
use poem_openapi::{OpenApi, payload::PlainText};

use crate::context::ContextWrapper;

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

/// Shared by `/v1/healthcheck` and the released app's `/v0/healthcheck`.
///
/// # Errors
///
/// DB.
pub async fn check(db: &crate::PgPool) -> MinilithResult<PlainText<String>> {
    sqlx::query_scalar!("SELECT 1").fetch_one(db).await?;
    Ok(PlainText("Ok :)".to_owned()))
}

#[OpenApi(prefix_path = "/v1")]
impl Router {
    #[oai(path = "/healthcheck", method = "get")]
    async fn health_check(&self) -> MinilithResult<PlainText<String>> {
        check(&self.db).await
    }
}
