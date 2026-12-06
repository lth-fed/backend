//! Logic-free stand-ins for the app API that older app versions call under `/v0`.
//!
//! The app API lives under `/v1`. Released `/v0` clients only need to boot and
//! render one activity that tells the user to update the app, so everything
//! here is static: one hardcoded activity, empty collections and 404s for the
//! ticket flow. **Delete this module** once no released app calls `/v0`.
//!
//! The callback endpoints (`/v0/tickets/callback`, `/v0/user/auth-callback/v1`)
//! are *not* here; their URLs are stored per client in the database.

use std::collections::HashMap;
use std::ops::Deref;

use fed_auth_verifier::User;
use minilith_errors::MinilithEndpointError;
use poem_openapi::param::Path;
use poem_openapi::payload::Json;
use poem_openapi::payload::PlainText;
use poem_openapi::{Object, OpenApi};
use sqlx::types::time::OffsetDateTime;
use uuid::Uuid;

use crate::activities::PoemLocation;
use crate::context::ContextWrapper;
use crate::{InternationalizedString, MinilithResult};
use crate::{healthcheck, push_notifications};

/// A 1x1 transparent GIF, so the activity cards render something.
const IMAGE: &str =
    "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";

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

fn activity_id() -> Uuid {
    Uuid::from_u128(0x0000_0000_0000_0000_0000_0000_0000_0001)
}

fn text(sv: &str, en: &str) -> InternationalizedString {
    InternationalizedString(HashMap::from([
        ("sv".to_owned(), sv.to_owned()),
        ("en".to_owned(), en.to_owned()),
    ]))
}

const TITLE_SV: &str = "Uppdatera appen";
const TITLE_EN: &str = "Update the app";
const DESCRIPTION_SV: &str = "Den här versionen av appen stöds inte längre. Uppdatera till den \
     senaste versionen i App Store eller Google Play för att se aktiviteter och biljetter.";
const DESCRIPTION_EN: &str = "This version of the app is no longer supported. Update to the \
     latest version in the App Store or Google Play to see activities and tickets.";

fn title() -> InternationalizedString {
    text(TITLE_SV, TITLE_EN)
}

fn description() -> InternationalizedString {
    text(DESCRIPTION_SV, DESCRIPTION_EN)
}

fn location() -> PoemLocation {
    PoemLocation {
        name: Some(text("Teknologappen", "The Technology Guild")),
        directions: None,
        coordinate_wgs84: None,
        url: None,
    }
}

/// A value the old clients never read because these endpoints always return an
/// empty list. Exists only so the response types are arrays in the spec.
#[derive(Object)]
struct LegacyEmpty;

#[derive(Object)]
struct LegacyBriefActivity {
    id: Uuid,
    host_ids: Vec<Uuid>,
    creator_name: InternationalizedString,
    creator_path: String,
    title: InternationalizedString,
    description: InternationalizedString,
    location: PoemLocation,
    time_start: OffsetDateTime,
    time_end: OffsetDateTime,
    image_url: String,
    is_hidden: bool,
    earliest_purchasable_ticket_release: Option<OffsetDateTime>,
}

#[derive(Object)]
struct LegacyResponsible {
    name: String,
    /// `tel:` or `mailto:`.
    contact: String,
}

#[derive(Object)]
struct LegacyHost {
    id: Uuid,
    name: InternationalizedString,
    path: String,
    logo_url: String,
}

#[derive(Object)]
struct LegacyActivity {
    id: Uuid,
    responsible: LegacyResponsible,
    creator_id: Uuid,
    title: InternationalizedString,
    description: InternationalizedString,
    location: PoemLocation,
    time_start: OffsetDateTime,
    time_end: OffsetDateTime,
    image_url: String,
    image_id: Uuid,
    is_hidden: bool,
    is_hidden_for_other_admins: bool,
    max_tickets: i32,
    hosts: Vec<LegacyHost>,
    tickets_exist: bool,
    earliest_purchasable_ticket_release: Option<OffsetDateTime>,
}

#[derive(Object)]
struct LegacyMyGroup {
    id: Uuid,
    path: String,
    name: InternationalizedString,
    description: InternationalizedString,
    logo_url: String,
}

#[derive(Object)]
struct LegacyMe {
    id: String,
    name: String,
    language: String,
    creation: OffsetDateTime,
    groups: Vec<LegacyMyGroup>,
    admin_group_ids: Vec<Uuid>,
}

fn not_found<T>() -> MinilithResult<T> {
    Err(MinilithEndpointError::not_found())
}

#[OpenApi]
impl Router {
    /// One static activity that asks the user to update the app.
    ///
    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/activities", method = "get")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn activities(&self, _user: User) -> MinilithResult<Json<Vec<LegacyBriefActivity>>> {
        let now = OffsetDateTime::now_utc();
        Ok(Json(vec![LegacyBriefActivity {
            id: activity_id(),
            host_ids: vec![activity_id()],
            creator_name: text("Teknologappen", "The Technology Guild"),
            creator_path: "tlth".to_owned(),
            title: title(),
            description: description(),
            location: location(),
            time_start: now,
            time_end: now + time::Duration::days(365),
            image_url: IMAGE.to_owned(),
            is_hidden: false,
            earliest_purchasable_ticket_release: None,
        }]))
    }

    /// The update activity, whatever id the client asks for.
    ///
    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/activities/:id", method = "get")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn activity(
        &self,
        _user: User,
        Path(_id): Path<Uuid>,
    ) -> MinilithResult<Json<LegacyActivity>> {
        let now = OffsetDateTime::now_utc();
        let id = activity_id();
        Ok(Json(LegacyActivity {
            id,
            responsible: LegacyResponsible {
                name: "Teknologappen".to_owned(),
                contact: "mailto:info@teknologappen.se".to_owned(),
            },
            creator_id: id,
            title: title(),
            description: description(),
            location: location(),
            time_start: now,
            time_end: now + time::Duration::days(365),
            image_url: IMAGE.to_owned(),
            image_id: Uuid::nil(),
            is_hidden: false,
            is_hidden_for_other_admins: false,
            max_tickets: 0,
            hosts: vec![LegacyHost {
                id,
                name: text("Teknologappen", "The Technology Guild"),
                path: "tlth".to_owned(),
                logo_url: IMAGE.to_owned(),
            }],
            tickets_exist: false,
            earliest_purchasable_ticket_release: None,
        }))
    }

    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/activities/:id/ticket-kinds", method = "get")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn ticket_kinds(
        &self,
        _user: User,
        Path(_id): Path<Uuid>,
    ) -> MinilithResult<Json<Vec<LegacyEmpty>>> {
        Ok(Json(Vec::new()))
    }

    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/tickets", method = "get")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn my_tickets(&self, _user: User) -> MinilithResult<Json<Vec<LegacyEmpty>>> {
        Ok(Json(Vec::new()))
    }

    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/tickets/:id/receipt", method = "get")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn receipt(&self, _user: User, Path(_id): Path<Uuid>) -> MinilithResult<()> {
        not_found()
    }

    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/tickets/ticket-kind/:id", method = "get")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn ticket_kind(&self, _user: User, Path(_id): Path<Uuid>) -> MinilithResult<()> {
        not_found()
    }

    /// Requests a place in the queue. The clients treat 404 as "not queued".
    ///
    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/tickets/queue", method = "put")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn queue(&self, _user: User) -> MinilithResult<()> {
        not_found()
    }

    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/tickets/queue", method = "get")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn queue_status(&self, _user: User) -> MinilithResult<()> {
        not_found()
    }

    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/tickets/queue", method = "delete")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn drop_queue(&self, _user: User) -> MinilithResult<()> {
        not_found()
    }

    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/tickets/reservation/buy", method = "post")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn buy(&self, _user: User) -> MinilithResult<()> {
        not_found()
    }

    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/tickets/transfer", method = "post")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn transfer(&self, _user: User) -> MinilithResult<()> {
        not_found()
    }

    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/tickets/validate", method = "get")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn validatable_activities(&self, _user: User) -> MinilithResult<Json<Vec<LegacyEmpty>>> {
        Ok(Json(Vec::new()))
    }

    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/tickets/validate", method = "post")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn validate(&self, _user: User) -> MinilithResult<()> {
        not_found()
    }

    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/user", method = "get")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn me(&self, user: User) -> MinilithResult<Json<LegacyMe>> {
        Ok(Json(LegacyMe {
            id: user.get_id().to_owned(),
            name: String::new(),
            language: "sv".to_owned(),
            creation: OffsetDateTime::now_utc(),
            groups: Vec::new(),
            admin_group_ids: Vec::new(),
        }))
    }

    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/user/notifications", method = "get")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn notifications(&self, _user: User) -> MinilithResult<Json<Vec<LegacyEmpty>>> {
        Ok(Json(Vec::new()))
    }

    /// The older spelling of `/v0/user/notifications`.
    ///
    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/user/push_notifications", method = "get")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn push_notifications(&self, _user: User) -> MinilithResult<Json<Vec<LegacyEmpty>>> {
        Ok(Json(Vec::new()))
    }

    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/user/group-settings", method = "get")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn group_settings(&self, _user: User) -> MinilithResult<Json<Vec<LegacyEmpty>>> {
        Ok(Json(Vec::new()))
    }

    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/user/group-settings", method = "put")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn update_group_setting(&self, _user: User) -> MinilithResult<()> {
        Ok(())
    }

    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/user/group-settings/:group_id", method = "delete")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn delete_group_setting(
        &self,
        _user: User,
        Path(_group_id): Path<Uuid>,
    ) -> MinilithResult<()> {
        Ok(())
    }

    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/user/activity-settings", method = "get")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn activity_settings(&self, _user: User) -> MinilithResult<Json<Vec<LegacyEmpty>>> {
        Ok(Json(Vec::new()))
    }

    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/user/activity-settings", method = "put")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn update_activity_setting(&self, _user: User) -> MinilithResult<()> {
        Ok(())
    }

    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/groups/tree", method = "get")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn group_tree(&self, _user: User) -> MinilithResult<Json<Vec<LegacyEmpty>>> {
        Ok(Json(Vec::new()))
    }

    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/groups/for-filters", method = "get")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn groups_for_filters(&self, _user: User) -> MinilithResult<Json<Vec<LegacyEmpty>>> {
        Ok(Json(Vec::new()))
    }

    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/groups/joinable", method = "get")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn joinable_groups(&self, _user: User) -> MinilithResult<Json<Vec<LegacyEmpty>>> {
        Ok(Json(Vec::new()))
    }

    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/groups/:group_id/member-request", method = "put")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn request_membership(
        &self,
        _user: User,
        Path(_group_id): Path<Uuid>,
    ) -> MinilithResult<()> {
        not_found()
    }

    /// # Errors
    ///
    /// AUTH.
    #[oai(path = "/v0/groups/:group_id", method = "delete")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn leave_group(&self, _user: User, Path(_group_id): Path<Uuid>) -> MinilithResult<()> {
        not_found()
    }

    /// Same as `/v1/push/register`; kept for the released app.
    ///
    /// # Errors
    ///
    /// AUTH, DB.
    #[oai(path = "/v0/push/register", method = "post")]
    async fn register_push(
        &self,
        user: User,
        body: Json<push_notifications::RegisterRequest>,
    ) -> MinilithResult<()> {
        push_notifications::register_device(&self.db, user.get_id(), &body).await
    }

    /// Same as `/v1/push/deregister`; kept for the released app.
    ///
    /// # Errors
    ///
    /// AUTH, DB.
    #[oai(path = "/v0/push/deregister", method = "post")]
    async fn deregister_push(
        &self,
        user: User,
        body: Json<push_notifications::DeregisterRequest>,
    ) -> MinilithResult<()> {
        push_notifications::deregister_device(&self.db, user.get_id(), &body.device_id).await
    }

    /// Same as `/v1/healthcheck`; kept for the released app.
    ///
    /// # Errors
    ///
    /// DB.
    #[oai(path = "/v0/healthcheck", method = "get")]
    async fn healthcheck(&self) -> MinilithResult<PlainText<String>> {
        healthcheck::check(&self.db).await
    }

    /// Kept so old clients that sync the server clock do not log errors.
    ///
    /// # Errors
    ///
    /// None.
    #[oai(path = "/v0/time", method = "get")]
    #[allow(clippy::unused_async, reason = "poem requires an async handler")]
    async fn time(&self) -> MinilithResult<Json<LegacyNow>> {
        Ok(Json(LegacyNow {
            utc: OffsetDateTime::now_utc(),
        }))
    }
}

#[derive(Object)]
struct LegacyNow {
    utc: OffsetDateTime,
}
