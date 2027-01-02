use super::output::{Internal, List, LookupError, NotFound};
use super::{MultiFormatResponse, negotiate_format};
use crate::{
    db,
    server::{AppState, extractors::AuthUser},
};
use axum::{
    extract::{Path, Query, State},
    http::HeaderMap,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use travel_mapper_macros::api_route;

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct EnrichmentResponse {
    pub id: i64,
    pub hop_id: i64,
    pub provider: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delay_minutes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dep_gate: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dep_terminal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arr_gate: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arr_terminal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dep_platform: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arr_platform: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aircraft_reg: Option<String>,
    pub fetched_at: String,
    pub is_fresh: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_json: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct EnrichmentQuery {
    #[serde(default)]
    pub include_raw: bool,
}

fn non_empty(s: &str) -> Option<String> {
    if s.is_empty() {
        None
    } else {
        Some(s.to_owned())
    }
}

fn compute_freshness(fetched_at: &str, start_date: &str) -> bool {
    let Ok(fetched) = chrono::NaiveDateTime::parse_from_str(fetched_at, "%Y-%m-%d %H:%M:%S") else {
        return false;
    };
    let ttl = crate::worker::departure_aware_ttl(start_date);
    let age = chrono::Utc::now().naive_utc() - fetched;
    age.num_seconds() < ttl
}

impl EnrichmentResponse {
    fn from_row(row: db::status_enrichments::Row, start_date: &str, include_raw: bool) -> Self {
        Self {
            id: row.id,
            hop_id: row.hop_id,
            provider: row.provider,
            status: row.status.clone(),
            delay_minutes: row.delay_minutes,
            dep_gate: non_empty(&row.dep_gate),
            dep_terminal: non_empty(&row.dep_terminal),
            arr_gate: non_empty(&row.arr_gate),
            arr_terminal: non_empty(&row.arr_terminal),
            dep_platform: non_empty(&row.dep_platform),
            arr_platform: non_empty(&row.arr_platform),
            aircraft_reg: non_empty(&row.aircraft_reg),
            fetched_at: row.fetched_at.clone(),
            is_fresh: compute_freshness(&row.fetched_at, start_date),
            raw_json: if include_raw {
                Some(row.raw_json)
            } else {
                None
            },
        }
    }
}

impl MultiFormatResponse for EnrichmentResponse {
    const HTML_TITLE: &'static str = "Enrichments";
    const CSV_HEADERS: &'static [&'static str] = &[
        "id",
        "hop_id",
        "provider",
        "status",
        "delay_minutes",
        "dep_gate",
        "dep_terminal",
        "arr_gate",
        "arr_terminal",
        "dep_platform",
        "arr_platform",
        "aircraft_reg",
        "fetched_at",
        "is_fresh",
    ];

    fn csv_row(&self) -> Vec<String> {
        vec![
            self.id.to_string(),
            self.hop_id.to_string(),
            self.provider.clone(),
            self.status.clone(),
            self.delay_minutes
                .map_or_else(String::new, |d| d.to_string()),
            self.dep_gate.clone().unwrap_or_default(),
            self.dep_terminal.clone().unwrap_or_default(),
            self.arr_gate.clone().unwrap_or_default(),
            self.arr_terminal.clone().unwrap_or_default(),
            self.dep_platform.clone().unwrap_or_default(),
            self.arr_platform.clone().unwrap_or_default(),
            self.aircraft_reg.clone().unwrap_or_default(),
            self.fetched_at.clone(),
            self.is_fresh.to_string(),
        ]
    }
}

/// List enrichments for a journey.
///
/// Returns status records from each provider.
///
/// Pass `?include_raw=true` to include the original provider JSON.
#[api_route("/journeys/{id}/enrichments", get, tag = "enrichments")]
pub async fn handler(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(journey_id): Path<i64>,
    Query(params): Query<EnrichmentQuery>,
    headers: HeaderMap,
) -> Result<List<EnrichmentResponse>, LookupError> {
    let format = negotiate_format(&headers);

    let hop = match (db::hops::GetById {
        id: journey_id,
        user_id: auth.user_id,
    })
    .execute(&state.db)
    .await
    {
        Ok(Some(h)) => h,
        Ok(None) => {
            return Err(NotFound::new("journey not found", format).into());
        }
        Err(e) => {
            return Err(Internal::new(format!("database error: {e}"), format).into());
        }
    };

    let rows = match (db::status_enrichments::GetAllByHopId { hop_id: journey_id })
        .execute(&state.db)
        .await
    {
        Ok(rows) => rows,
        Err(e) => {
            return Err(Internal::new(format!("database error: {e}"), format).into());
        }
    };

    let items: Vec<EnrichmentResponse> = rows
        .into_iter()
        .map(|r| EnrichmentResponse::from_row(r, &hop.start_date, params.include_raw))
        .collect();

    Ok(List(items, format))
}
