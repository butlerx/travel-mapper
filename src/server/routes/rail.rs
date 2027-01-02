use super::output::{BadGateway, Internal, List, NotFound, Unavailable, response_enum};
use super::{MultiFormatResponse, negotiate_format};
use crate::{
    integrations::transitland::{client::TransitlandClient, feed_discovery},
    server::AppState,
};
use axum::{
    extract::{Path, State},
    http::HeaderMap,
};
use schemars::JsonSchema;
use serde::Serialize;
use travel_mapper_macros::api_route;

#[derive(Debug, Clone, Default, Serialize, JsonSchema)]
pub struct OperatorResponse {
    pub onestop_id: String,
    pub display_name: String,
    pub country_code: String,
}

impl MultiFormatResponse for OperatorResponse {
    const HTML_TITLE: &'static str = "Rail Operators";
    const CSV_HEADERS: &'static [&'static str] = &["onestop_id", "display_name", "country_code"];

    fn csv_row(&self) -> Vec<String> {
        vec![
            self.onestop_id.clone(),
            self.display_name.clone(),
            self.country_code.clone(),
        ]
    }
}

#[derive(Debug, Clone, Default, Serialize, JsonSchema)]
pub struct FeedResponse {
    pub id: i64,
    pub onestop_id: String,
    pub name: Option<String>,
    pub spec: String,
    pub static_url: Option<String>,
    pub realtime_trip_updates_url: Option<String>,
    pub realtime_vehicle_positions_url: Option<String>,
    pub realtime_alerts_url: Option<String>,
}

impl MultiFormatResponse for FeedResponse {
    const HTML_TITLE: &'static str = "GTFS-RT Feeds";
    const CSV_HEADERS: &'static [&'static str] = &[
        "id",
        "onestop_id",
        "name",
        "spec",
        "static_url",
        "realtime_trip_updates_url",
        "realtime_vehicle_positions_url",
        "realtime_alerts_url",
    ];

    fn csv_row(&self) -> Vec<String> {
        vec![
            self.id.to_string(),
            self.onestop_id.clone(),
            self.name.clone().unwrap_or_default(),
            self.spec.clone(),
            self.static_url.clone().unwrap_or_default(),
            self.realtime_trip_updates_url.clone().unwrap_or_default(),
            self.realtime_vehicle_positions_url
                .clone()
                .unwrap_or_default(),
            self.realtime_alerts_url.clone().unwrap_or_default(),
        ]
    }
}

response_enum! {
    pub(crate) enum FeedError {
        NotFound(NotFound),
        Unavailable(Unavailable),
        Internal(Internal),
        BadGateway(BadGateway),
    }
}

/// List supported rail operators.
///
/// Returns rail operators with known GTFS-RT feed availability.
#[api_route("/rail/operators", get)]
pub async fn list_operators_handler(headers: HeaderMap) -> List<OperatorResponse> {
    let format = negotiate_format(&headers);
    let operators: Vec<OperatorResponse> = feed_discovery::supported_operators()
        .into_iter()
        .map(|op| OperatorResponse {
            onestop_id: op.onestop_id().to_owned(),
            display_name: op.display_name().to_owned(),
            country_code: op.country_code().to_owned(),
        })
        .collect();
    List(operators, format)
}

/// Discover GTFS-RT feeds for a rail operator.
///
/// The server queries Transitland for feeds matching the operator's `onestop_id`.
#[api_route("/rail/operators/{onestop_id}/feeds", get)]
pub async fn operator_feeds_handler(
    State(state): State<AppState>,
    Path(onestop_id): Path<String>,
    headers: HeaderMap,
) -> Result<List<FeedResponse>, FeedError> {
    let format = negotiate_format(&headers);

    let Some(operator) = feed_discovery::supported_operators()
        .into_iter()
        .find(|op| op.onestop_id() == onestop_id)
    else {
        return Err(NotFound::new(format!("unknown operator: {onestop_id}"), format).into());
    };

    let Some(ref api_key) = state.transitland_api_key else {
        return Err(Unavailable::new("Transitland API key not configured", format).into());
    };

    let client = match TransitlandClient::new(api_key.clone()) {
        Ok(c) => c,
        Err(e) => {
            return Err(
                Internal::new(format!("failed to create Transitland client: {e}"), format).into(),
            );
        }
    };

    match feed_discovery::discover_feeds_for_operator(&client, operator).await {
        Ok(result) => {
            let feeds: Vec<FeedResponse> = result
                .feeds
                .into_iter()
                .map(|f| FeedResponse {
                    id: f.id,
                    onestop_id: f.onestop_id,
                    name: f.name,
                    spec: f.spec,
                    static_url: f.urls.static_current,
                    realtime_trip_updates_url: f.urls.realtime_trip_updates,
                    realtime_vehicle_positions_url: f.urls.realtime_vehicle_positions,
                    realtime_alerts_url: f.urls.realtime_alerts,
                })
                .collect();
            Ok(List(feeds, format))
        }
        Err(e) => Err(BadGateway::new(format!("Transitland API error: {e}"), format).into()),
    }
}
