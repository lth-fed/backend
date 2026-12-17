//! Minilith's admin API (`/v0/admin`), used to build the scenario a run needs:
//! a test group, an activity (with its base ticket) and one or more ticket
//! products that share a `sales_start`.

use std::collections::HashMap;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use reqwest::multipart;
use reqwest::{Client, Method, Url};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::error::{Result, ResultContext as _, error};
use crate::http::{decode_success, response_error};

/// A 1x1 red PNG. The S3 POST policy only accepts `image/*` objects and both
/// groups and activities require a registered image, so every load-test run
/// uploads this placeholder.
const TEST_IMAGE_PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";

pub type I18n = HashMap<String, String>;

/// `time`'s default serde representation is a sequence; poem-openapi only accepts
/// RFC 3339 strings for `date-time` fields.
#[derive(Clone, Copy, Debug)]
pub struct Timestamp(pub OffsetDateTime);

impl Serialize for Timestamp {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        let text = self.0.format(&Rfc3339).map_err(serde::ser::Error::custom)?;
        serializer.serialize_str(&text)
    }
}

#[must_use]
pub fn i18n(text: &str) -> I18n {
    HashMap::from([
        ("en".to_owned(), text.to_owned()),
        ("sv".to_owned(), text.to_owned()),
    ])
}

#[derive(Clone, Debug)]
pub struct AdminClient {
    http: Client,
    /// Origin plus trailing slash; admin paths are joined onto it.
    api_url: Url,
    token: String,
}

impl AdminClient {
    pub fn new(http: Client, api_url: Url, token: String) -> Self {
        Self {
            http,
            api_url,
            token,
        }
    }

    /// The payout accounts of every group the token's user directly administers.
    pub async fn sales_targets(&self) -> Result<Vec<SalesTarget>> {
        let url = self
            .api_url
            .join("v0/admin/sales-targets")
            .context("construct sales-target URL")?;
        let response = self
            .http
            .get(url)
            .bearer_auth(&self.token)
            .send()
            .await
            .context("list sales targets")?;
        decode_success(response, "sales-target request").await
    }

    /// Uploads the placeholder image through the admin API and returns its image id.
    ///
    /// The backend signs an S3 POST policy, so the file has to be the last multipart field.
    pub async fn upload_image(&self) -> Result<Uuid> {
        let url = self
            .api_url
            .join("v0/admin/upload-image")
            .context("construct image-upload URL")?;
        let allowance: UploadAllowance = decode_success(
            self.http
                .post(url)
                .bearer_auth(&self.token)
                .json(&UploadRequest { extension: "png" })
                .send()
                .await
                .context("request image-upload allowance")?,
            "image-upload allowance request",
        )
        .await?;

        let image = BASE64_STANDARD
            .decode(TEST_IMAGE_PNG)
            .context("decode the load-test image")?;
        if image.len() > usize::try_from(allowance.max_size_bytes).unwrap_or(usize::MAX) {
            return Err(error("the load-test image exceeds the allowed upload size"));
        }
        let mut form = multipart::Form::new();
        for (name, value) in &allowance.fields {
            form = form.text(name.clone(), value.clone());
        }
        for (name, value) in &allowance.dynamic_fields {
            form = form.text(name.clone(), value.clone());
        }
        let part = multipart::Part::bytes(image)
            .file_name("loadtest.png")
            .mime_str("image/png")
            .context("build the image multipart part")?;
        let response = self
            .http
            .post(Url::parse(&allowance.url).context("parse the object-storage upload URL")?)
            .multipart(form.part("file", part))
            .send()
            .await
            .context("upload the load-test image")?;
        if !response.status().is_success() {
            return Err(response_error(response, "load-test image upload").await);
        }
        let id = allowance
            .key
            .split('.')
            .next()
            .ok_or_else(|| error("the upload key is not `<id>.<extension>`"))?;
        Uuid::parse_str(id).context("parse the uploaded image id")
    }

    /// Creates (or replaces) a group. `id` is client-generated.
    pub async fn put_group(&self, id: Uuid, body: &PutGroup) -> Result<()> {
        let url = self
            .api_url
            .join(&format!("v0/admin/groups/{id}"))
            .context("construct group URL")?;
        self.put(url, body, "group upsert").await
    }

    /// Creates (or replaces) an activity. `id` is client-generated.
    pub async fn put_activity(&self, id: Uuid, body: &PutActivity) -> Result<()> {
        let url = self
            .api_url
            .join(&format!("v0/admin/activities/{id}"))
            .context("construct activity URL")?;
        self.put(url, body, "activity upsert").await
    }

    /// Fetches an activity through the app API (`GET /v1/activities/{id}`), which
    /// is the only endpoint that returns `base_ticket`.
    pub async fn activity(&self, id: Uuid) -> Result<Activity> {
        let url = self
            .api_url
            .join(&format!("v1/activities/{id}"))
            .context("construct activity URL")?;
        let response = self
            .http
            .get(url)
            .bearer_auth(&self.token)
            .send()
            .await
            .context("fetch activity")?;
        decode_success(response, "activity request").await
    }

    /// Adds a direct member to a directly administered group.
    pub async fn put_member(&self, group_id: Uuid, member_id: &str) -> Result<()> {
        // User ids contain `:`, which has to be percent-encoded in a path segment.
        let member = member_id.replace(':', "%3A");
        let url = self
            .api_url
            .join(&format!("v0/admin/groups/{group_id}/members/{member}"))
            .context("construct membership URL")?;
        self.put(
            url,
            &PutMembership { until: None },
            &format!("membership upsert for {member_id}"),
        )
        .await
    }

    /// The direct members of a directly administered group.
    pub async fn members(&self, group_id: Uuid) -> Result<Vec<AdminMember>> {
        let url = self
            .api_url
            .join(&format!("v0/admin/groups/{group_id}/members"))
            .context("construct members URL")?;
        let response = self
            .http
            .get(url)
            .bearer_auth(&self.token)
            .send()
            .await
            .context("list group members")?;
        decode_success(response, "members request").await
    }

    /// Creates (or replaces) a product. `id` is client-generated.
    pub async fn put_product(&self, id: Uuid, body: &PutProduct) -> Result<()> {
        let url = self
            .api_url
            .join(&format!("v0/admin/products/{id}"))
            .context("construct product URL")?;
        self.put(url, body, "product upsert").await
    }

    async fn put(&self, url: Url, body: &impl Serialize, context: &str) -> Result<()> {
        let response = self
            .http
            .request(Method::PUT, url)
            .bearer_auth(&self.token)
            .json(body)
            .send()
            .await
            .context(format!("send {context}"))?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(response_error(response, context).await)
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct Activity {
    pub base_ticket: Uuid,
}

#[derive(Debug, Deserialize)]
pub struct AdminMember {
    pub user_id: String,
}

#[derive(Serialize)]
struct PutMembership {
    until: Option<Timestamp>,
}

#[derive(Debug, Deserialize)]
pub struct SalesTarget {
    pub id: Uuid,
    pub group_id: Uuid,
    pub group_path: String,
}

#[derive(Serialize)]
struct UploadRequest {
    /// Must not contain the `.`.
    extension: &'static str,
}

#[derive(Debug, Deserialize)]
struct UploadAllowance {
    url: String,
    fields: HashMap<String, String>,
    dynamic_fields: HashMap<String, String>,
    key: String,
    max_size_bytes: u32,
}

#[derive(Debug, Serialize)]
pub struct PutGroup {
    pub path: String,
    pub name: I18n,
    pub description: I18n,
    pub propagate_member_visibility_access: bool,
    pub parent_members_can_join: bool,
    pub logo_id: Uuid,
}

#[derive(Debug, Serialize)]
pub struct PutActivity {
    pub responsible_name: String,
    /// Must use a `mailto:` or `tel:` URI.
    pub responsible_contact: String,
    /// Must be a group the token's user directly administers and that has a sales target.
    pub sales_target_group_id: Uuid,
    pub title: I18n,
    pub description: I18n,
    pub location: PutLocation,
    pub time_start: Timestamp,
    pub time_end: Timestamp,
    pub image_id: Uuid,
    pub is_hidden: bool,
    pub is_hidden_for_other_admins: bool,
    pub max_tickets_per_user: i32,
    pub stock_group_id: Option<Uuid>,
    /// Must not include `sales_target_group_id`.
    pub host_ids: Vec<Uuid>,
}

#[derive(Debug, Serialize)]
pub struct PutLocation {
    pub name: Option<I18n>,
    pub directions: Option<I18n>,
    pub coordinate_wgs84: Option<PutCoordinates>,
    pub url: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PutCoordinates {
    pub north: f64,
    pub east: f64,
}

#[derive(Debug, Serialize)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "mirrors the admin endpoint's independent product flags"
)]
pub struct PutProduct {
    pub kind: &'static str,
    pub group_id: Uuid,
    pub sales_target_id: Uuid,
    pub image_id: Option<Uuid>,
    pub name: I18n,
    pub description: I18n,
    pub price: i64,
    pub sales_stock: Option<i32>,
    pub stock_real: i32,
    pub stock_unit: String,
    pub stock_price: i64,
    pub bookkeeping_tag_ids: Vec<Uuid>,
    pub bookkeeping_prices: Vec<i64>,
    pub max_uses: i32,
    pub sales_start: Timestamp,
    pub sales_stop: Timestamp,
    pub resale_start: Timestamp,
    pub resale_stop: Timestamp,
    pub store_general_sales: bool,
    pub store_online_self_serve: bool,
    pub store_internal_id: Option<String>,
    pub store_alcohol_by_volume: Option<i32>,
    pub ui_specialization: String,
    pub tickets_guaranteed: bool,
    pub tickets_require_other: bool,
    pub activity_ids: Vec<Uuid>,
    pub transfer_group_ids: Vec<Uuid>,
    pub allowed_group_ids: Vec<Uuid>,
    pub addon_ids: Vec<Uuid>,
}
