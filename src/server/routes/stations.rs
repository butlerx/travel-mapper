use super::output::{Formatted, NotFound};
use super::{MultiFormatResponse, negotiate_format};
use axum::{
    extract::{Path, Query},
    http::HeaderMap,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use travel_mapper_macros::api_route;

/// Station lookup response from the embedded UK CRS database.
#[derive(Debug, Clone, Default, Serialize, JsonSchema)]
pub struct StationResponse {
    pub code: String,
    pub name: String,
}

impl MultiFormatResponse for StationResponse {
    const HTML_TITLE: &'static str = "Station";
    const CSV_HEADERS: &'static [&'static str] = &["code", "name"];

    fn csv_row(&self) -> Vec<String> {
        vec![self.code.clone(), self.name.clone()]
    }
}

/// Query parameters for station name lookup.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct StationLookupQuery {
    /// Station name to search for (exact match then fuzzy).
    pub name: String,
}

/// Look up a station by CRS code.
///
/// Supply a three-letter UK CRS code to get the station name. Unknown codes return
/// `404`.
#[api_route("/stations/{crs}", get)]
pub async fn get_by_code_handler(
    Path(crs): Path<String>,
    headers: HeaderMap,
) -> Result<Formatted<StationResponse>, NotFound> {
    let format = negotiate_format(&headers);

    let Some(name) = crate::geocode::stations::lookup_crs(&crs) else {
        return Err(NotFound::new(format!("unknown CRS code: {crs}"), format));
    };

    let resp = StationResponse {
        code: crs.to_ascii_uppercase(),
        name: name.to_owned(),
    };

    Ok(Formatted(resp, format))
}

/// Look up a station CRS code by name.
///
/// The lookup tries a case-insensitive exact match first, then Jaro-Winkler fuzzy
/// matching with a threshold of 0.85. It returns the station code and name, or `404`
/// if no station matches.
#[api_route("/stations/lookup", get)]
pub async fn lookup_handler(
    Query(params): Query<StationLookupQuery>,
    headers: HeaderMap,
) -> Result<Formatted<StationResponse>, NotFound> {
    let format = negotiate_format(&headers);

    let Some(code) = crate::geocode::stations::crs_from_name(&params.name) else {
        return Err(NotFound::new(
            format!("no station found matching: {}", params.name),
            format,
        ));
    };

    let name = crate::geocode::stations::lookup_crs(code).unwrap_or_default();

    let resp = StationResponse {
        code: code.to_owned(),
        name: name.to_owned(),
    };

    Ok(Formatted(resp, format))
}
