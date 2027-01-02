//! Trip fetching, pagination, and deduplication logic.

use super::{
    Hop,
    client::{FetchError, TripItApi},
    ensure_list, parsers,
};
use serde_json::Value;

async fn fetch_trip_objects(
    api: &dyn TripItApi,
    geocoder: &crate::geocode::Geocoder,
    trip_id: &str,
) -> Result<Vec<Hop>, FetchError> {
    let data = api.get_trip_objects(trip_id).await?;
    if data.as_object().is_none_or(|o| o.contains_key("Error")) {
        return Err(FetchError::Unexpected("trip details report an error"));
    }

    let mut hops = Vec::new();

    for obj_type in ["AirObject", "RailObject", "CruiseObject", "TransportObject"] {
        for obj in ensure_list(&data[obj_type]) {
            match obj_type {
                "AirObject" => hops.extend(parsers::parse_air(obj)),
                "RailObject" => hops.extend(parsers::parse_rail(obj)),
                "CruiseObject" => hops.extend(parsers::parse_cruise(obj)),
                "TransportObject" => hops.extend(parsers::parse_transport(obj)),
                other => tracing::warn!(object_type = other, trip_id, "unknown object type"),
            }
        }
    }

    Ok(geocoder.resolve_trip_coords(hops).await)
}

const PAGE_SIZE: u64 = 25;
/// Far more pages than any account has; stops a listing that never ends.
const MAX_PAGES: u64 = 1_000;

/// The entries of one listing page. An error reply must not pass for an
/// account with no trips, because missing trips are removed.
fn page_entries(page: &Value) -> Result<Vec<Value>, FetchError> {
    let fields = page
        .as_object()
        .ok_or(FetchError::Unexpected("trip listing is not an object"))?;
    if fields.contains_key("Error") {
        return Err(FetchError::Unexpected("trip listing reports an error"));
    }
    let entries = ensure_list(&page["Trip"]);
    if entries.iter().any(|trip| parse_trip_id(trip).is_none()) {
        return Err(FetchError::Unexpected("a listed trip has no id"));
    }
    Ok(entries.into_iter().cloned().collect())
}

fn max_page(page: &Value) -> Option<u64> {
    match page.get("max_page")? {
        Value::String(s) => s.parse().ok(),
        other => other.as_u64(),
    }
}

async fn fetch_paginated(api: &dyn TripItApi, past: bool) -> Result<Vec<Value>, FetchError> {
    let mut trips = Vec::new();
    for page in 1..=MAX_PAGES {
        let data = api.list_trips(past, page, PAGE_SIZE).await?;
        let batch = page_entries(&data)?;
        let max_page = max_page(&data);
        let page_is_full = u64::try_from(batch.len()).is_ok_and(|len| len >= PAGE_SIZE);
        tracing::info!(page, max_page, batch_len = batch.len(), "fetched trip page");
        trips.extend(batch);

        // Without a page count, a full page means there may be another.
        if !max_page.map_or(page_is_full, |last| page < last) {
            return Ok(trips);
        }
    }
    Err(FetchError::Unexpected("trip listing does not end"))
}

/// A single `TripIt` trip with its resolved hops.
#[derive(Debug, Clone)]
pub struct Trip {
    /// The `TripIt` trip ID (numeric string from the API).
    pub id: String,
    /// Human-readable trip name from `TripIt`.
    pub display_name: String,
    /// Resolved travel hops belonging to this trip.
    pub hops: Vec<Hop>,
}

fn parse_trip_id(trip: &Value) -> Option<String> {
    trip.get("id").and_then(|v| {
        v.as_str()
            .filter(|s| !s.is_empty())
            .map(std::string::ToString::to_string)
            .or_else(|| v.as_u64().map(|n| n.to_string()))
    })
}

/// Everything one pass over the user's `TripIt` account returned.
#[derive(Debug, Default)]
pub struct FetchedTrips {
    /// Trips that were read in full and have at least one journey.
    pub trips: Vec<Trip>,
    /// Ids of trips that are listed but could not be read.
    pub failed: Vec<String>,
    /// How many trips `TripIt` listed, including empty and failed ones.
    pub listed: usize,
}

impl FetchedTrips {
    /// Whether a journey that is absent here is really gone from `TripIt`. A
    /// failed trip, or an account that suddenly lists nothing, proves nothing.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.failed.is_empty() && self.listed > 0
    }
}

/// Fetch all trips from `TripIt`, past and upcoming, with their journeys.
///
/// A trip that cannot be read does not fail the sync; it is reported in
/// [`FetchedTrips::failed`].
///
/// # Errors
///
/// Returns `FetchError` if the trip listing fails or is not a listing.
pub async fn fetch_trips(
    api: &dyn TripItApi,
    geocoder: &crate::geocode::Geocoder,
) -> Result<FetchedTrips, FetchError> {
    let mut all_trips = fetch_paginated(api, true).await?;
    all_trips.extend(fetch_paginated(api, false).await?);

    let mut seen = std::collections::HashSet::new();
    let unique_trips: Vec<(String, &Value)> = all_trips
        .iter()
        .filter_map(|trip| Some((parse_trip_id(trip)?, trip)))
        .filter(|(id, _)| seen.insert(id.clone()))
        .collect();

    let total = unique_trips.len();
    let mut fetched = FetchedTrips {
        listed: total,
        ..FetchedTrips::default()
    };
    for (i, (id, trip)) in unique_trips.into_iter().enumerate() {
        let display_name = trip
            .get("display_name")
            .and_then(Value::as_str)
            .map_or_else(|| format!("Unknown Trip {id}"), |s| s.trim().to_string());
        tracing::info!(progress = i + 1, total, trip_id = id, "processing trip");

        match fetch_trip_objects(api, geocoder, &id).await {
            Ok(hops) if hops.is_empty() => {
                tracing::debug!(trip_id = id, "skipping trip with no journeys");
            }
            Ok(hops) => fetched.trips.push(Trip {
                id,
                display_name,
                hops,
            }),
            Err(err) => {
                tracing::warn!(trip_id = id, error = %err, "trip fetch failed");
                fetched.failed.push(id);
            }
        }
    }
    Ok(fetched)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geocode::Geocoder;
    use serde_json::json;

    struct MockApi;

    #[async_trait::async_trait]
    impl TripItApi for MockApi {
        async fn list_trips(
            &self,
            past: bool,
            _page: u64,
            _page_size: u64,
        ) -> Result<Value, FetchError> {
            if past {
                Ok(json!({
                    "max_page": "1",
                    "Trip": [
                        {"id": "1", "display_name": "Trip With Hops"},
                        {"id": "2", "display_name": "Empty Trip"},
                        {"id": "3", "display_name": "Another Trip With Hops"},
                    ]
                }))
            } else {
                Ok(json!({"max_page": "1"}))
            }
        }

        async fn get_trip_objects(&self, trip_id: &str) -> Result<Value, FetchError> {
            match trip_id {
                "1" => Ok(json!({
                    "AirObject": {
                        "Segment": {
                            "start_airport_code": "DUB",
                            "end_airport_code": "LHR",
                            "StartDateTime": {"date": "2024-06-01"},
                            "EndDateTime": {"date": "2024-06-01"},
                        }
                    }
                })),
                "3" => Ok(json!({
                    "AirObject": {
                        "Segment": {
                            "start_airport_code": "JFK",
                            "end_airport_code": "LAX",
                            "StartDateTime": {"date": "2024-07-01"},
                            "EndDateTime": {"date": "2024-07-01"},
                        }
                    }
                })),
                // Trip "2" and any unknown IDs return no objects
                _ => Ok(json!({})),
            }
        }

        async fn replace_object(
            &self,
            _object_type: &str,
            _object_id: &str,
            _payload: &Value,
        ) -> Result<Value, FetchError> {
            Ok(json!({}))
        }
    }

    #[tokio::test]
    async fn fetch_trips_skips_trips_with_zero_hops() {
        let api = MockApi;
        let geocoder = Geocoder::default();

        let fetched = fetch_trips(&api, &geocoder).await.unwrap();
        assert!(fetched.is_complete());
        let trips = fetched.trips;

        assert_eq!(trips.len(), 2, "should exclude the trip with 0 hops");
        assert_eq!(trips[0].id, "1");
        assert_eq!(trips[0].display_name, "Trip With Hops");
        assert_ne!(trips[0].hops.len(), 0);
        assert_eq!(trips[1].id, "3");
        assert_eq!(trips[1].display_name, "Another Trip With Hops");
        assert_ne!(trips[1].hops.len(), 0);
    }

    /// Serves listing pages in order and fails the trips in `broken`.
    struct PagedApi {
        pages: Vec<Value>,
        broken: Vec<&'static str>,
    }

    #[async_trait::async_trait]
    impl TripItApi for PagedApi {
        async fn list_trips(
            &self,
            past: bool,
            page: u64,
            _page_size: u64,
        ) -> Result<Value, FetchError> {
            let index = usize::try_from(page - 1).unwrap();
            Ok(if past {
                self.pages.get(index).cloned().unwrap_or(json!({}))
            } else {
                json!({})
            })
        }

        async fn get_trip_objects(&self, trip_id: &str) -> Result<Value, FetchError> {
            if self.broken.contains(&trip_id) {
                return Ok(json!({"Error": {"code": "500"}}));
            }
            Ok(json!({"AirObject": {"Segment": {
                "start_airport_code": "DUB",
                "end_airport_code": "LHR",
                "StartDateTime": {"date": "2024-06-01"},
                "EndDateTime": {"date": "2024-06-01"},
            }}}))
        }

        async fn replace_object(
            &self,
            _object_type: &str,
            _object_id: &str,
            _payload: &Value,
        ) -> Result<Value, FetchError> {
            Ok(json!({}))
        }
    }

    fn listing(ids: std::ops::Range<u32>) -> Value {
        json!({"Trip": ids.map(|id| json!({"id": id.to_string()})).collect::<Vec<_>>()})
    }

    async fn fetch(
        pages: Vec<Value>,
        broken: Vec<&'static str>,
    ) -> Result<FetchedTrips, FetchError> {
        fetch_trips(&PagedApi { pages, broken }, &Geocoder::default()).await
    }

    #[tokio::test]
    async fn a_trip_that_fails_is_reported_and_makes_the_fetch_incomplete() {
        let fetched = fetch(vec![listing(1..4)], vec!["2"]).await.unwrap();
        assert_eq!(fetched.trips.len(), 2);
        assert_eq!(fetched.failed, vec!["2"]);
        assert!(!fetched.is_complete());
    }

    #[tokio::test]
    async fn an_empty_account_is_not_a_complete_fetch() {
        assert!(!fetch(vec![], vec![]).await.unwrap().is_complete());
    }

    #[tokio::test]
    async fn paging_continues_when_the_page_count_is_missing() {
        let fetched = fetch(vec![listing(0..25), listing(25..30)], vec![])
            .await
            .unwrap();
        assert_eq!(fetched.trips.len(), 30);
    }

    #[tokio::test]
    async fn an_error_in_place_of_a_listing_fails_the_fetch() {
        for page in [
            json!({"Error": {}}),
            json!([]),
            json!({"Trip": {"name": "x"}}),
        ] {
            assert!(matches!(
                fetch(vec![page], vec![]).await,
                Err(FetchError::Unexpected(_))
            ));
        }
    }
}
