//! Background sync worker — polls for pending sync jobs and runs `TripIt` imports.

use crate::{
    auth::decrypt_token,
    db,
    geocode::Geocoder,
    integrations::{
        airlabs::AirLabsClient,
        darwin::DarwinClient,
        db_ris::DbRisClient,
        flight_status::{FlightStatusApi, FlightStatusError},
        opensky::OpenSkyClient,
        rail_status::RailStatusApi,
        transitland::rail_status_impl::TransitlandRailClient,
        tripit::{self, FetchError, TripItApi, TripItAuth, TripItClient},
    },
};
use sqlx::SqlitePool;
use std::{fmt::Write as _, time::Instant};
use tokio::sync::watch;

/// How long a status stays current for a journey more than a day away.
const UPCOMING_TTL_SECS: i64 = 24 * 60 * 60;
/// How long a status stays current around the day of travel.
const TRAVEL_DAY_TTL_SECS: i64 = 2 * 60 * 60;
/// A journey in the past no longer changes.
const PAST_TTL_SECS: i64 = 365 * 24 * 60 * 60;
/// How long to wait before repeating a lookup that failed.
const FAILED_CHECK_RETRY_SECS: i64 = 30 * 60;

/// Record when `provider` should next be asked about a journey.
async fn schedule_check(pool: &SqlitePool, hop_id: i64, provider: &str, after_secs: i64) {
    if let Err(err) = (db::status_enrichments::ScheduleCheck {
        hop_id,
        provider,
        after_secs,
    })
    .execute(pool)
    .await
    {
        tracing::warn!(hop_id, provider, error = %err, "failed to schedule status check");
    }
}

/// How often the worker runs a periodic enrichment sweep across all users.
const PERIODIC_ENRICHMENT_INTERVAL: std::time::Duration = std::time::Duration::from_hours(4);

/// Backoff duration after an external API signals rate limiting.
const RATE_LIMIT_BACKOFF: std::time::Duration = std::time::Duration::from_hours(1);

/// Result of a successful `TripIt` sync — counts and duration.
#[derive(Debug)]
pub(crate) struct SyncOutcome {
    pub(crate) trips_fetched: u64,
    pub(crate) hops_fetched: u64,
    /// Trips `TripIt` lists that could not be read.
    pub(crate) trips_failed: u64,
    /// Journeys moved to the trash because `TripIt` no longer has them.
    pub(crate) hops_removed: u64,
    pub(crate) duration_ms: u64,
}

/// Errors that can occur during a `TripIt` sync.
#[derive(Debug, thiserror::Error)]
pub(crate) enum SyncError {
    #[error("TripIt API error: {0}")]
    Fetch(#[from] FetchError),

    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),

    #[error("count overflow for {0}")]
    CountOverflow(&'static str),
}

/// Run a full sync from `TripIt` for a specific user.
///
/// # Errors
///
/// Returns [`SyncError::Fetch`] on `TripIt` API failures, [`SyncError::Database`]
/// on database errors, or [`SyncError::CountOverflow`] if counts exceed `i64`.
pub(crate) async fn sync_all(
    api: &dyn TripItApi,
    geocoder: &crate::geocode::Geocoder,
    pool: &SqlitePool,
    user_id: i64,
) -> Result<SyncOutcome, SyncError> {
    let started_at = Instant::now();
    let mut state = db::sync_state::GetOrCreate { user_id }
        .execute(pool)
        .await?;

    tracing::info!(user_id, "sync started");

    state.sync_status = "running".to_string();
    db::sync_state::Update {
        user_id,
        state: &state,
    }
    .execute(pool)
    .await?;

    let sync_result = async {
        let fetched = tripit::fetch_trips(api, geocoder).await?;
        let trips_fetched = count(fetched.trips.len());
        let trips_failed = count(fetched.failed.len());
        tracing::info!(
            user_id,
            trips_fetched,
            trips_failed,
            "fetched trips from TripIt"
        );

        let (hops_fetched, hops_removed) = import_tripit_trips(pool, user_id, &fetched).await?;

        let now = sqlx::query_scalar!("SELECT datetime('now')")
            .fetch_one(pool)
            .await?;

        state.last_sync_at = now;
        state.sync_status = "idle".to_string();
        state.trips_fetched =
            i64::try_from(trips_fetched).map_err(|_| SyncError::CountOverflow("trips_fetched"))?;
        state.hops_fetched =
            i64::try_from(hops_fetched).map_err(|_| SyncError::CountOverflow("hops_fetched"))?;
        state.trips_failed =
            i64::try_from(trips_failed).map_err(|_| SyncError::CountOverflow("trips_failed"))?;
        state.hops_removed =
            i64::try_from(hops_removed).map_err(|_| SyncError::CountOverflow("hops_removed"))?;
        db::sync_state::Update {
            user_id,
            state: &state,
        }
        .execute(pool)
        .await?;

        Ok(SyncOutcome {
            trips_fetched,
            hops_fetched,
            trips_failed,
            hops_removed,
            duration_ms: u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX),
        })
    }
    .await;

    match &sync_result {
        Ok(result) => tracing::info!(
            user_id,
            trips = result.trips_fetched,
            hops = result.hops_fetched,
            failed = result.trips_failed,
            removed = result.hops_removed,
            duration_ms = result.duration_ms,
            "sync completed",
        ),
        Err(err) => tracing::error!(user_id, error = %err, "sync failed"),
    }

    if sync_result.is_err() {
        state.sync_status = "idle".to_string();
        let _ = db::sync_state::Update {
            user_id,
            state: &state,
        }
        .execute(pool)
        .await;
    }

    sync_result
}

fn count(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}

/// Bring the user's journeys up to date with what `TripIt` returned. Returns
/// how many journeys were synced and how many were moved to the trash.
async fn import_tripit_trips(
    pool: &SqlitePool,
    user_id: i64,
    fetched: &tripit::FetchedTrips,
) -> Result<(u64, u64), SyncError> {
    let mut seen = Vec::new();
    for trip in &fetched.trips {
        let hop_ids = db::hops::SyncTripItTrip {
            user_id,
            tripit_id: &trip.id,
            name: &trip.display_name,
            hops: &trip.hops,
        }
        .execute(pool)
        .await?;
        tracing::debug!(
            user_id,
            trip_id = trip.id,
            hops = hop_ids.len(),
            "synced trip"
        );
        seen.extend(hop_ids);
    }

    if !fetched.is_complete() {
        tracing::warn!(
            user_id,
            listed = fetched.listed,
            failed = fetched.failed.len(),
            "fetch was incomplete, not removing any journeys",
        );
        return Ok((count(seen.len()), 0));
    }
    let active_trips: Vec<String> = fetched.trips.iter().map(|t| t.id.clone()).collect();
    let removed = db::hops::TrashMissingTripItHops {
        user_id,
        keep: &seen,
        active_trips: &active_trips,
    }
    .execute(pool)
    .await?;
    if removed > 0 {
        tracing::info!(
            user_id,
            removed,
            "moved journeys missing from TripIt to the trash"
        );
    }
    Ok((count(seen.len()), removed))
}

/// Configuration for the long-running sync worker process.
pub struct SyncWorkerConfig {
    pub pool: SqlitePool,
    pub encryption_key: [u8; 32],
    pub consumer_key: String,
    pub consumer_secret: String,
    pub poll_interval: std::time::Duration,
    pub airlabs_api_key: Option<String>,
    pub opensky_client_id: Option<String>,
    pub opensky_client_secret: Option<String>,
    pub darwin_api_token: Option<String>,
    pub db_ris_api_key: Option<String>,
    pub db_ris_client_id: Option<String>,
    pub transitland_api_key: Option<String>,
    pub vapid_private_key: Option<Vec<u8>>,
}

async fn is_check_pending(pool: &SqlitePool, hop_id: i64, provider: &str) -> bool {
    (db::status_enrichments::IsCheckPending { hop_id, provider })
        .execute(pool)
        .await
        .unwrap_or_else(|err| {
            tracing::warn!(hop_id, provider, error = %err, "failed to read status check time");
            false
        })
}

/// Whether a hop's departure is close enough to "now" that live status
/// transitions are worth pushing — roughly the travel day plus a small margin.
/// Keeps the delta-push feature from notifying about historical journeys whose
/// enrichment happens to refresh.
fn within_notify_window(start_date: &str) -> bool {
    let Some(dep) = start_date
        .get(..10)
        .and_then(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
    else {
        return false;
    };
    let days_until = (dep - chrono::Utc::now().date_naive()).num_days();
    (-1..=2).contains(&days_until)
}

/// Push a live status transition (delay, gate/terminal change, cancellation,
/// boarding/departed/landed) to the user, if push is configured and the hop is
/// within the notify window. Title carries the flight/train identifier + route;
/// the body is the human transition string.
async fn push_status_transition(
    config: &SyncWorkerConfig,
    user_id: i64,
    hop: &db::hops::Row,
    identifier: &str,
    body: &str,
) {
    let Some(vapid_key) = &config.vapid_private_key else {
        return;
    };
    if !within_notify_window(&hop.start_date) {
        return;
    }
    let title = format!(
        "{identifier} \u{00b7} {}\u{2192}{}",
        hop.origin_name, hop.dest_name
    );
    let url = format!("/journeys/{}", hop.id);
    tracing::info!(user_id, hop_id = hop.id, body, "pushing status transition");
    crate::server::push::send_to_user(&config.pool, vapid_key, user_id, &title, body, &url).await;
}

/// How long a status stays current, in seconds, given when the journey starts.
pub(crate) fn departure_aware_ttl(start_date: &str) -> i64 {
    let departure = start_date
        .get(..10)
        .and_then(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok());
    let Some(departure) = departure else {
        return UPCOMING_TTL_SECS;
    };
    match (departure - chrono::Utc::now().date_naive()).num_days() {
        ..=-2 => PAST_TTL_SECS,
        -1..=1 => TRAVEL_DAY_TTL_SECS,
        _ => UPCOMING_TTL_SECS,
    }
}

/// Run the sync worker loop, polling for pending jobs until shutdown.
///
/// # Errors
///
/// Returns an error if resetting stale jobs fails on startup.
pub async fn run_sync_worker(
    config: SyncWorkerConfig,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(), sqlx::Error> {
    let reset_jobs = db::sync_jobs::ResetStaleRunning
        .execute(&config.pool)
        .await?;
    let reset_states = db::sync_jobs::ResetStaleSyncStates
        .execute(&config.pool)
        .await?;
    if reset_jobs > 0 || reset_states > 0 {
        tracing::info!(
            reset_jobs,
            reset_states,
            "reset stale state from previous run"
        );
    }

    let mut last_enrichment_sweep = Instant::now()
        .checked_sub(PERIODIC_ENRICHMENT_INTERVAL)
        .unwrap_or_else(Instant::now);
    let mut opensky_backoff_until: Option<Instant> = None;

    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                tracing::info!("sync worker shutting down");
                return Ok(());
            }
            () = tokio::time::sleep(config.poll_interval) => {}
        }

        match db::sync_jobs::ClaimNext.execute(&config.pool).await {
            Ok(Some(job)) => {
                tracing::info!(job_id = job.id, user_id = job.user_id, "claimed sync job");
                opensky_backoff_until =
                    process_sync_job(&config, &job, opensky_backoff_until).await;
            }
            Ok(None) => {}
            Err(err) => {
                tracing::error!(error = %err, "failed to claim sync job");
            }
        }

        if last_enrichment_sweep.elapsed() >= PERIODIC_ENRICHMENT_INTERVAL {
            opensky_backoff_until =
                run_periodic_enrichment_sweep(&config, opensky_backoff_until).await;
            last_enrichment_sweep = Instant::now();
        }
    }
}

async fn run_periodic_enrichment_sweep(
    config: &SyncWorkerConfig,
    opensky_backoff_until: Option<Instant>,
) -> Option<Instant> {
    let user_ids = match db::sync_state::GetAllUserIds.execute(&config.pool).await {
        Ok(ids) => ids,
        Err(err) => {
            tracing::error!(error = %err, "failed to fetch user ids for periodic enrichment");
            return opensky_backoff_until;
        }
    };

    if user_ids.is_empty() {
        return opensky_backoff_until;
    }

    tracing::info!(users = user_ids.len(), "starting periodic enrichment sweep");

    let mut backoff = opensky_backoff_until;
    for user_id in &user_ids {
        enrich_flight_statuses(config, *user_id).await;
        if backoff.is_none_or(|until| Instant::now() >= until)
            && verify_flight_routes(config, *user_id).await
        {
            backoff = Some(Instant::now() + RATE_LIMIT_BACKOFF);
        }
        enrich_rail_statuses(config, *user_id).await;
    }

    tracing::info!(users = user_ids.len(), "periodic enrichment sweep complete");
    backoff
}

async fn process_sync_job(
    config: &SyncWorkerConfig,
    job: &db::sync_jobs::Row,
    opensky_backoff_until: Option<Instant>,
) -> Option<Instant> {
    let result = build_client_and_sync(config, job).await;

    let mut backoff = opensky_backoff_until;
    match result {
        Ok(ref sync_result) => {
            tracing::info!(
                job_id = job.id,
                user_id = job.user_id,
                trips = sync_result.trips_fetched,
                hops = sync_result.hops_fetched,
                duration_ms = sync_result.duration_ms,
                "sync job completed",
            );
            enrich_flight_statuses(config, job.user_id).await;
            if backoff.is_none_or(|until| Instant::now() >= until)
                && verify_flight_routes(config, job.user_id).await
            {
                backoff = Some(Instant::now() + RATE_LIMIT_BACKOFF);
            }
            enrich_rail_statuses(config, job.user_id).await;
            if let Some(ref vapid_key) = config.vapid_private_key {
                let duration_secs =
                    std::time::Duration::from_millis(sync_result.duration_ms).as_secs_f64();
                let mut body = format!(
                    "Synced {} trips with {} journeys in {:.1}s",
                    sync_result.trips_fetched, sync_result.hops_fetched, duration_secs,
                );
                if sync_result.trips_failed > 0 {
                    let _ = write!(
                        body,
                        ". {} trips could not be read",
                        sync_result.trips_failed
                    );
                }
                crate::server::push::send_to_user(
                    &config.pool,
                    vapid_key,
                    job.user_id,
                    "Sync Complete",
                    &body,
                    "/dashboard",
                )
                .await;
            }
            if let Err(err) = (db::sync_jobs::Complete { job_id: job.id })
                .execute(&config.pool)
                .await
            {
                tracing::error!(job_id = job.id, error = %err, "failed to mark job completed");
            }
        }
        Err(err) => {
            tracing::error!(job_id = job.id, user_id = job.user_id, error = %err, "sync job failed");
            if let Err(db_err) = (db::sync_jobs::Fail {
                job_id: job.id,
                error_message: &err.to_string(),
            })
            .execute(&config.pool)
            .await
            {
                tracing::error!(job_id = job.id, error = %db_err, "failed to mark job failed");
            }
        }
    }
    backoff
}

#[derive(Debug, thiserror::Error)]
enum WorkerError {
    #[error("no TripIt credentials for user {0}")]
    MissingCredentials(i64),

    #[error("failed to decrypt credentials: {0}")]
    Decrypt(#[from] crate::auth::CryptoError),

    #[error(transparent)]
    Sync(#[from] SyncError),
}

async fn build_client_and_sync(
    config: &SyncWorkerConfig,
    job: &db::sync_jobs::Row,
) -> Result<SyncOutcome, WorkerError> {
    let creds = db::credentials::Get {
        user_id: job.user_id,
    }
    .execute(&config.pool)
    .await
    .map_err(SyncError::Database)?
    .ok_or(WorkerError::MissingCredentials(job.user_id))?;

    let access_token = decrypt_token(
        &creds.access_token_enc,
        &creds.nonce_token,
        &config.encryption_key,
    )?;

    let access_token_secret = decrypt_token(
        &creds.access_token_secret_enc,
        &creds.nonce_secret,
        &config.encryption_key,
    )?;

    let auth = TripItAuth::new(
        config.consumer_key.clone(),
        config.consumer_secret.clone(),
        access_token,
        access_token_secret,
    );
    let client = TripItClient::new(auth);

    let geocoder = Geocoder::new(config.pool.clone());
    Ok(sync_all(&client, &geocoder, &config.pool, job.user_id).await?)
}

/// Enrich air-type hops with flight status data from `AirLabs`.
///
/// Failures are logged and never propagated — enrichment is optional and must
/// not block sync completion.
async fn enrich_flight_statuses(config: &SyncWorkerConfig, user_id: i64) {
    let Some(ref api_key) = config.airlabs_api_key else {
        return;
    };

    let hops = match (db::hops::GetAll {
        user_id,
        travel_type_filter: Some("air"),
    })
    .execute(&config.pool)
    .await
    {
        Ok(hops) => hops,
        Err(err) => {
            tracing::warn!(user_id, error = %err, "failed to fetch air hops for enrichment");
            return;
        }
    };

    if hops.is_empty() {
        return;
    }

    let client = AirLabsClient::new(api_key.clone());
    let mut enriched = 0_u64;

    for hop in &hops {
        match enrich_single_flight_hop(config, &client, user_id, hop).await {
            FlightEnrichResult::Enriched => enriched += 1,
            FlightEnrichResult::RateLimited => {
                tracing::info!(
                    user_id,
                    "airlabs rate limit reached, stopping flight enrichment"
                );
                break;
            }
            FlightEnrichResult::Skipped => {}
        }
    }

    if enriched > 0 {
        tracing::info!(user_id, enriched, "flight status enrichment complete");
    }
}

enum FlightEnrichResult {
    Enriched,
    RateLimited,
    Skipped,
}

/// Store a freshly-fetched flight status and push the user on any meaningful
/// transition versus the previously stored row.
async fn store_flight_status_and_notify(
    config: &SyncWorkerConfig,
    user_id: i64,
    hop: &db::hops::Row,
    flight_number: &str,
    status: &crate::integrations::flight_status::FlightStatus,
) -> FlightEnrichResult {
    let delay = status.dep_delay_minutes.or(status.arr_delay_minutes);

    // Diff against the previously stored row before overwriting it (the upsert
    // keeps only one row per hop/provider, so the prior must be read first).
    let prior = (db::status_enrichments::GetByHopIdAndProvider {
        hop_id: hop.id,
        provider: "airlabs",
    })
    .execute(&config.pool)
    .await
    .ok()
    .flatten();
    let transition = db::status_enrichments::StatusSnapshot {
        status: &status.status,
        delay_minutes: delay,
        dep_gate: &status.dep_gate,
        dep_terminal: &status.dep_terminal,
        arr_gate: &status.arr_gate,
        arr_terminal: &status.arr_terminal,
        dep_platform: "",
        arr_platform: "",
    }
    .describe_transition(prior.as_ref());

    if let Err(err) = (db::status_enrichments::Upsert {
        hop_id: hop.id,
        provider: "airlabs",
        status: &status.status,
        delay_minutes: delay,
        dep_gate: &status.dep_gate,
        dep_terminal: &status.dep_terminal,
        arr_gate: &status.arr_gate,
        arr_terminal: &status.arr_terminal,
        dep_platform: "",
        arr_platform: "",
        aircraft_reg: &status.aircraft_reg,
        raw_json: &status.raw_json,
    })
    .execute(&config.pool)
    .await
    {
        tracing::warn!(
            hop_id = hop.id,
            error = %err,
            "failed to upsert flight status enrichment",
        );
        FlightEnrichResult::Skipped
    } else {
        schedule_check(
            &config.pool,
            hop.id,
            "airlabs",
            departure_aware_ttl(&hop.start_date),
        )
        .await;
        if let Some(body) = transition {
            push_status_transition(config, user_id, hop, flight_number, &body).await;
        }
        FlightEnrichResult::Enriched
    }
}

async fn enrich_single_flight_hop(
    config: &SyncWorkerConfig,
    client: &AirLabsClient,
    user_id: i64,
    hop: &db::hops::Row,
) -> FlightEnrichResult {
    let detail = match (db::hops::GetById {
        id: hop.id,
        user_id,
    })
    .execute(&config.pool)
    .await
    {
        Ok(Some(d)) => d,
        Ok(None) => return FlightEnrichResult::Skipped,
        Err(err) => {
            tracing::warn!(hop_id = hop.id, error = %err, "failed to fetch hop detail for enrichment");
            return FlightEnrichResult::Skipped;
        }
    };

    let flight_iata = flight_iata(&detail);
    if flight_iata.is_empty() || hop.start_date.is_empty() {
        return FlightEnrichResult::Skipped;
    }

    if is_check_pending(&config.pool, hop.id, "airlabs").await {
        tracing::debug!(hop_id = hop.id, "airlabs enrichment still fresh, skipping");
        return FlightEnrichResult::Skipped;
    }

    match client
        .get_flight_status(&flight_iata, &hop.start_date)
        .await
    {
        Ok(Some(status)) => {
            store_flight_status_and_notify(config, user_id, hop, &flight_iata, &status).await
        }
        Ok(None) => {
            tracing::debug!(
                hop_id = hop.id,
                flight_iata,
                "no flight status data returned, checking again later",
            );
            schedule_check(
                &config.pool,
                hop.id,
                "airlabs",
                departure_aware_ttl(&hop.start_date),
            )
            .await;
            FlightEnrichResult::Skipped
        }
        Err(FlightStatusError::RateLimited) => FlightEnrichResult::RateLimited,
        Err(err) => {
            tracing::warn!(
                hop_id = hop.id,
                flight_iata,
                error = %err,
                "flight status API request failed",
            );
            schedule_check(&config.pool, hop.id, "airlabs", FAILED_CHECK_RETRY_SECS).await;
            FlightEnrichResult::Skipped
        }
    }
}

/// The flight number with its airline code, or empty if there is none.
fn flight_iata(detail: &db::hops::DetailRow) -> String {
    match &detail.flight_detail {
        Some(d) if d.flight_number.is_empty() => String::new(),
        Some(d) if d.flight_number.starts_with(char::is_alphabetic) => d.flight_number.clone(),
        Some(d) => format!("{}{}", d.airline, d.flight_number),
        None => String::new(),
    }
}

/// Verify air-hop routes against `OpenSky` ADS-B observations.
///
/// Failures are logged and never propagated — verification is optional and must
/// not block sync completion.
/// Returns `true` if the `OpenSky` API signalled a rate limit.
async fn verify_flight_routes(config: &SyncWorkerConfig, user_id: i64) -> bool {
    let (Some(client_id), Some(client_secret)) =
        (&config.opensky_client_id, &config.opensky_client_secret)
    else {
        return false;
    };

    let Some(hops) = fetch_air_hops_for_route_verification(config, user_id).await else {
        return false;
    };

    if hops.is_empty() {
        return false;
    }

    let client = OpenSkyClient::new(client_id.clone(), client_secret.clone());
    let mut verified = 0_u64;

    for hop in &hops {
        match verify_air_hop_route(config, &client, user_id, hop).await {
            RouteVerificationOutcome::Verified => {
                verified += 1;
            }
            RouteVerificationOutcome::RateLimited => {
                tracing::info!(
                    user_id,
                    requests = client.requests_made(),
                    "opensky rate limit reached, stopping verification",
                );
                return true;
            }
            RouteVerificationOutcome::Noop => {}
        }
    }

    if verified > 0 {
        tracing::info!(user_id, verified, "opensky route verification complete");
    }
    false
}

async fn fetch_air_hops_for_route_verification(
    config: &SyncWorkerConfig,
    user_id: i64,
) -> Option<Vec<db::hops::Row>> {
    match (db::hops::GetAll {
        user_id,
        travel_type_filter: Some("air"),
    })
    .execute(&config.pool)
    .await
    {
        Ok(hops) => Some(hops),
        Err(err) => {
            tracing::warn!(user_id, error = %err, "failed to fetch air hops for route verification");
            None
        }
    }
}

enum RouteVerificationOutcome {
    Verified,
    RateLimited,
    Noop,
}

async fn verify_air_hop_route(
    config: &SyncWorkerConfig,
    client: &OpenSkyClient,
    user_id: i64,
    hop: &db::hops::Row,
) -> RouteVerificationOutcome {
    let detail = match (db::hops::GetById {
        id: hop.id,
        user_id,
    })
    .execute(&config.pool)
    .await
    {
        Ok(Some(d)) => d,
        Ok(None) => return RouteVerificationOutcome::Noop,
        Err(err) => {
            tracing::warn!(hop_id = hop.id, error = %err, "failed to fetch hop detail for route verification");
            return RouteVerificationOutcome::Noop;
        }
    };

    let flight_iata = flight_iata(&detail);
    if flight_iata.is_empty() || hop.start_date.is_empty() {
        return RouteVerificationOutcome::Noop;
    }

    if is_check_pending(&config.pool, hop.id, "opensky").await {
        tracing::debug!(hop_id = hop.id, "opensky enrichment still fresh, skipping");
        return RouteVerificationOutcome::Noop;
    }

    match client
        .verify_route(
            &flight_iata,
            &hop.start_date,
            &hop.origin_name,
            &hop.dest_name,
        )
        .await
    {
        Ok(Some(verification)) => {
            let status = if verification.operated {
                "verified"
            } else {
                "unverified"
            };
            if let Err(err) = (db::status_enrichments::Upsert {
                hop_id: hop.id,
                provider: "opensky",
                status,
                delay_minutes: None,
                dep_gate: "",
                dep_terminal: "",
                arr_gate: "",
                arr_terminal: "",
                dep_platform: "",
                arr_platform: "",
                aircraft_reg: "",
                raw_json: &verification.raw_json,
            })
            .execute(&config.pool)
            .await
            {
                tracing::warn!(hop_id = hop.id, error = %err, "failed to upsert opensky route verification");
                RouteVerificationOutcome::Noop
            } else {
                schedule_check(
                    &config.pool,
                    hop.id,
                    "opensky",
                    departure_aware_ttl(&hop.start_date),
                )
                .await;
                RouteVerificationOutcome::Verified
            }
        }
        Ok(None) => {
            tracing::debug!(
                hop_id = hop.id,
                flight_iata,
                "no opensky route data found, checking again later",
            );
            schedule_check(
                &config.pool,
                hop.id,
                "opensky",
                departure_aware_ttl(&hop.start_date),
            )
            .await;
            RouteVerificationOutcome::Noop
        }
        Err(crate::integrations::opensky::OpenSkyError::RateLimited) => {
            RouteVerificationOutcome::RateLimited
        }
        Err(err) => {
            tracing::warn!(hop_id = hop.id, flight_iata, error = %err, "opensky route verification failed");
            schedule_check(&config.pool, hop.id, "opensky", FAILED_CHECK_RETRY_SECS).await;
            RouteVerificationOutcome::Noop
        }
    }
}

fn select_rail_provider<'a>(
    origin_country: Option<&'a str>,
    dest_country: Option<&'a str>,
) -> &'static str {
    if origin_country != dest_country {
        return "transitland";
    }
    match origin_country {
        Some("gb") => "darwin",
        Some("de") => "db_ris",
        Some("us") => "amtrak",
        _ => "transitland",
    }
}

async fn enrich_rail_statuses(config: &SyncWorkerConfig, user_id: i64) {
    let has_any_provider = config.darwin_api_token.is_some()
        || config.db_ris_api_key.is_some()
        || config.transitland_api_key.is_some();

    if !has_any_provider {
        return;
    }

    let hops = match (db::hops::GetAll {
        user_id,
        travel_type_filter: Some("rail"),
    })
    .execute(&config.pool)
    .await
    {
        Ok(hops) => hops,
        Err(err) => {
            tracing::warn!(user_id, error = %err, "failed to fetch rail hops for enrichment");
            return;
        }
    };

    if hops.is_empty() {
        return;
    }

    let mut enriched = 0_u64;

    for hop in &hops {
        match enrich_single_rail_hop(config, user_id, hop).await {
            Some(RailEnrichResult::Enriched) => enriched += 1,
            Some(RailEnrichResult::RateLimited) => break,
            Some(RailEnrichResult::Skipped) | None => {}
        }
    }

    if enriched > 0 {
        tracing::info!(user_id, enriched, "rail status enrichment complete",);
    }
}

enum RailEnrichResult {
    Enriched,
    RateLimited,
    Skipped,
}

async fn enrich_single_rail_hop(
    config: &SyncWorkerConfig,
    user_id: i64,
    hop: &db::hops::Row,
) -> Option<RailEnrichResult> {
    let detail = match (db::hops::GetById {
        id: hop.id,
        user_id,
    })
    .execute(&config.pool)
    .await
    {
        Ok(Some(d)) => d,
        Ok(None) => return None,
        Err(err) => {
            tracing::warn!(hop_id = hop.id, error = %err, "failed to fetch hop detail for rail enrichment");
            return None;
        }
    };

    let train_number = detail
        .rail_detail
        .as_ref()
        .map_or_default(|d| d.train_number.as_str());
    if train_number.is_empty() || hop.start_date.is_empty() {
        return None;
    }

    let provider = select_rail_provider(hop.origin_country.as_deref(), hop.dest_country.as_deref());

    let provider_configured = match provider {
        "darwin" => config.darwin_api_token.is_some(),
        "db_ris" => config.db_ris_api_key.is_some(),
        "transitland" => config.transitland_api_key.is_some(),
        _ => false,
    };

    if !provider_configured {
        tracing::debug!(
            hop_id = hop.id,
            provider,
            "rail provider not configured, skipping",
        );
        return Some(RailEnrichResult::Skipped);
    }

    if is_check_pending(&config.pool, hop.id, provider).await {
        tracing::debug!(
            hop_id = hop.id,
            provider,
            "rail enrichment still fresh, skipping"
        );
        return Some(RailEnrichResult::Skipped);
    }

    let carrier = detail
        .rail_detail
        .as_ref()
        .map_or_default(|d| d.carrier.as_str());

    let query = crate::integrations::rail_status::RailStatusQuery {
        carrier,
        train_number,
        origin_name: &hop.origin_name,
        dest_name: &hop.dest_name,
        origin_country: hop.origin_country.as_deref(),
        start_date: &hop.start_date,
    };

    dispatch_and_upsert_rail_status(config, user_id, hop, provider, train_number, &query).await
}

/// Store a freshly-fetched rail status and push the user on any meaningful
/// transition (delay, platform change, cancellation) versus the prior row.
async fn store_rail_status_and_notify(
    config: &SyncWorkerConfig,
    user_id: i64,
    hop: &db::hops::Row,
    provider: &str,
    train_number: &str,
    status: &crate::integrations::rail_status::RailStatus,
) -> Option<RailEnrichResult> {
    let delay = status.dep_delay_minutes.or(status.arr_delay_minutes);

    let prior = (db::status_enrichments::GetByHopIdAndProvider {
        hop_id: hop.id,
        provider,
    })
    .execute(&config.pool)
    .await
    .ok()
    .flatten();
    let transition = db::status_enrichments::StatusSnapshot {
        status: &status.status,
        delay_minutes: delay,
        dep_gate: "",
        dep_terminal: "",
        arr_gate: "",
        arr_terminal: "",
        dep_platform: &status.dep_platform,
        arr_platform: &status.arr_platform,
    }
    .describe_transition(prior.as_ref());

    if let Err(err) = (db::status_enrichments::Upsert {
        hop_id: hop.id,
        provider,
        status: &status.status,
        delay_minutes: delay,
        dep_gate: "",
        dep_terminal: "",
        arr_gate: "",
        arr_terminal: "",
        dep_platform: &status.dep_platform,
        arr_platform: &status.arr_platform,
        aircraft_reg: "",
        raw_json: &status.raw_json,
    })
    .execute(&config.pool)
    .await
    {
        tracing::warn!(
            hop_id = hop.id,
            error = %err,
            "failed to upsert rail status enrichment",
        );
        Some(RailEnrichResult::Skipped)
    } else {
        schedule_check(
            &config.pool,
            hop.id,
            provider,
            departure_aware_ttl(&hop.start_date),
        )
        .await;
        if let Some(body) = transition {
            push_status_transition(config, user_id, hop, train_number, &body).await;
        }
        Some(RailEnrichResult::Enriched)
    }
}

async fn dispatch_and_upsert_rail_status(
    config: &SyncWorkerConfig,
    user_id: i64,
    hop: &db::hops::Row,
    provider: &str,
    train_number: &str,
    query: &crate::integrations::rail_status::RailStatusQuery<'_>,
) -> Option<RailEnrichResult> {
    let result = if provider == "db_ris" {
        let (Some(api_key), Some(client_id)) = (&config.db_ris_api_key, &config.db_ris_client_id)
        else {
            return Some(RailEnrichResult::Skipped);
        };
        let client = DbRisClient::new(api_key.clone(), client_id.clone(), config.pool.clone());
        client.get_rail_status(query).await
    } else if provider == "darwin" {
        let Some(api_token) = &config.darwin_api_token else {
            return Some(RailEnrichResult::Skipped);
        };
        let client = DarwinClient::new(api_token.clone());
        client.get_rail_status(query).await
    } else if provider == "transitland" {
        let Some(api_key) = &config.transitland_api_key else {
            return Some(RailEnrichResult::Skipped);
        };
        match TransitlandRailClient::new(api_key.clone(), config.pool.clone()) {
            Ok(client) => client.get_rail_status(query).await,
            Err(err) => {
                tracing::warn!(error = %err, "failed to create transitland client");
                return Some(RailEnrichResult::Skipped);
            }
        }
    } else {
        tracing::debug!(
            hop_id = hop.id,
            provider,
            train_number,
            "rail provider not yet implemented",
        );
        return Some(RailEnrichResult::Skipped);
    };

    match result {
        Ok(Some(status)) => {
            store_rail_status_and_notify(config, user_id, hop, provider, train_number, &status)
                .await
        }
        Ok(None) => {
            tracing::debug!(
                hop_id = hop.id,
                train_number,
                "no rail status data returned, checking again later",
            );
            schedule_check(
                &config.pool,
                hop.id,
                provider,
                departure_aware_ttl(&hop.start_date),
            )
            .await;
            Some(RailEnrichResult::Skipped)
        }
        Err(crate::integrations::rail_status::RailStatusError::RateLimited) => {
            tracing::info!(
                user_id,
                provider,
                "rail provider rate limit reached, stopping enrichment",
            );
            Some(RailEnrichResult::RateLimited)
        }
        Err(err) => {
            tracing::warn!(
                hop_id = hop.id,
                train_number,
                error = %err,
                "rail status API request failed",
            );
            schedule_check(&config.pool, hop.id, provider, FAILED_CHECK_RETRY_SECS).await;
            Some(RailEnrichResult::Skipped)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{departure_aware_ttl, import_tripit_trips, within_notify_window};
    use crate::{
        db::{
            hops::{GetAll, GetTrash, TravelType, sample_hop},
            tests::{test_pool, test_user},
        },
        integrations::tripit::{FetchedTrips, Trip},
    };
    use chrono::{Duration, Utc};
    use sqlx::SqlitePool;

    fn date_offset(days: i64) -> String {
        (Utc::now().date_naive() + Duration::days(days))
            .format("%Y-%m-%d")
            .to_string()
    }

    #[test]
    fn notify_window_includes_travel_day_and_margins() {
        assert!(within_notify_window(&date_offset(0)));
        assert!(within_notify_window(&date_offset(1)));
        assert!(within_notify_window(&date_offset(2)));
        assert!(within_notify_window(&date_offset(-1)));
    }

    #[test]
    fn notify_window_excludes_distant_and_invalid_dates() {
        assert!(!within_notify_window(&date_offset(5)));
        assert!(!within_notify_window(&date_offset(-3)));
        assert!(!within_notify_window("not-a-date"));
        assert!(!within_notify_window(""));
    }

    fn trip(id: &str, origin: &str) -> Trip {
        let hop = sample_hop(TravelType::Air, origin, "JFK", "2024-01-01", "2024-01-01");
        Trip {
            id: id.to_string(),
            display_name: format!("Trip {id}"),
            hops: vec![hop],
        }
    }

    async fn origins(pool: &SqlitePool, user_id: i64) -> Vec<String> {
        let hops = GetAll {
            user_id,
            travel_type_filter: None,
        }
        .execute(pool)
        .await
        .expect("fetch failed");
        hops.into_iter().map(|h| h.origin_name).collect()
    }

    #[tokio::test]
    async fn journeys_are_only_removed_after_a_complete_fetch() {
        let pool = test_pool().await;
        let user_id = test_user(&pool, "alice").await;
        let both = FetchedTrips {
            trips: vec![trip("1", "LHR"), trip("2", "DUB")],
            failed: vec![],
            listed: 2,
        };
        let synced = import_tripit_trips(&pool, user_id, &both).await;
        assert_eq!(synced.expect("sync failed"), (2, 0));

        let second_failed = FetchedTrips {
            trips: vec![trip("1", "LHR")],
            failed: vec!["2".to_string()],
            listed: 2,
        };
        let synced = import_tripit_trips(&pool, user_id, &second_failed).await;
        assert_eq!(synced.expect("sync failed"), (1, 0));
        let nothing_listed = FetchedTrips::default();
        let synced = import_tripit_trips(&pool, user_id, &nothing_listed).await;
        assert_eq!(synced.expect("sync failed"), (0, 0));
        assert_eq!(origins(&pool, user_id).await.len(), 2);

        let second_gone = FetchedTrips {
            trips: vec![trip("1", "LHR")],
            failed: vec![],
            listed: 1,
        };
        let synced = import_tripit_trips(&pool, user_id, &second_gone).await;
        assert_eq!(synced.expect("sync failed"), (1, 1));
        assert_eq!(origins(&pool, user_id).await, vec!["LHR"]);
        let trash = GetTrash { user_id }.execute(&pool).await;
        assert_eq!(trash.expect("trash failed").len(), 1);
    }

    #[test]
    fn a_past_journey_is_not_checked_every_few_hours() {
        assert!(departure_aware_ttl(&date_offset(-10)) > departure_aware_ttl(&date_offset(10)));
        assert!(departure_aware_ttl(&date_offset(0)) < departure_aware_ttl(&date_offset(10)));
    }
}
