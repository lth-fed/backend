mod admin;
mod api;
mod auth;
mod error;
mod http;
mod scenario;
mod stats;
mod verify;

use std::io::Write as _;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration as StdDuration;

use admin::AdminClient;
use api::{ApiClient, BuyOutcome, PurchaseStatus, QueueEntry, QueuePoll};
use auth::Session;
use clap::Parser;
use error::{Result, ResultContext as _, error};
use reqwest::{Client, Url};
use scenario::ScenarioRequest;
use sqlx::postgres::PgPoolOptions;
use stats::{SampleStatus, Stats};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::task::JoinSet;
use uuid::Uuid;

const DEFAULT_CLIENTS: usize = 1_001;
const QUEUE_POLL_INTERVAL: StdDuration = StdDuration::from_secs(15);
const RETRY_INTERVAL: StdDuration = StdDuration::from_secs(1);
const PURCHASE_FLOW_RETRY_INTERVAL: StdDuration = StdDuration::from_secs(3);
const QUEUE_ENTRY_ATTEMPTS: usize = 10;
/// 3 s apart, which covers a reservation's lifetime.
const PURCHASE_ATTEMPTS: usize = 200;
/// How long a client waits for its free purchase to be confirmed.
const PURCHASE_CONFIRMATION_TIMEOUT: StdDuration = StdDuration::from_mins(10);
/// Minilith's release loop claims due release groups once a minute, at `xx:58`.
const RELEASE_TICK_SECOND: u8 = 58;

#[derive(Debug, Parser)]
#[command(
    about = "Load-test Minilith's product queue and release with real test-provider accounts"
)]
struct Args {
    /// Group path the admin token directly administers. It must have a sales
    /// target, since the scenario's activity books its sales in it.
    #[arg(long)]
    group_path: String,
    /// OIDC bearer token of a user that directly administers `--group-path`.
    #[arg(long, env = "ADMIN_TOKEN")]
    admin_token: String,
    /// Number of concurrent frontend clients to simulate.
    #[arg(long, default_value_t = DEFAULT_CLIENTS)]
    clients: usize,
    /// Number of extra ticket kinds beside the activity's base ticket. All of
    /// them share one `sales_start`, so they are released as one group.
    #[arg(long, default_value_t = 1)]
    kinds: usize,
    /// `sales_stock` of the base ticket and of every extra kind.
    #[arg(long, default_value_t = 100)]
    stock_per_kind: i32,
    /// Minimum number of seconds until the products' `sales_start`, rounded up
    /// to the release tick.
    #[arg(long, default_value_t = 0)]
    release_in: u64,
    /// Percentage of clients that give their reservation back instead of buying.
    #[arg(long, default_value_t = 10)]
    cancel_percent: usize,
    /// Minilith API base URL (no version prefix).
    #[arg(long, default_value = "https://localhost:8050/")]
    api_url: Url,
    /// fed-auth base URL.
    #[arg(long, default_value = "https://localhost:8051/")]
    auth_url: Url,
    /// `PostgreSQL` connection, used only for the post-run invariants. Without
    /// it the run skips the validation step.
    #[arg(long, env = "DATABASE_URL")]
    database_url: Option<String>,
    /// Prefix before each numeric test identity. Defaults to a fresh value per run.
    #[arg(long)]
    user_prefix: Option<String>,
}

#[derive(Clone, Copy, Debug)]
enum ClientOutcome {
    Purchased,
    SoldOut,
    Cancelled,
}

#[derive(Clone, Debug)]
struct RunContext {
    api: ApiClient,
    stats: Arc<Stats>,
    sample: SampleStatus,
    /// The product this client queues for; the release may push it down to the
    /// base ticket, which is then what it buys.
    wanted: Uuid,
    /// Every product in the scenario, used when the queue flow is already gone.
    products: Arc<[Uuid]>,
    activity_id: Uuid,
    cancel: bool,
    release: OffsetDateTime,
    release_label: String,
}

#[tokio::main]
async fn main() -> ExitCode {
    drop(dotenvy::dotenv());
    match run(Args::parse()).await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => {
            println!("\nthe run finished, but the post-run invariants did not hold");
            ExitCode::FAILURE
        }
        Err(source) => {
            eprintln!("load test failed: {source}");
            ExitCode::FAILURE
        }
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "linear orchestration is easier to audit in one place"
)]
async fn run(mut args: Args) -> Result<bool> {
    validate(&args)?;
    ensure_trailing_slash(&mut args.api_url);
    ensure_trailing_slash(&mut args.auth_url);
    let callback_url = args
        .api_url
        .join("v0/user/auth-callback/v1")
        .context("construct Minilith auth callback URL")?;
    let mut redirect_url = args.api_url.clone();
    redirect_url.set_path("/loadtesting/callback");
    redirect_url.set_query(None);
    redirect_url.set_fragment(None);
    let user_prefix = args.user_prefix.clone().unwrap_or_else(fresh_user_prefix);
    let release_at = release_tick(
        OffsetDateTime::now_utc()
            + time::Duration::seconds(i64::try_from(args.release_in).context("release lead")?),
    );
    let release_label = format_time(release_at);

    println!("Minilith: {}", args.api_url);
    println!("fed-auth: {}", args.auth_url);
    println!("group path: {}", args.group_path);
    println!("clients: {}", args.clients);
    println!(
        "kinds: {} (base ticket + extras), stock per kind: {}",
        args.kinds + 1,
        args.stock_per_kind
    );
    println!("cancel percent: {}", args.cancel_percent);
    println!("release: {release_label}");
    println!("user prefix: {user_prefix}");
    if args.clients <= 1_000 {
        println!("warning: this run does not meet the plan's >1000-client load target");
    }

    let http = Client::builder()
        .tls_danger_accept_invalid_certs(true)
        .redirect(reqwest::redirect::Policy::none())
        .pool_max_idle_per_host(args.clients)
        .build()
        .context("build HTTP client")?;
    let admin = AdminClient::new(http.clone(), args.api_url.clone(), args.admin_token.clone());
    let scenario = scenario::create(
        &admin,
        &ScenarioRequest {
            creator_group_path: &args.group_path,
            release_at,
            extra_kinds: args.kinds,
            stock_per_kind: args.stock_per_kind,
        },
    )
    .await?;
    println!(
        "scenario group: {} ({})",
        scenario.group_path, scenario.group_id
    );
    for kind in &scenario.kinds {
        println!(
            "{} ticket: {} (stock {})",
            kind.label, kind.product_id, kind.initial_stock
        );
    }

    let stats = Arc::new(Stats::default());
    let sample = SampleStatus::default();
    sample.set(Some(release_label.clone()), "authenticating", None);
    let dashboard_stop = Arc::new(AtomicBool::new(false));
    let dashboard = tokio::spawn(display_dashboard(
        Arc::clone(&stats),
        sample.clone(),
        Arc::clone(&dashboard_stop),
        args.clients,
    ));
    let reported_errors = Arc::new(AtomicUsize::new(0));
    let interrupt = tokio::signal::ctrl_c();
    tokio::pin!(interrupt);

    let mut login_tasks = JoinSet::new();
    for index in 0..args.clients {
        let http = http.clone();
        let auth_url = args.auth_url.clone();
        let redirect_url = redirect_url.clone();
        let callback_url = callback_url.clone();
        let user_prefix = user_prefix.clone();
        login_tasks.spawn(async move {
            auth::login(
                &http,
                &auth_url,
                &redirect_url,
                &callback_url,
                &user_prefix,
                index,
            )
            .await
        });
    }

    let mut sessions = Vec::with_capacity(args.clients);
    while !login_tasks.is_empty() {
        tokio::select! {
            signal = &mut interrupt => {
                signal.context("listen for Ctrl+C")?;
                login_tasks.abort_all();
            }
            result = login_tasks.join_next() => {
                match result {
                    Some(Ok(Ok(session))) => {
                        stats.authenticated.fetch_add(1, Ordering::Relaxed);
                        sessions.push(session);
                    }
                    Some(Ok(Err(source))) => {
                        stats.finished.fetch_add(1, Ordering::Relaxed);
                        record_error(&stats, &reported_errors, source.as_ref());
                    }
                    Some(Err(source)) if !source.is_cancelled() => {
                        stats.finished.fetch_add(1, Ordering::Relaxed);
                        record_error(&stats, &reported_errors, &source);
                    }
                    Some(Err(_)) | None => {}
                }
            }
        }
    }
    if sessions.is_empty() {
        stop_dashboard(&dashboard_stop, dashboard, &stats, &sample, args.clients).await;
        return Err(error("no client completed the login flow"));
    }

    let user_ids: Vec<String> = sessions
        .iter()
        .map(|session| session.user_id.clone())
        .collect();
    scenario::grant_memberships(&admin, scenario.group_id, &user_ids).await?;

    let api = ApiClient::new(http, args.api_url.clone(), &args.auth_url)?;
    let products: Arc<[Uuid]> = Arc::from(scenario.product_ids());
    let mut client_tasks = JoinSet::new();
    for (session, kind) in sessions
        .into_iter()
        .zip(scenario.kinds.iter().cloned().cycle())
    {
        let context = RunContext {
            api: api.clone(),
            stats: Arc::clone(&stats),
            sample: sample.clone(),
            wanted: kind.product_id,
            products: Arc::clone(&products),
            activity_id: scenario.activity_id,
            // Spread the cancelling clients evenly over the run instead of
            // taking one contiguous block of indices.
            cancel: args.cancel_percent != 0
                && session.index.saturating_mul(100) / args.clients < args.cancel_percent,
            release: release_at,
            release_label: release_label.clone(),
        };
        client_tasks.spawn(async move { run_client(session, context).await });
    }

    let mut interrupted = false;
    while !client_tasks.is_empty() {
        tokio::select! {
            signal = &mut interrupt => {
                signal.context("listen for Ctrl+C")?;
                interrupted = true;
                client_tasks.abort_all();
            }
            result = client_tasks.join_next() => {
                match result {
                    Some(Ok(Ok(ClientOutcome::Purchased))) => {
                        stats.purchased.fetch_add(1, Ordering::Relaxed);
                        stats.finished.fetch_add(1, Ordering::Relaxed);
                    }
                    Some(Ok(Ok(ClientOutcome::SoldOut))) => {
                        stats.sold_out.fetch_add(1, Ordering::Relaxed);
                        stats.finished.fetch_add(1, Ordering::Relaxed);
                    }
                    Some(Ok(Ok(ClientOutcome::Cancelled))) => {
                        stats.finished.fetch_add(1, Ordering::Relaxed);
                    }
                    Some(Ok(Err(source))) => {
                        stats.finished.fetch_add(1, Ordering::Relaxed);
                        record_error(&stats, &reported_errors, source.as_ref());
                    }
                    Some(Err(source)) if !source.is_cancelled() => {
                        stats.finished.fetch_add(1, Ordering::Relaxed);
                        record_error(&stats, &reported_errors, &source);
                    }
                    Some(Err(_)) | None => {}
                }
            }
        }
        if interrupted {
            while client_tasks.join_next().await.is_some() {}
        }
    }

    stop_dashboard(&dashboard_stop, dashboard, &stats, &sample, args.clients).await;
    if interrupted {
        return Ok(true);
    }
    let Some(database_url) = args.database_url.as_deref() else {
        println!("no DATABASE_URL, skipping the post-run invariants");
        return Ok(true);
    };
    let database = PgPoolOptions::new()
        .max_connections(5)
        .connect(database_url)
        .await
        .context("connect to PostgreSQL for the post-run invariants")?;
    verify::check(&database, &scenario).await
}

fn validate(args: &Args) -> Result<()> {
    if args.clients == 0 {
        return Err(error("--clients must be greater than zero"));
    }
    if args.stock_per_kind < 0 {
        return Err(error("--stock-per-kind must not be negative"));
    }
    if args.cancel_percent > 100 {
        return Err(error("--cancel-percent must be between 0 and 100"));
    }
    if args.admin_token.trim().is_empty() {
        return Err(error("--admin-token must not be empty"));
    }
    Ok(())
}

#[allow(
    clippy::too_many_lines,
    reason = "the queue state machine is clearer when kept together"
)]
async fn run_client(mut session: Session, context: RunContext) -> Result<ClientOutcome> {
    let is_sample = session.index == 0;
    let enter_at = context.release - time::Duration::minutes(10);
    if is_sample {
        context.sample.set(
            Some(context.release_label.clone()),
            "waiting for the entry window",
            None,
        );
    }
    if enter_at > OffsetDateTime::now_utc() {
        sleep_until(enter_at).await;
    }

    let Some(initial) = enter_queue(&mut session, &context, is_sample).await? else {
        return Ok(ClientOutcome::SoldOut);
    };
    let mut counted_reservation_queue = false;
    match initial {
        PurchaseStatus::ReleaseQueued => {
            context.stats.release_queued.fetch_add(1, Ordering::Relaxed);
            let jitter_millis = u64::try_from(session.index % 101).unwrap_or_default() * 100;
            let first_poll = context.release
                + time::Duration::SECOND * 5
                + time::Duration::milliseconds(i64::try_from(jitter_millis).unwrap_or_default());
            if is_sample {
                context.sample.set(
                    Some(context.release_label.clone()),
                    "release queue",
                    Some(format_time(first_poll)),
                );
            }
            sleep_until(first_poll).await;
        }
        PurchaseStatus::ReservationQueued => {
            context
                .stats
                .reservation_queued
                .fetch_add(1, Ordering::Relaxed);
            counted_reservation_queue = true;
        }
        PurchaseStatus::Reserved | PurchaseStatus::Buying | PurchaseStatus::Purchased => {}
    }

    'poll: loop {
        match context.api.queue_status(&mut session).await? {
            QueuePoll::Retry(message) => {
                let next_poll = OffsetDateTime::now_utc() + time::Duration::seconds(1);
                if is_sample {
                    context.sample.set(
                        Some(context.release_label.clone()),
                        format!("queue poll retry: {message}"),
                        Some(format_time(next_poll)),
                    );
                }
                tokio::time::sleep(RETRY_INTERVAL).await;
            }
            QueuePoll::Missing => {
                if owns_any(&mut session, &context).await? {
                    if is_sample {
                        context
                            .sample
                            .set(Some(context.release_label.clone()), "purchased", None);
                    }
                    return Ok(ClientOutcome::Purchased);
                }
                if is_sample {
                    context
                        .sample
                        .set(Some(context.release_label.clone()), "sold out", None);
                }
                return Ok(ClientOutcome::SoldOut);
            }
            QueuePoll::Status(status) => match status.placement {
                Some(0) => {
                    if status.timeout.is_none() || status.start_transaction_before.is_none() {
                        return Err(error("reservation response omitted its deadlines"));
                    }
                    context.stats.reserved.fetch_add(1, Ordering::Relaxed);
                    if context.cancel {
                        return cancel_reservation(&mut session, &context, is_sample).await;
                    }
                    if is_sample {
                        context.sample.set(
                            Some(context.release_label.clone()),
                            format!(
                                "reserved until {}",
                                status.timeout.as_deref().unwrap_or("unknown")
                            ),
                            None,
                        );
                    }
                    // The release pushes leftovers down into the base ticket, so
                    // the granted product is what gets bought.
                    let mut attempts = 0;
                    loop {
                        match context
                            .api
                            .buy_free(&mut session, status.ticket_kind, context.activity_id)
                            .await?
                        {
                            BuyOutcome::Started => break,
                            BuyOutcome::Retry(message) => {
                                attempts += 1;
                                if attempts == PURCHASE_ATTEMPTS {
                                    return Err(error(format!(
                                        "{} could not buy product {}: {message}",
                                        session.user_id, status.ticket_kind
                                    )));
                                }
                                if is_sample {
                                    let retry_at =
                                        OffsetDateTime::now_utc() + time::Duration::seconds(3);
                                    context.sample.set(
                                        Some(context.release_label.clone()),
                                        format!("purchase retry: {message}"),
                                        Some(format_time(retry_at)),
                                    );
                                }
                                tokio::time::sleep(PURCHASE_FLOW_RETRY_INTERVAL).await;
                            }
                            BuyOutcome::ReservationGone => {
                                if is_sample {
                                    context.sample.set(
                                        Some(context.release_label.clone()),
                                        "reservation gone, polling the queue",
                                        None,
                                    );
                                }
                                continue 'poll;
                            }
                        }
                    }
                    return wait_for_purchase(
                        &mut session,
                        &context,
                        status.ticket_kind,
                        is_sample,
                    )
                    .await;
                }
                Some(placement) if placement > 0 => {
                    if !counted_reservation_queue {
                        context
                            .stats
                            .reservation_queued
                            .fetch_add(1, Ordering::Relaxed);
                        counted_reservation_queue = true;
                    }
                    let next_poll = OffsetDateTime::now_utc() + time::Duration::seconds(15);
                    if is_sample {
                        context.sample.set(
                            Some(context.release_label.clone()),
                            format!("reservation queue, {placement} ahead"),
                            Some(format_time(next_poll)),
                        );
                    }
                    tokio::time::sleep(QUEUE_POLL_INTERVAL).await;
                }
                Some(_) | None => {
                    let next_poll = OffsetDateTime::now_utc() + time::Duration::seconds(15);
                    if is_sample {
                        context.sample.set(
                            Some(context.release_label.clone()),
                            "release resolving",
                            Some(format_time(next_poll)),
                        );
                    }
                    tokio::time::sleep(QUEUE_POLL_INTERVAL).await;
                }
            },
        }
    }
}

/// Enters the queue, retrying the 400s Minilith answers with while it tears down
/// a stale purchase flow.
async fn enter_queue(
    session: &mut Session,
    context: &RunContext,
    is_sample: bool,
) -> Result<Option<PurchaseStatus>> {
    for attempt in 0..QUEUE_ENTRY_ATTEMPTS {
        match context.api.queue(session, context.wanted).await? {
            QueueEntry::Status(status) => return Ok(Some(status)),
            QueueEntry::SoldOut => return Ok(None),
            QueueEntry::Retry(message) => {
                if is_sample {
                    context.sample.set(
                        Some(context.release_label.clone()),
                        format!("queue entry retry: {message}"),
                        Some(format_time(
                            OffsetDateTime::now_utc() + PURCHASE_FLOW_RETRY_INTERVAL,
                        )),
                    );
                }
                if attempt + 1 == QUEUE_ENTRY_ATTEMPTS {
                    return Err(error(format!(
                        "{} could not enter the queue: {message}",
                        session.user_id
                    )));
                }
                tokio::time::sleep(PURCHASE_FLOW_RETRY_INTERVAL).await;
            }
        }
    }
    Err(error("the queue-entry retry loop ended unexpectedly"))
}

/// Gives the reservation back after a short delay so the next queuer is
/// promoted into the freed unit.
async fn cancel_reservation(
    session: &mut Session,
    context: &RunContext,
    is_sample: bool,
) -> Result<ClientOutcome> {
    let delay = StdDuration::from_secs(2 + u64::try_from(session.index % 7).unwrap_or_default());
    if is_sample {
        context.sample.set(
            Some(context.release_label.clone()),
            "cancelling the reservation",
            Some(format_time(
                OffsetDateTime::now_utc()
                    + time::Duration::try_from(delay).unwrap_or(time::Duration::ZERO),
            )),
        );
    }
    tokio::time::sleep(delay).await;
    context.api.cancel(session).await?;
    context.stats.cancelled.fetch_add(1, Ordering::Relaxed);
    if is_sample {
        context.sample.set(
            Some(context.release_label.clone()),
            "cancelled the reservation",
            None,
        );
    }
    Ok(ClientOutcome::Cancelled)
}

async fn wait_for_purchase(
    session: &mut Session,
    context: &RunContext,
    product: Uuid,
    is_sample: bool,
) -> Result<ClientOutcome> {
    let give_up_at = OffsetDateTime::now_utc()
        + time::Duration::try_from(PURCHASE_CONFIRMATION_TIMEOUT).unwrap_or(time::Duration::ZERO);
    loop {
        match context.api.owns(session, product).await {
            Ok(true) => {
                if is_sample {
                    context
                        .sample
                        .set(Some(context.release_label.clone()), "purchased", None);
                }
                return Ok(ClientOutcome::Purchased);
            }
            Ok(false) => {}
            Err(source) => {
                if is_sample {
                    context.sample.set(
                        Some(context.release_label.clone()),
                        format!("purchase verification retry: {source}"),
                        Some(format_time(
                            OffsetDateTime::now_utc() + time::Duration::seconds(1),
                        )),
                    );
                }
            }
        }
        if OffsetDateTime::now_utc() > give_up_at {
            return Err(error(format!(
                "{} did not own product {product} after the confirmation timeout",
                session.user_id
            )));
        }
        if is_sample {
            context.sample.set(
                Some(context.release_label.clone()),
                "waiting for purchased ticket",
                Some(format_time(
                    OffsetDateTime::now_utc() + time::Duration::seconds(1),
                )),
            );
        }
        tokio::time::sleep(RETRY_INTERVAL).await;
    }
}

async fn owns_any(session: &mut Session, context: &RunContext) -> Result<bool> {
    for product in context.products.iter() {
        if context.api.owns(session, *product).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn display_dashboard(
    stats: Arc<Stats>,
    sample: SampleStatus,
    stop: Arc<AtomicBool>,
    total: usize,
) {
    while !stop.load(Ordering::Relaxed) {
        print!("\x1b[2K\r{} | {}", stats.summary(total), sample.summary());
        drop(std::io::stdout().flush());
        tokio::time::sleep(StdDuration::from_secs(1)).await;
    }
}

async fn stop_dashboard(
    stop: &AtomicBool,
    dashboard: tokio::task::JoinHandle<()>,
    stats: &Stats,
    sample: &SampleStatus,
    total: usize,
) {
    stop.store(true, Ordering::Relaxed);
    drop(dashboard.await);
    println!("\n{}", stats.summary(total));
    println!("{}", sample.summary());
}

fn record_error(stats: &Stats, reported_errors: &AtomicUsize, source: &dyn std::error::Error) {
    stats.errors.fetch_add(1, Ordering::Relaxed);
    let reported = reported_errors.fetch_add(1, Ordering::Relaxed);
    if reported < 10 {
        eprintln!("\nclient error: {source}");
    } else if reported == 10 {
        eprintln!("\nadditional client errors are only included in the aggregate count");
    }
}

async fn sleep_until(target: OffsetDateTime) {
    let millis = (target - OffsetDateTime::now_utc()).whole_milliseconds();
    if let Ok(millis) = u64::try_from(millis) {
        tokio::time::sleep(StdDuration::from_millis(millis)).await;
    }
}

/// Minilith releases a group at the `xx:58` tick, so a `sales_start` just before
/// that tick needs no extra waiting.
fn release_tick(desired: OffsetDateTime) -> OffsetDateTime {
    let second = desired.second();
    let delta = if second <= RELEASE_TICK_SECOND {
        RELEASE_TICK_SECOND - second
    } else {
        60 - second + RELEASE_TICK_SECOND
    };
    desired + time::Duration::seconds(i64::from(delta)) - time::Duration::SECOND
}

fn format_time(value: OffsetDateTime) -> String {
    value.format(&Rfc3339).unwrap_or_else(|_| value.to_string())
}

fn fresh_user_prefix() -> String {
    let run_id: String = Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(8)
        .collect();
    format!("loadtest-{run_id}")
}

fn ensure_trailing_slash(url: &mut Url) {
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
}
