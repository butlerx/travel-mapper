use super::output::{Formatted, NotFound};
use super::{MultiFormatResponse, negotiate_format};
use axum::{extract::Path, http::HeaderMap};
use schemars::JsonSchema;
use serde::Serialize;
use travel_mapper_macros::api_route;

/// Airport lookup response from the embedded IATA database.
#[derive(Debug, Clone, Default, Serialize, JsonSchema)]
pub struct AirportResponse {
    pub iata: String,
    pub name: String,
    pub latitude: f64,
    pub longitude: f64,
    pub country_code: String,
    pub timezone: String,
}

impl MultiFormatResponse for AirportResponse {
    const HTML_TITLE: &'static str = "Airport";
    const CSV_HEADERS: &'static [&'static str] = &[
        "iata",
        "name",
        "latitude",
        "longitude",
        "country_code",
        "timezone",
    ];

    fn csv_row(&self) -> Vec<String> {
        vec![
            self.iata.clone(),
            self.name.clone(),
            self.latitude.to_string(),
            self.longitude.to_string(),
            self.country_code.clone(),
            self.timezone.clone(),
        ]
    }
}

/// Look up an airport by IATA code.
///
/// Supply a three-letter IATA code to get the airport name, coordinates, country code
/// and time zone.
#[api_route("/airports/{iata}", get)]
pub async fn handler(
    Path(iata): Path<String>,
    headers: HeaderMap,
) -> Result<Formatted<AirportResponse>, NotFound> {
    let format = negotiate_format(&headers);

    let Some(airport) = crate::geocode::airports::lookup_enriched(&iata) else {
        return Err(NotFound::new(format!("unknown IATA code: {iata}"), format));
    };

    let resp = AirportResponse {
        iata: airport.iata,
        name: airport.name,
        latitude: airport.latitude,
        longitude: airport.longitude,
        country_code: airport.country_code,
        timezone: airport.timezone,
    };

    Ok(Formatted(resp, format))
}
