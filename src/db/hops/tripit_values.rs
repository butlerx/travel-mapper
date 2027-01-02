//! The values `TripIt` sent for a journey, and the merge that lets a user's
//! edits win over them.

use super::{
    BoatDetail, FlightDetail, RailDetail, Row, TransportDetail, TravelType, insert_boat_detail,
    insert_flight_detail, insert_rail_detail, insert_transport_detail, matching::TextFields,
    parse_travel_type,
};
use serde::{Deserialize, Serialize};
use sqlx::{Sqlite, SqlitePool, Transaction};

/// One end of a journey. Its coordinates always follow its name.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Place {
    pub name: String,
    pub lat: f64,
    pub lng: f64,
    pub country: Option<String>,
}

impl Place {
    fn is_unplaced(&self) -> bool {
        self.lat == 0.0 && self.lng == 0.0
    }
}

/// Every field of a journey that `TripIt` supplies.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TripItValues {
    pub travel_type: TravelType,
    pub origin: Place,
    pub dest: Place,
    pub start_date: String,
    pub end_date: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flight: Option<FlightDetail>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rail: Option<RailDetail>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boat: Option<BoatDetail>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<TransportDetail>,
}

impl From<&Row> for TripItValues {
    fn from(hop: &Row) -> Self {
        Self {
            travel_type: hop.travel_type.clone(),
            origin: Place {
                name: hop.origin_name.clone(),
                lat: hop.origin_lat,
                lng: hop.origin_lng,
                country: hop.origin_country.clone(),
            },
            dest: Place {
                name: hop.dest_name.clone(),
                lat: hop.dest_lat,
                lng: hop.dest_lng,
                country: hop.dest_country.clone(),
            },
            start_date: hop.start_date.clone(),
            end_date: hop.end_date.clone(),
            flight: hop.flight_detail.clone(),
            rail: hop.rail_detail.clone(),
            boat: hop.boat_detail.clone(),
            transport: hop.transport_detail.clone(),
        }
    }
}

/// Whether the user's value stays. With no earlier copy to compare against, any
/// value that is present may be an edit.
fn is_edited(previous: Option<&str>, current: &str) -> bool {
    match previous {
        Some(previous) => previous != current,
        None => !current.is_empty(),
    }
}

fn merge_text(previous: Option<&str>, current: &str, incoming: &str) -> String {
    if is_edited(previous, current) {
        current
    } else {
        incoming
    }
    .to_owned()
}

fn merge_place(previous: Option<&Place>, current: &Place, incoming: &Place) -> Place {
    if current.name != incoming.name && is_edited(previous.map(|p| p.name.as_str()), &current.name)
    {
        return current.clone();
    }
    // A failed lookup must not move a journey that was already placed.
    if incoming.is_unplaced() && !current.is_unplaced() && current.name == incoming.name {
        return current.clone();
    }
    Place {
        country: incoming.country.clone().or_else(|| {
            (current.name == incoming.name)
                .then(|| current.country.clone())
                .flatten()
        }),
        ..incoming.clone()
    }
}

fn merge_detail<T: TextFields>(
    previous: Option<&T>,
    current: Option<&T>,
    incoming: Option<&T>,
) -> Option<T> {
    let (Some(current), Some(incoming)) = (current, incoming) else {
        return incoming.or(current).cloned();
    };
    let previous = previous.map(TextFields::fields);
    let mut merged = current.clone();
    merged
        .fields_mut()
        .into_iter()
        .zip(incoming.fields())
        .enumerate()
        .for_each(|(i, (field, incoming))| {
            *field = merge_text(previous.as_ref().map(|p| p[i]), field, incoming);
        });
    Some(merged)
}

impl TripItValues {
    /// The values a journey should have after a sync: `incoming` for fields the
    /// user has not edited since `previous`, and `current` for the rest.
    #[must_use]
    pub(super) fn merge(previous: Option<&Self>, current: &Self, incoming: &Self) -> Self {
        let retyped = previous.is_some_and(|p| p.travel_type != current.travel_type);
        let source = if retyped { current } else { incoming };
        // Details of another travel type say nothing about the ones being merged.
        let previous_details = previous.filter(|p| p.travel_type == source.travel_type);
        let (flight, rail, boat, transport) = if retyped {
            (
                current.flight.clone(),
                current.rail.clone(),
                current.boat.clone(),
                current.transport.clone(),
            )
        } else {
            (
                merge_detail(
                    previous_details.and_then(|p| p.flight.as_ref()),
                    current.flight.as_ref(),
                    incoming.flight.as_ref(),
                ),
                merge_detail(
                    previous_details.and_then(|p| p.rail.as_ref()),
                    current.rail.as_ref(),
                    incoming.rail.as_ref(),
                ),
                merge_detail(
                    previous_details.and_then(|p| p.boat.as_ref()),
                    current.boat.as_ref(),
                    incoming.boat.as_ref(),
                ),
                merge_detail(
                    previous_details.and_then(|p| p.transport.as_ref()),
                    current.transport.as_ref(),
                    incoming.transport.as_ref(),
                ),
            )
        };
        Self {
            travel_type: source.travel_type.clone(),
            origin: merge_place(
                previous.map(|p| &p.origin),
                &current.origin,
                &incoming.origin,
            ),
            dest: merge_place(previous.map(|p| &p.dest), &current.dest, &incoming.dest),
            start_date: merge_text(
                previous.map(|p| p.start_date.as_str()),
                &current.start_date,
                &incoming.start_date,
            ),
            end_date: merge_text(
                previous.map(|p| p.end_date.as_str()),
                &current.end_date,
                &incoming.end_date,
            ),
            flight,
            rail,
            boat,
            transport,
        }
    }

    /// The edited fields of a journey, as a label and the value `TripIt` has.
    #[must_use]
    pub fn differences(&self, current: &Self) -> Vec<FieldDifference> {
        let mut pairs = vec![
            (
                "Origin",
                self.origin.name.as_str(),
                current.origin.name.as_str(),
            ),
            ("Destination", &self.dest.name, &current.dest.name),
            ("Start date", &self.start_date, &current.start_date),
            ("End date", &self.end_date, &current.end_date),
        ];
        let add = |labels: &[&'static str], theirs: Vec<String>, mine: Vec<String>| {
            labels
                .iter()
                .zip(theirs)
                .zip(mine)
                .filter(|((_, theirs), mine)| theirs != mine)
                .map(|((label, theirs), mine)| FieldDifference {
                    label,
                    tripit: theirs,
                    current: mine,
                })
                .collect::<Vec<_>>()
        };
        let owned = |fields: Vec<&str>| fields.into_iter().map(str::to_owned).collect::<Vec<_>>();
        let details = [
            self.flight.as_ref().map(|theirs| {
                add(
                    &[
                        "Airline",
                        "Flight number",
                        "Aircraft",
                        "Cabin",
                        "Seat",
                        "Booking reference",
                    ],
                    owned(theirs.fields()),
                    owned(current.flight.clone().unwrap_or_default().fields()),
                )
            }),
            self.rail.as_ref().map(|theirs| {
                add(
                    &[
                        "Operator",
                        "Train number",
                        "Class",
                        "Coach",
                        "Seats",
                        "Booking reference",
                        "Booking site",
                        "Notes",
                    ],
                    owned(theirs.fields()),
                    owned(current.rail.clone().unwrap_or_default().fields()),
                )
            }),
            self.boat.as_ref().map(|theirs| {
                add(
                    &[
                        "Ship",
                        "Cabin type",
                        "Cabin number",
                        "Booking reference",
                        "Booking site",
                        "Notes",
                    ],
                    owned(theirs.fields()),
                    owned(current.boat.clone().unwrap_or_default().fields()),
                )
            }),
            self.transport.as_ref().map(|theirs| {
                add(
                    &["Operator", "Vehicle", "Booking reference", "Notes"],
                    owned(theirs.fields()),
                    owned(current.transport.clone().unwrap_or_default().fields()),
                )
            }),
        ];
        pairs.retain(|(_, theirs, mine)| theirs != mine);
        let core = pairs
            .into_iter()
            .map(|(label, theirs, mine)| FieldDifference {
                label,
                tripit: theirs.to_owned(),
                current: mine.to_owned(),
            });
        if self.travel_type == current.travel_type {
            core.chain(details.into_iter().flatten().flatten())
                .collect()
        } else {
            std::iter::once(FieldDifference {
                label: "Travel type",
                tripit: self.travel_type.to_string(),
                current: current.travel_type.to_string(),
            })
            .chain(core)
            .collect()
        }
    }

    /// The values a journey holds now.
    pub(super) async fn load(
        tx: &mut Transaction<'_, Sqlite>,
        hop_id: i64,
    ) -> Result<Self, sqlx::Error> {
        let hop = sqlx::query!(
            r#"SELECT travel_type, origin_name, origin_lat, origin_lng, origin_country,
                      dest_name, dest_lat, dest_lng, dest_country, start_date, end_date
               FROM hops WHERE id = ?"#,
            hop_id,
        )
        .fetch_one(&mut **tx)
        .await?;
        let flight = sqlx::query_as!(
            FlightDetail,
            "SELECT airline, flight_number, aircraft_type, cabin_class, seat, pnr
             FROM flight_details WHERE hop_id = ?",
            hop_id,
        )
        .fetch_optional(&mut **tx)
        .await?;
        let rail = sqlx::query_as!(
            RailDetail,
            "SELECT carrier, train_number, service_class, coach_number, seats,
                    confirmation_num, booking_site, notes
             FROM rail_details WHERE hop_id = ?",
            hop_id,
        )
        .fetch_optional(&mut **tx)
        .await?;
        let boat = sqlx::query_as!(
            BoatDetail,
            "SELECT ship_name, cabin_type, cabin_number, confirmation_num, booking_site, notes
             FROM boat_details WHERE hop_id = ?",
            hop_id,
        )
        .fetch_optional(&mut **tx)
        .await?;
        let transport = sqlx::query_as!(
            TransportDetail,
            "SELECT carrier_name, vehicle_description, confirmation_num, notes
             FROM transport_details WHERE hop_id = ?",
            hop_id,
        )
        .fetch_optional(&mut **tx)
        .await?;

        Ok(Self {
            travel_type: parse_travel_type(&hop.travel_type)?,
            origin: Place {
                name: hop.origin_name,
                lat: hop.origin_lat,
                lng: hop.origin_lng,
                country: hop.origin_country,
            },
            dest: Place {
                name: hop.dest_name,
                lat: hop.dest_lat,
                lng: hop.dest_lng,
                country: hop.dest_country,
            },
            start_date: hop.start_date,
            end_date: hop.end_date,
            flight,
            rail,
            boat,
            transport,
        })
    }

    /// Write these values to a journey, leaving every other column alone.
    pub(super) async fn store(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        hop_id: i64,
    ) -> Result<(), sqlx::Error> {
        let travel_type = self.travel_type.to_string();
        sqlx::query!(
            r"UPDATE hops
              SET travel_type = ?,
                  origin_name = ?, origin_lat = ?, origin_lng = ?, origin_country = ?,
                  dest_name = ?, dest_lat = ?, dest_lng = ?, dest_country = ?,
                  start_date = ?, end_date = ?,
                  updated_at = datetime('now')
              WHERE id = ?",
            travel_type,
            self.origin.name,
            self.origin.lat,
            self.origin.lng,
            self.origin.country,
            self.dest.name,
            self.dest.lat,
            self.dest.lng,
            self.dest.country,
            self.start_date,
            self.end_date,
            hop_id,
        )
        .execute(&mut **tx)
        .await?;
        if let Some(detail) = &self.flight {
            insert_flight_detail(tx, hop_id, detail).await?;
        }
        if let Some(detail) = &self.rail {
            insert_rail_detail(tx, hop_id, detail).await?;
        }
        if let Some(detail) = &self.boat {
            insert_boat_detail(tx, hop_id, detail).await?;
        }
        if let Some(detail) = &self.transport {
            insert_transport_detail(tx, hop_id, detail).await?;
        }
        Ok(())
    }

    pub(super) fn from_json(json: &str) -> Result<Self, sqlx::Error> {
        serde_json::from_str(json).map_err(|e| sqlx::Error::Decode(Box::new(e)))
    }

    pub(super) fn to_json(&self) -> Result<String, sqlx::Error> {
        serde_json::to_string(self).map_err(|e| sqlx::Error::Encode(Box::new(e)))
    }
}

/// A field whose value here is not the one `TripIt` has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldDifference {
    pub label: &'static str,
    pub tripit: String,
    pub current: String,
}

/// Compare a journey with what `TripIt` last sent. `None` if `TripIt` never sent it.
pub struct GetTripItDifferences {
    pub hop_id: i64,
    pub user_id: i64,
}

impl GetTripItDifferences {
    /// # Errors
    ///
    /// Returns an error if a query fails or the stored copy cannot be read.
    pub async fn execute(
        &self,
        pool: &SqlitePool,
    ) -> Result<Option<Vec<FieldDifference>>, sqlx::Error> {
        let mut tx = pool.begin().await?;
        let Some(stored) = stored_values(&mut tx, self.hop_id, self.user_id).await? else {
            return Ok(None);
        };
        let current = TripItValues::load(&mut tx, self.hop_id).await?;
        Ok(Some(stored.differences(&current)))
    }
}

/// Put `TripIt`'s values back on a journey. Returns `false` if there are none.
pub struct RestoreTripItValues {
    pub hop_id: i64,
    pub user_id: i64,
}

impl RestoreTripItValues {
    /// # Errors
    ///
    /// Returns an error if a query fails or the stored copy cannot be read.
    pub async fn execute(&self, pool: &SqlitePool) -> Result<bool, sqlx::Error> {
        let mut tx = pool.begin().await?;
        let Some(stored) = stored_values(&mut tx, self.hop_id, self.user_id).await? else {
            return Ok(false);
        };
        stored.store(&mut tx, self.hop_id).await?;
        tx.commit().await?;
        Ok(true)
    }
}

async fn stored_values(
    tx: &mut Transaction<'_, Sqlite>,
    hop_id: i64,
    user_id: i64,
) -> Result<Option<TripItValues>, sqlx::Error> {
    sqlx::query_scalar!(
        "SELECT t.values_json
         FROM tripit_hops t JOIN hops h ON h.id = t.hop_id
         WHERE t.hop_id = ? AND h.user_id = ?",
        hop_id,
        user_id,
    )
    .fetch_optional(&mut **tx)
    .await?
    .map(|json| TripItValues::from_json(&json))
    .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::hops::sample_hop;

    fn values(origin: &str, seat: &str) -> TripItValues {
        let mut hop = sample_hop(TravelType::Air, origin, "JFK", "2024-01-01", "2024-01-01");
        hop.flight_detail = Some(FlightDetail {
            seat: seat.to_owned(),
            ..FlightDetail::default()
        });
        TripItValues::from(&hop)
    }

    fn seat(values: &TripItValues) -> &str {
        &values.flight.as_ref().expect("no flight detail").seat
    }

    #[test]
    fn unedited_fields_follow_tripit() {
        let previous = values("LHR", "2A");
        let merged = TripItValues::merge(Some(&previous), &previous, &values("LGW", "3C"));
        assert_eq!(merged.origin.name, "LGW");
        assert_eq!(seat(&merged), "3C");
    }

    #[test]
    fn edited_fields_stay_while_others_follow() {
        let previous = values("LHR", "2A");
        let current = values("LHR", "9F");
        let merged = TripItValues::merge(Some(&previous), &current, &values("LGW", "3C"));
        assert_eq!(merged.origin.name, "LGW");
        assert_eq!(seat(&merged), "9F");
    }

    #[test]
    fn a_field_the_user_cleared_stays_clear() {
        let previous = values("LHR", "2A");
        let merged = TripItValues::merge(Some(&previous), &values("LHR", ""), &previous);
        assert_eq!(seat(&merged), "");
    }

    #[test]
    fn without_an_earlier_copy_present_values_stay_and_blanks_fill() {
        let merged = TripItValues::merge(None, &values("LHR", ""), &values("LGW", "3C"));
        assert_eq!(merged.origin.name, "LHR");
        assert_eq!(seat(&merged), "3C");
    }

    #[test]
    fn a_failed_lookup_does_not_unplace_a_journey() {
        let previous = values("LHR", "");
        let mut incoming = previous.clone();
        incoming.origin.lat = 0.0;
        incoming.origin.lng = 0.0;
        let merged = TripItValues::merge(Some(&previous), &previous, &incoming);
        assert_eq!(merged.origin, previous.origin);
    }

    #[test]
    fn a_changed_travel_type_keeps_the_users_details() {
        let previous = values("LHR", "2A");
        let mut current = previous.clone();
        current.travel_type = TravelType::Rail;
        current.rail = Some(RailDetail {
            carrier: "LNER".to_owned(),
            ..RailDetail::default()
        });
        let merged = TripItValues::merge(Some(&previous), &current, &previous);
        assert_eq!(merged.travel_type, TravelType::Rail);
        assert_eq!(merged.rail.expect("no rail detail").carrier, "LNER");
    }

    #[test]
    fn differences_list_only_edited_fields() {
        let differences = values("LHR", "2A").differences(&values("LHR", "9F"));
        assert_eq!(
            differences,
            vec![FieldDifference {
                label: "Seat",
                tripit: "2A".to_owned(),
                current: "9F".to_owned(),
            }]
        );
    }
}
