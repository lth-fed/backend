#![allow(
    clippy::field_scoped_visibility_modifiers,
    reason = "API DTOs are constructed by sibling ticket modules"
)]

use poem_openapi::{Enum, Object};
use sqlx::types::time::OffsetDateTime;
use uuid::Uuid;

use crate::InternationalizedString as IS;
use crate::activities::PoemLocation;

#[derive(Debug, Clone, Copy, Enum, PartialEq, Eq)]
#[oai(rename_all = "lowercase")]
pub enum PurchaseProvider {
    Swish,
    Sumup,
    Free,
}
#[derive(Debug, Clone, Object)]
pub struct BoughtAddon {
    pub(super) id: Uuid,
    pub(super) selected_text: Option<String>,
    pub(super) selected_options: Option<Vec<i32>>,
}
#[derive(Debug, Clone, Object)]
pub struct BuyTicketRequest {
    pub(super) ticket_kind: Uuid,
    /// Doesn't matter for free tickets.
    pub(super) provider: PurchaseProvider,
    pub(super) addons: Vec<BoughtAddon>,
    /// Required for `SumUp`.
    pub(super) redirect_url: Option<String>,
    /// The activity the user is buying from; stored on the purchase. Omit when not buying from an
    /// activity view.
    pub(super) activity_id: Option<Uuid>,
}
#[derive(Debug, Clone, Object)]
pub struct BuyTicketResponse {
    /// Not null when using [`PurchaseProvider::Swish`].
    pub(super) payment_request_token: Option<String>,
    /// Not null when using [`PurchaseProvider::Sumup`].
    /// Open this in a new browser context.
    /// Close that context when [`BuyTicketRequest::redirect_url`] is reached.
    pub(super) redirect_url: Option<String>,
}
#[derive(Debug, Clone, Copy, Object)]
pub struct QueueRequest {
    pub(super) ticket_kind: Uuid,
}
#[derive(Debug, Clone, Copy, Object)]
pub struct QueueResponse {
    pub(super) ticket_kind: Uuid,
    /// A placement of 0 indicates you can buy the ticket.
    /// `None` indicates the tickets have not yet been released.
    pub(super) placement: Option<i32>,
    /// When the ticket will be made unavailable for purchase, i.e. the reservation ran out.
    /// Will be not null when placement is 0.
    pub(super) timeout: Option<OffsetDateTime>,
    /// When transactions at latest should be conducted.
    /// Will be not null when placement is 0.
    pub(super) start_transaction_before: Option<OffsetDateTime>,
}
#[derive(Debug, Clone, Copy, Enum)]
pub enum PurchaseStatus {
    /// Standing in release queue (tickets have not been released yet).
    /// Request the queue endpoint to get queue status.
    ReleaseQueued,
    /// Standing in reservation queue (tickets have been released).
    /// Request the queue endpoint to get queue status.
    ReservationQueued,
    /// Ready to be transacted.
    Reserved,
    /// Transaction is happening. Making another transaction request will override the current
    /// transaction.
    Buying,
    /// User owns the ticket now.
    Purchased,
}
#[allow(
    clippy::struct_excessive_bools,
    reason = "mirrors independent product_addons columns"
)]
#[derive(Object, Debug)]
pub struct Addon {
    pub id: Uuid,
    pub name: IS,
    pub multiple_alternatives: bool,
    pub has_text_field: bool,
    pub required: bool,
    /// The add-on the apps fill from the buyer's saved dietary preferences (`GET /v0/user`).
    /// Free text only; at most one per add-on set.
    #[oai(default)]
    pub is_dietary_preferences: bool,
}
#[derive(Object, Debug)]
pub struct PurchasedAddon {
    #[oai(flatten)]
    pub inner: Addon,
    pub options: Vec<AddonOption>,
    pub selected_options: Vec<i32>,
    pub selected_text: String,
}
#[derive(Object, Clone, Debug)]
pub struct AddonOption {
    pub id: Uuid,
    pub idx: i32,
    pub name: IS,
    pub price: i64,
    // for admins mostly
    pub bookkeeping_prices: Vec<i64>,
    pub bookkeeping_price_categories: Vec<String>,
}
#[derive(Object, Debug)]
pub struct AvailableAddon {
    #[oai(flatten)]
    pub inner: Addon,
    pub options: Vec<AddonOption>,
}

#[allow(clippy::module_name_repetitions, reason = "Base is a shit name")]
#[derive(Object, Debug)]
pub struct TicketBase {
    #[allow(clippy::struct_field_names, reason = "reasonable name")]
    pub ticket_kind_id: Uuid,
    #[allow(clippy::struct_field_names, reason = "reasonable name")]
    pub ticket_kind_name: IS,
    pub activity_id: Uuid,
}
#[derive(Object, Debug)]
pub(super) struct PurchasedTicket {
    #[oai(flatten)]
    pub(super) inner: TicketBase,
    pub(super) id: Uuid,
    pub(super) activity_location: PoemLocation,
    pub(super) activity_title: IS,
    pub(super) creator_id: Uuid,
    pub(super) creator_path: String,
    pub(super) creator_name: IS,
    pub(super) time_start: OffsetDateTime,
    pub(super) time_end: OffsetDateTime,
    pub(super) purchased_addons: Vec<PurchasedAddon>,
    /// The latest use; its id is the QR payload. `None` until the first use.
    pub(super) last_use_id: Option<Uuid>,
    /// False if we have transferred it.
    pub(super) owned_by_me: bool,
}
#[derive(Object, Debug)]
pub struct Kind {
    #[oai(flatten)]
    pub inner: TicketBase,
    pub price: i64,
    pub purchasing_available_start: OffsetDateTime,
    pub purchasing_available_stop: OffsetDateTime,
    pub max_tickets: i32,
    pub for_visibility: bool,
    pub min_tickets: i32,
    pub reserved_or_purchased_tickets: i32,
    pub allow_transfer_ticket_start: OffsetDateTime,
    pub allow_transfer_ticket_stop: OffsetDateTime,
    /// A recipient must belong to one of these groups or a descendant.
    pub transfer_group_ids: Vec<Uuid>,
    pub has_been_purchased: bool,
    pub has_been_released: bool,
    pub allowed_group_ids: Vec<Uuid>,
    pub available_addons: Vec<AvailableAddon>,
}

impl Kind {
    pub(crate) fn activity_id(&self) -> Uuid {
        self.inner.activity_id
    }
}
