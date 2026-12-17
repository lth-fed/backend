use std::collections::HashMap;
use std::sync::Arc;

use bin_common::{APP_VERSION_HEADER, AppVersionMetrics, get_otel};
use fed_auth_verifier::{AuthUrl, JwkContext, TransactionsUrl};
use opentelemetry::trace::TracerProvider as _;
use poem::http::Method;
use poem::middleware::{Cors, OpenTelemetryMetrics, OpenTelemetryTracing};
use poem::{Endpoint, EndpointExt as _, Route};
use poem_openapi::{OpenApi, OpenApiService};

mod accounting;
pub mod activities;
pub mod admin;
pub mod admin_addons;
pub mod admin_purchases;
mod api;
pub mod apple_wallet;
pub mod context;
pub mod group;
pub mod healthcheck;
pub mod legacy_app;
pub mod news;
pub mod product;
pub mod push_notifications;
pub mod readers;
mod report;
mod runtime;
mod stock_report;
pub mod tags;
mod transactions;
pub mod user;
pub mod vote;

pub use bin_common::PgPool;
pub use context::{Context, ContextWrapper};
pub use minilith_errors::*;

pub type DbInternationalizedString = sqlx::types::Json<InternationalizedString>;
// eventually implement Deserialize ourselves with restrictions
#[derive(
    Debug, Clone, PartialEq, Eq, poem_openapi::NewType, serde::Serialize, serde::Deserialize,
)]
#[oai(from_multipart = false, from_parameter = false, to_header = false)]
#[serde(transparent)]
pub struct InternationalizedString(pub HashMap<String, String>);
impl InternationalizedString {
    fn empty() -> Self {
        Self(HashMap::new())
    }
    /// # Panics
    ///
    /// None.
    #[must_use]
    pub fn to_json_value(&self) -> serde_json::Value {
        #[allow(clippy::expect_used, reason = "See string below")]
        serde_json::to_value(&self.0)
            .expect("we know a hashmap will always serialize & we also know it has string keys")
    }
    #[must_use]
    pub fn resolve_intl<'a>(&'a self, user_language: &str, default: &'a str) -> &'a str {
        if let Some(translation) = self.0.get(user_language) {
            return translation;
        }
        if let Some(translation) = self
            .0
            .get(user_language.split('-').next().unwrap_or(user_language))
        {
            return translation;
        }
        if let Some(translation) = self.0.get("en") {
            return translation;
        }
        if let Some(translation) = self.0.get("sv") {
            return translation;
        }
        if let Some(translation) = self.0.values().next() {
            return translation;
        }
        default
    }
}
impl From<DbInternationalizedString> for InternationalizedString {
    fn from(value: DbInternationalizedString) -> Self {
        value.0
    }
}

fn routers(context: &Arc<Context>) -> impl OpenApi {
    (
        admin::Router {
            context: Arc::clone(context),
        },
        admin_purchases::Router {
            context: Arc::clone(context),
        },
        activities::Router {
            context: Arc::clone(context),
        },
        api::Router {
            context: Arc::clone(context),
        },
        (
            group::AppRouter {
                context: Arc::clone(context),
            },
            group::links::Router {
                context: Arc::clone(context),
            },
        ),
        product::CallbackRouter {
            context: Arc::clone(context),
        },
        product::app::AppRouter {
            context: Arc::clone(context),
        },
        healthcheck::Router {
            context: Arc::clone(context),
        },
        legacy_app::Router {
            context: Arc::clone(context),
        },
        tags::Router {
            context: Arc::clone(context),
        },
        tags::AdminRouter {
            context: Arc::clone(context),
        },
        (
            user::Router {
                context: Arc::clone(context),
            },
            user::AppRouter {
                context: Arc::clone(context),
            },
        ),
        vote::Router {
            context: Arc::clone(context),
        },
        vote::AdminRouter {
            context: Arc::clone(context),
        },
        news::AdminRouter {
            context: Arc::clone(context),
        },
        news::Router {
            context: Arc::clone(context),
        },
    )
}

/// # Errors
///
/// See [`Context::new`].
///
/// # Panics
///
/// If 1 >= 60.
pub async fn get_endpoint(
    test_db: Option<PgPool>,
    migrate: bool,
) -> color_eyre::Result<impl Endpoint> {
    let is_test = test_db.is_some();
    let otel = get_otel(env!("CARGO_PKG_NAME"), is_test)?;

    let context = Arc::new(Context::new(test_db, migrate).await?);

    if !is_test {
        if let Err(err) = runtime::initial_checks(&context).await {
            tracing::error!(?err, "failed to run initial checks!");
            return Err(color_eyre::Report::msg(""));
        }
        runtime::spawn(&context);
    }

    let auth_context = JwkContext::<AuthUrl>::new(
        "teknologappen",
        context.debug.enabled,
        context.debug.service_urls,
    )
    .await?;
    let transaction_context = JwkContext::<TransactionsUrl>::new(
        "esek",
        context.debug.enabled,
        context.debug.service_urls,
    )
    .await?;
    let api_service = OpenApiService::new(
        routers(&context),
        env!("CARGO_PKG_NAME"),
        env!("CARGO_PKG_VERSION"),
    )
    // this url is just for the Swagger UI
    .server("http://localhost:8000");
    let ui = api_service.swagger_ui();
    let spec = api_service.spec_endpoint();

    let cors = minilith_cors(context.debug);

    Ok(Route::new()
        .nest(
            "/",
            api_service.data(auth_context).data(transaction_context),
        )
        .nest("/docs", ui)
        .nest("/spec.json", spec)
        .with(OpenTelemetryMetrics::new())
        .with(AppVersionMetrics::new())
        .with(OpenTelemetryTracing::new(
            otel.tracer(env!("CARGO_PKG_NAME")),
        ))
        .with(cors))
}

fn minilith_cors(debug: bin_common::DebugConfig) -> Cors {
    let mut allowed_origins = vec![
        "https://app.teknologappen.se",
        "https://admin.teknologappen.se",
        "https://tickets.teknologappen.se",
        "https://shop.teknologappen.se",
    ];
    if debug.enabled {
        allowed_origins.extend(["http://localhost:5173", "http://localhost:5175"]);
        allowed_origins.extend(["http://localhost:5177", "http://localhost:5178"]);
    }
    if debug.service_urls {
        allowed_origins.extend(["http://frontend:5173", "http://admin-frontend:5175"]);
    }
    Cors::new()
        .allow_origins(allowed_origins)
        .allow_method(Method::GET)
        .allow_method(Method::POST)
        .allow_method(Method::PUT)
        .allow_method(Method::DELETE)
        .allow_header("content-type")
        .allow_header("authorization")
        .allow_header(APP_VERSION_HEADER)
        .allow_credentials(true)
}
