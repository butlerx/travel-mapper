//! Finding the journey an imported one refers to, and combining the two.

use super::{
    BoatDetail, FlightDetail, RailDetail, Row, TransportDetail, insert_boat_detail,
    insert_flight_detail, insert_rail_detail, insert_transport_detail,
};
use sqlx::{Sqlite, Transaction};

/// Which value wins when an import matches a journey that already has one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnMatch {
    /// Only fill in blanks: for files and feeds, which may be older than the journey.
    KeepExisting,
    /// Take every value that was given: for a form the user just filled in.
    Overwrite,
}

impl OnMatch {
    fn pick(self, existing: &str, incoming: &str) -> String {
        let (first, second) = match self {
            Self::KeepExisting => (existing, incoming),
            Self::Overwrite => (incoming, existing),
        };
        if first.is_empty() { second } else { first }.to_owned()
    }
}

/// A detail record seen as a list of text fields, always in the same order.
pub(super) trait TextFields: Clone + Default {
    fn fields(&self) -> Vec<&str>;
    fn fields_mut(&mut self) -> Vec<&mut String>;
}

macro_rules! text_fields {
    ($type:ty { $($field:ident),+ $(,)? }) => {
        impl TextFields for $type {
            fn fields(&self) -> Vec<&str> {
                vec![$(self.$field.as_str()),+]
            }
            fn fields_mut(&mut self) -> Vec<&mut String> {
                vec![$(&mut self.$field),+]
            }
        }
    };
}

text_fields!(FlightDetail {
    airline,
    flight_number,
    aircraft_type,
    cabin_class,
    seat,
    pnr
});
text_fields!(RailDetail {
    carrier,
    train_number,
    service_class,
    coach_number,
    seats,
    confirmation_num,
    booking_site,
    notes
});
text_fields!(BoatDetail {
    ship_name,
    cabin_type,
    cabin_number,
    confirmation_num,
    booking_site,
    notes
});
text_fields!(TransportDetail {
    carrier_name,
    vehicle_description,
    confirmation_num,
    notes
});

/// Combine two detail records field by field.
pub(super) fn combine<T: TextFields>(on_match: OnMatch, existing: &T, incoming: &T) -> T {
    let mut combined = existing.clone();
    combined
        .fields_mut()
        .into_iter()
        .zip(incoming.fields())
        .for_each(|(field, incoming)| *field = on_match.pick(field, incoming));
    combined
}

/// The facts that identify a journey whichever source it came from.
pub(super) struct Identity<'a> {
    pub user_id: i64,
    pub travel_type: &'a str,
    pub origin_name: &'a str,
    pub dest_name: &'a str,
    pub start_date: &'a str,
    /// Flight or train number, or empty when the source has none.
    pub service_number: &'a str,
}

impl Identity<'_> {
    /// The user's journey with this identity, leaving out those in `claimed`.
    ///
    /// Two journeys on one route and day are only the same when their service
    /// numbers agree or one of them is unknown.
    pub(super) async fn find(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        claimed: &[i64],
    ) -> Result<Option<i64>, sqlx::Error> {
        let candidates = sqlx::query!(
            r#"SELECT h.id as "id!: i64",
                      COALESCE(NULLIF(f.flight_number, ''), r.train_number, '') as "number!: String"
               FROM hops h
               LEFT JOIN flight_details f ON f.hop_id = h.id
               LEFT JOIN rail_details r ON r.hop_id = h.id
               WHERE h.user_id = ? AND h.travel_type = ?
                 AND h.origin_name = ? AND h.dest_name = ? AND h.start_date = ?
               ORDER BY h.id"#,
            self.user_id,
            self.travel_type,
            self.origin_name,
            self.dest_name,
            self.start_date,
        )
        .fetch_all(&mut **tx)
        .await?;

        let wanted = service_digits(self.service_number);
        let mut unknown = None;
        for candidate in candidates {
            if claimed.contains(&candidate.id) {
                continue;
            }
            let digits = service_digits(&candidate.number);
            if digits == wanted {
                return Ok(Some(candidate.id));
            }
            if digits.is_empty() || wanted.is_empty() {
                unknown = unknown.or(Some(candidate.id));
            }
        }
        Ok(unknown)
    }
}

/// The digits that end a service number, without leading zeros, so `EI154`,
/// `EI 0154` and `154` compare equal.
fn service_digits(number: &str) -> &str {
    let number = number.trim_end_matches(|c: char| !c.is_ascii_digit());
    let start = number.rfind(|c: char| !c.is_ascii_digit()).map_or(0, |i| {
        i + number[i..].chars().next().map_or(1, char::len_utf8)
    });
    number[start..].trim_start_matches('0')
}

/// The type-specific record of a journey.
#[derive(Default)]
pub(super) struct Details<'a> {
    pub flight: Option<&'a FlightDetail>,
    pub rail: Option<&'a RailDetail>,
    pub boat: Option<&'a BoatDetail>,
    pub transport: Option<&'a TransportDetail>,
}

impl<'a> From<&'a Row> for Details<'a> {
    fn from(hop: &'a Row) -> Self {
        Self {
            flight: hop.flight_detail.as_ref(),
            rail: hop.rail_detail.as_ref(),
            boat: hop.boat_detail.as_ref(),
            transport: hop.transport_detail.as_ref(),
        }
    }
}

impl Details<'_> {
    pub(super) fn service_number(&self) -> &str {
        self.flight
            .map(|d| d.flight_number.as_str())
            .or_else(|| self.rail.map(|d| d.train_number.as_str()))
            .unwrap_or_default()
    }

    /// Write the details of a journey, combining them with any it already has.
    pub(super) async fn write(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        hop_id: i64,
        on_match: OnMatch,
    ) -> Result<(), sqlx::Error> {
        if let Some(incoming) = self.flight {
            let existing = sqlx::query_as!(
                FlightDetail,
                "SELECT airline, flight_number, aircraft_type, cabin_class, seat, pnr
                 FROM flight_details WHERE hop_id = ?",
                hop_id,
            )
            .fetch_optional(&mut **tx)
            .await?
            .unwrap_or_default();
            insert_flight_detail(tx, hop_id, &combine(on_match, &existing, incoming)).await?;
        }
        if let Some(incoming) = self.rail {
            let existing = sqlx::query_as!(
                RailDetail,
                "SELECT carrier, train_number, service_class, coach_number, seats,
                        confirmation_num, booking_site, notes
                 FROM rail_details WHERE hop_id = ?",
                hop_id,
            )
            .fetch_optional(&mut **tx)
            .await?
            .unwrap_or_default();
            insert_rail_detail(tx, hop_id, &combine(on_match, &existing, incoming)).await?;
        }
        if let Some(incoming) = self.boat {
            let existing = sqlx::query_as!(
                BoatDetail,
                "SELECT ship_name, cabin_type, cabin_number, confirmation_num, booking_site, notes
                 FROM boat_details WHERE hop_id = ?",
                hop_id,
            )
            .fetch_optional(&mut **tx)
            .await?
            .unwrap_or_default();
            insert_boat_detail(tx, hop_id, &combine(on_match, &existing, incoming)).await?;
        }
        if let Some(incoming) = self.transport {
            let existing = sqlx::query_as!(
                TransportDetail,
                "SELECT carrier_name, vehicle_description, confirmation_num, notes
                 FROM transport_details WHERE hop_id = ?",
                hop_id,
            )
            .fetch_optional(&mut **tx)
            .await?
            .unwrap_or_default();
            insert_transport_detail(tx, hop_id, &combine(on_match, &existing, incoming)).await?;
        }
        Ok(())
    }
}

/// A journey from an import, before it has an id.
pub(super) struct NewHop<'a> {
    pub user_id: i64,
    /// Source-scoped id, already prefixed with the user.
    pub trip_id: &'a str,
    pub travel_type: &'a str,
    pub origin_name: &'a str,
    pub origin_lat: f64,
    pub origin_lng: f64,
    pub origin_country: Option<&'a str>,
    pub dest_name: &'a str,
    pub dest_lat: f64,
    pub dest_lng: f64,
    pub dest_country: Option<&'a str>,
    pub start_date: &'a str,
    pub end_date: &'a str,
    pub raw_json: Option<&'a str>,
}

impl<'a> NewHop<'a> {
    pub(super) fn from_row(
        user_id: i64,
        trip_id: &'a str,
        travel_type: &'a str,
        hop: &'a Row,
    ) -> Self {
        Self {
            user_id,
            trip_id,
            travel_type,
            origin_name: &hop.origin_name,
            origin_lat: hop.origin_lat,
            origin_lng: hop.origin_lng,
            origin_country: hop.origin_country.as_deref(),
            dest_name: &hop.dest_name,
            dest_lat: hop.dest_lat,
            dest_lng: hop.dest_lng,
            dest_country: hop.dest_country.as_deref(),
            start_date: &hop.start_date,
            end_date: &hop.end_date,
            raw_json: hop.raw_json.as_deref(),
        }
    }

    pub(super) async fn insert(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
    ) -> Result<i64, sqlx::Error> {
        let result = sqlx::query!(
            r"INSERT INTO hops (
                  trip_id, user_id, travel_type,
                  origin_name, origin_lat, origin_lng, origin_country,
                  dest_name, dest_lat, dest_lng, dest_country,
                  start_date, end_date, raw_json
              ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            self.trip_id,
            self.user_id,
            self.travel_type,
            self.origin_name,
            self.origin_lat,
            self.origin_lng,
            self.origin_country,
            self.dest_name,
            self.dest_lat,
            self.dest_lng,
            self.dest_country,
            self.start_date,
            self.end_date,
            self.raw_json,
        )
        .execute(&mut **tx)
        .await?;
        Ok(result.last_insert_rowid())
    }

    /// Fill in coordinates and countries a matched journey is missing.
    async fn fill_places(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        hop_id: i64,
    ) -> Result<(), sqlx::Error> {
        sqlx::query!(
            r"UPDATE hops
              SET origin_lat = CASE WHEN origin_lat = 0.0 AND origin_lng = 0.0 THEN ? ELSE origin_lat END,
                  origin_lng = CASE WHEN origin_lat = 0.0 AND origin_lng = 0.0 THEN ? ELSE origin_lng END,
                  origin_country = COALESCE(origin_country, ?),
                  dest_lat = CASE WHEN dest_lat = 0.0 AND dest_lng = 0.0 THEN ? ELSE dest_lat END,
                  dest_lng = CASE WHEN dest_lat = 0.0 AND dest_lng = 0.0 THEN ? ELSE dest_lng END,
                  dest_country = COALESCE(dest_country, ?),
                  updated_at = datetime('now')
              WHERE id = ?",
            self.origin_lat,
            self.origin_lng,
            self.origin_country,
            self.dest_lat,
            self.dest_lng,
            self.dest_country,
            hop_id,
        )
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    /// Update the journey this refers to, or add it. Nothing attached to an
    /// existing journey is touched.
    pub(super) async fn upsert(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        service_number: &str,
    ) -> Result<Upserted, sqlx::Error> {
        let found = Identity {
            user_id: self.user_id,
            travel_type: self.travel_type,
            origin_name: self.origin_name,
            dest_name: self.dest_name,
            start_date: self.start_date,
            service_number,
        }
        .find(tx, &[])
        .await?;
        if let Some(id) = found {
            self.fill_places(tx, id).await?;
            Ok(Upserted { id, created: false })
        } else {
            let id = self.insert(tx).await?;
            Ok(Upserted { id, created: true })
        }
    }
}

/// The journey an import landed on.
#[derive(Debug, Clone, Copy)]
pub(super) struct Upserted {
    pub id: i64,
    pub created: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_numbers_compare_by_their_digits() {
        assert_eq!(service_digits("EI154"), "154");
        assert_eq!(service_digits("EI 0154"), "154");
        assert_eq!(service_digits("154"), "154");
        assert_eq!(service_digits("U2 8001A"), "8001");
        assert_eq!(service_digits("ICE"), "");
        assert_eq!(service_digits(""), "");
        assert_eq!(service_digits("№12"), "12");
    }

    #[test]
    fn combine_fills_blanks_or_overwrites() {
        let existing = TransportDetail {
            carrier_name: "Mine".to_owned(),
            ..TransportDetail::default()
        };
        let incoming = TransportDetail {
            carrier_name: "Theirs".to_owned(),
            notes: "gate 4".to_owned(),
            ..TransportDetail::default()
        };

        let kept = combine(OnMatch::KeepExisting, &existing, &incoming);
        assert_eq!(kept.carrier_name, "Mine");
        assert_eq!(kept.notes, "gate 4");

        let replaced = combine(OnMatch::Overwrite, &existing, &incoming);
        assert_eq!(replaced.carrier_name, "Theirs");
    }
}
