//! Minilith's app API (`/v1`), i.e. what a released frontend does during a
//! ticket release: queue, poll the queue, optionally give the reservation back
//! and buy.

use reqwest::{Client, StatusCode, Url};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::auth::Session;
use crate::error::{Result, ResultContext as _, error};
use crate::http::{decode_success, limited_body, response_error};

const CANCEL_ATTEMPTS: usize = 5;
const CANCEL_RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);

#[derive(Clone, Debug)]
pub struct ApiClient {
    http: Client,
    /// Origin plus trailing slash; version prefixes are joined onto it.
    api_url: Url,
    token_url: Url,
}

impl ApiClient {
    pub fn new(http: Client, api_url: Url, auth_url: &Url) -> Result<Self> {
        Ok(Self {
            http,
            api_url,
            token_url: auth_url
                .join("oidc/v1/token")
                .context("construct refresh-token URL")?,
        })
    }

    /// Joins the queue for a product. The activity's base ticket owns the queue,
    /// so the response says where the caller actually stands.
    pub async fn queue(&self, session: &mut Session, product: Uuid) -> Result<QueueEntry> {
        let url = self
            .api_url
            .join(&format!("v1/products/{product}/queue"))
            .context("construct queue URL")?;
        let token = session.access_token(&self.http, &self.token_url).await?;
        let response = self
            .http
            .put(url)
            .bearer_auth(token)
            .send()
            .await
            .context(format!("enter queue for {}", session.user_id))?;
        if response.status().is_success() {
            return response
                .json()
                .await
                .map(QueueEntry::Status)
                .context("decode queue entry");
        }
        if response.status() == StatusCode::BAD_REQUEST {
            let api_error: ApiError = response.json().await.context("decode queue-entry error")?;
            // "the tickets are sold out" names the product; everything else at
            // 400 is a stale purchase flow the caller has to cancel and retry.
            if api_error.field.as_deref() == Some("product_id") {
                return Ok(QueueEntry::SoldOut);
            }
            return Ok(QueueEntry::Retry(api_error.message));
        }
        // The queue endpoint takes the purchase-flow row with `nowait`, so a
        // concurrent request for the same user answers 403.
        if response.status() == StatusCode::FORBIDDEN {
            let api_error: ApiError = response.json().await.context("decode queue-entry error")?;
            return Ok(QueueEntry::Retry(api_error.message));
        }
        Err(response_error(response, "queue entry").await)
    }

    pub async fn queue_status(&self, session: &mut Session) -> Result<QueuePoll> {
        let url = self
            .api_url
            .join("v1/queue")
            .context("construct queue-status URL")?;
        let token = session.access_token(&self.http, &self.token_url).await?;
        let response = match self.http.get(url).bearer_auth(token).send().await {
            Ok(response) => response,
            Err(source) => return Ok(QueuePoll::Retry(source.to_string())),
        };
        match response.status() {
            StatusCode::NOT_FOUND => Ok(QueuePoll::Missing),
            status if status.is_server_error() => {
                let body = limited_body(response).await;
                Ok(QueuePoll::Retry(format!("{status}: {body}")))
            }
            status if status.is_success() => response
                .json()
                .await
                .map(QueuePoll::Status)
                .context("decode queue status"),
            _ => Err(response_error(response, "queue status").await),
        }
    }

    /// Gives the current reservation (or queue spot) back. The unit is handed to
    /// the next queuer, which is what the cancellation scenario measures.
    ///
    /// A 404 means the flow is already gone (for example because the reservation
    /// timed out), which is not a failure for the load tester.
    pub async fn cancel(&self, session: &mut Session) -> Result<()> {
        let url = self
            .api_url
            .join("v1/queue")
            .context("construct queue-cancel URL")?;
        for attempt in 0..CANCEL_ATTEMPTS {
            let token = session.access_token(&self.http, &self.token_url).await?;
            let response = self
                .http
                .delete(url.clone())
                .bearer_auth(token)
                .send()
                .await
                .context(format!("cancel queue for {}", session.user_id))?;
            match response.status() {
                StatusCode::NOT_FOUND => return Ok(()),
                status if status.is_success() => return Ok(()),
                // Another request holds the purchase-flow row, which is the same
                // lock the queue and purchase endpoints take.
                StatusCode::FORBIDDEN if attempt + 1 < CANCEL_ATTEMPTS => {
                    tokio::time::sleep(CANCEL_RETRY_INTERVAL).await;
                }
                _ => return Err(response_error(response, "queue cancel").await),
            }
        }
        Err(error(format!(
            "{} could not cancel its reservation",
            session.user_id
        )))
    }

    /// Buys the reserved product with the free provider.
    ///
    /// `product` is the reserved product, which is the base ticket when the
    /// release pushed the caller's kind down.
    pub async fn buy_free(
        &self,
        session: &mut Session,
        product: Uuid,
        activity_id: Uuid,
    ) -> Result<BuyOutcome> {
        let url = self
            .api_url
            .join(&format!("v1/products/{product}/purchase"))
            .context("construct purchase URL")?;
        let token = session.access_token(&self.http, &self.token_url).await?;
        let response = self
            .http
            .post(url)
            .bearer_auth(token)
            .json(&PurchaseRequest {
                provider: "free",
                addons: Vec::new(),
                redirect_url: None,
                activity_id: Some(activity_id),
            })
            .send()
            .await
            .context(format!("buy free product for {}", session.user_id))?;
        if response.status().is_success() {
            return Ok(BuyOutcome::Started);
        }
        // `bad_frontend_code` is the 403 here, and it carries both "another
        // request is handling this purchase flow" and "you don't have a
        // reservation right now".
        if response.status() == StatusCode::FORBIDDEN || response.status().is_server_error() {
            let api_error: ApiError = response.json().await.context("decode purchase error")?;
            if api_error.message.contains("reservation") {
                return Ok(BuyOutcome::ReservationGone);
            }
            return Ok(BuyOutcome::Retry(api_error.message));
        }
        Err(response_error(response, "free purchase").await)
    }

    /// Whether the caller owns an un-refunded copy of `product`.
    pub async fn owns(&self, session: &mut Session, product: Uuid) -> Result<bool> {
        let url = self
            .api_url
            .join("v1/purchases")
            .context("construct purchases URL")?;
        let token = session.access_token(&self.http, &self.token_url).await?;
        let response = self
            .http
            .get(url)
            .bearer_auth(token)
            .send()
            .await
            .context(format!("list purchases for {}", session.user_id))?;
        let purchases: Vec<OwnedPurchase> = decode_success(response, "purchases request").await?;
        Ok(purchases.iter().any(|purchase| {
            purchase.product_id == product && purchase.owned_by_me && !purchase.refunded
        }))
    }
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub enum PurchaseStatus {
    ReleaseQueued,
    ReservationQueued,
    Reserved,
    Buying,
    Purchased,
}

#[derive(Clone, Debug)]
pub enum QueueEntry {
    Status(PurchaseStatus),
    SoldOut,
    Retry(String),
}

#[derive(Clone, Debug)]
pub enum BuyOutcome {
    Started,
    /// Another request holds the purchase flow; retry.
    Retry(String),
    /// The reservation timed out or was cancelled; poll the queue again.
    ReservationGone,
}

#[derive(Debug, Deserialize)]
struct ApiError {
    message: String,
    field: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct QueueResponse {
    /// For a reservation this is the granted product; for a queue it is the
    /// wanted product (`original_product_id` when it was pushed down).
    pub ticket_kind: Uuid,
    pub placement: Option<i32>,
    pub timeout: Option<String>,
    pub start_transaction_before: Option<String>,
}

#[derive(Debug)]
pub enum QueuePoll {
    Status(QueueResponse),
    Missing,
    Retry(String),
}

#[derive(Serialize)]
struct PurchaseRequest<'a> {
    provider: &'a str,
    addons: Vec<()>,
    redirect_url: Option<String>,
    activity_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
struct OwnedPurchase {
    product_id: Uuid,
    owned_by_me: bool,
    refunded: bool,
}
