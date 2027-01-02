use super::{
    FlightDetail,
    matching::{Details, NewHop, OnMatch},
    scoped_trip_id,
};
use crate::{
    geocode::airports,
    integrations::generic_csv::{GenericRow, ImportFormat},
};
use chrono::NaiveDate;
use sqlx::SqlitePool;

/// Import hops from a generic CSV export (Flighty, myFlightradar24, `OpenFlights`, App in the Air).
///
/// A flight the user already has is filled in where it is blank; nothing they
/// entered is replaced.
pub struct CreateFromCsv<'a> {
    pub user_id: i64,
    pub rows: &'a [GenericRow],
    /// Work out the result without saving anything.
    pub dry_run: bool,
}

/// What an import did, or would do.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CsvImport {
    /// Flights that were new.
    pub created: u64,
    /// Flights the user already had.
    pub matched: u64,
    /// Rows left out, each with the reason.
    pub skipped: Vec<SkippedRow>,
}

/// A row that could not be imported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedRow {
    /// Position among the file's flights, from 1.
    pub row: usize,
    pub reason: String,
}

impl CreateFromCsv<'_> {
    /// # Errors
    ///
    /// Returns an error if inserting any hop fails.
    pub async fn execute(&self, pool: &SqlitePool) -> Result<CsvImport, sqlx::Error> {
        let mut tx = pool.begin().await?;
        let mut import = CsvImport::default();

        for (i, row) in self.rows.iter().enumerate() {
            let flight = match Flight::from_row(row) {
                Ok(flight) => flight,
                Err(reason) => {
                    import.skipped.push(SkippedRow { row: i + 1, reason });
                    continue;
                }
            };
            let trip_id = build_trip_id(self.user_id, row);
            let stored = flight
                .hop(self.user_id, &trip_id, row)
                .upsert(&mut tx, &row.flight_number)
                .await?;

            if row.source_format == ImportFormat::Flighty {
                fill_flighty_flight_detail(&mut tx, stored.id, row).await?;
            } else {
                Details {
                    flight: Some(&flight_detail_from_row(row)),
                    ..Details::default()
                }
                .write(&mut tx, stored.id, OnMatch::KeepExisting)
                .await?;
            }
            if stored.created {
                import.created += 1;
            } else {
                import.matched += 1;
            }
        }

        if !self.dry_run {
            tx.commit().await?;
        }
        Ok(import)
    }
}

/// The checked parts of a CSV row.
struct Flight {
    start_date: String,
    end_date: String,
    origin: airports::Airport,
    dest: airports::Airport,
}

impl Flight {
    fn from_row(row: &GenericRow) -> Result<Self, String> {
        let airport = |code: &str| {
            airports::lookup_enriched(code).ok_or_else(|| format!("unknown airport '{code}'"))
        };
        let start =
            calendar_date(&row.date).ok_or_else(|| format!("'{}' is not a date", row.date))?;
        let end = calendar_date(&row.arr_time).unwrap_or(start);
        Ok(Self {
            start_date: start.to_string(),
            end_date: end.to_string(),
            origin: airport(&row.from_iata)?,
            dest: airport(&row.to_iata)?,
        })
    }

    fn hop<'a>(&'a self, user_id: i64, trip_id: &'a str, row: &'a GenericRow) -> NewHop<'a> {
        NewHop {
            user_id,
            trip_id,
            travel_type: "air",
            origin_name: &row.from_iata,
            origin_lat: self.origin.latitude,
            origin_lng: self.origin.longitude,
            origin_country: Some(&self.origin.country_code),
            dest_name: &row.to_iata,
            dest_lat: self.dest.latitude,
            dest_lng: self.dest.longitude,
            dest_country: Some(&self.dest.country_code),
            start_date: &self.start_date,
            end_date: &self.end_date,
            raw_json: None,
        }
    }
}

/// The date at the start of a date or timestamp.
fn calendar_date(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text.trim().get(..10)?, "%Y-%m-%d").ok()
}

fn flight_detail_from_row(row: &GenericRow) -> FlightDetail {
    let flight_number =
        if row.flight_number.is_empty() && row.source_format == ImportFormat::AppInTheAir {
            String::new()
        } else {
            row.flight_number.clone()
        };

    FlightDetail {
        airline: row.airline.clone(),
        flight_number,
        aircraft_type: row.aircraft_type.clone(),
        cabin_class: row.cabin_class.clone(),
        seat: row.seat.clone(),
        pnr: row.pnr.clone(),
    }
}

fn build_trip_id(user_id: i64, row: &GenericRow) -> String {
    if row.source_format == ImportFormat::Flighty {
        let suffix = row
            .flighty_flight_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .map_or_else(
                || format!("flighty:{}-{}-{}", row.from_iata, row.to_iata, row.date),
                |id| format!("flighty:{id}"),
            );
        scoped_trip_id(user_id, &suffix)
    } else {
        let suffix = format!(
            "{}:{}-{}-{}",
            row.source_format, row.from_iata, row.to_iata, row.date
        );
        scoped_trip_id(user_id, &suffix)
    }
}

/// Flighty's export has every flight column; fill in the ones still blank.
async fn fill_flighty_flight_detail(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    hop_id: i64,
    row: &GenericRow,
) -> Result<(), sqlx::Error> {
    let canceled = row.canceled.map_or(0, i32::from);
    sqlx::query!(
        r"INSERT INTO flight_details (
           hop_id, airline, flight_number, dep_terminal, dep_gate,
           arr_terminal, arr_gate, canceled, diverted_to,
           gate_dep_scheduled, gate_dep_actual,
           takeoff_scheduled, takeoff_actual,
           landing_scheduled, landing_actual,
           gate_arr_scheduled, gate_arr_actual,
           aircraft_type, tail_number, pnr, seat,
           seat_type, cabin_class, flight_reason, notes,
           airline_id, dep_airport_id, arr_airport_id,
           diverted_airport_id, aircraft_type_id
       ) VALUES (
           ?, ?, ?, COALESCE(?, ''), COALESCE(?, ''), COALESCE(?, ''), COALESCE(?, ''), ?,
           COALESCE(?, ''), COALESCE(?, ''), COALESCE(?, ''), COALESCE(?, ''), COALESCE(?, ''),
           COALESCE(?, ''), COALESCE(?, ''), COALESCE(?, ''), COALESCE(?, ''), ?, COALESCE(?, ''), ?,
           ?, ?, ?, ?, ?, COALESCE(?, ''), COALESCE(?, ''), COALESCE(?, ''), COALESCE(?, ''),
           COALESCE(?, '')
       )
       ON CONFLICT(hop_id) DO UPDATE SET
           airline = COALESCE(NULLIF(airline, ''), excluded.airline),
           flight_number = COALESCE(NULLIF(flight_number, ''), excluded.flight_number),
           dep_terminal = COALESCE(NULLIF(dep_terminal, ''), excluded.dep_terminal),
           dep_gate = COALESCE(NULLIF(dep_gate, ''), excluded.dep_gate),
           arr_terminal = COALESCE(NULLIF(arr_terminal, ''), excluded.arr_terminal),
           arr_gate = COALESCE(NULLIF(arr_gate, ''), excluded.arr_gate),
           canceled = MAX(canceled, excluded.canceled),
           diverted_to = COALESCE(NULLIF(diverted_to, ''), excluded.diverted_to),
           gate_dep_scheduled = COALESCE(NULLIF(gate_dep_scheduled, ''), excluded.gate_dep_scheduled),
           gate_dep_actual = COALESCE(NULLIF(gate_dep_actual, ''), excluded.gate_dep_actual),
           takeoff_scheduled = COALESCE(NULLIF(takeoff_scheduled, ''), excluded.takeoff_scheduled),
           takeoff_actual = COALESCE(NULLIF(takeoff_actual, ''), excluded.takeoff_actual),
           landing_scheduled = COALESCE(NULLIF(landing_scheduled, ''), excluded.landing_scheduled),
           landing_actual = COALESCE(NULLIF(landing_actual, ''), excluded.landing_actual),
           gate_arr_scheduled = COALESCE(NULLIF(gate_arr_scheduled, ''), excluded.gate_arr_scheduled),
           gate_arr_actual = COALESCE(NULLIF(gate_arr_actual, ''), excluded.gate_arr_actual),
           aircraft_type = COALESCE(NULLIF(aircraft_type, ''), excluded.aircraft_type),
           tail_number = COALESCE(NULLIF(tail_number, ''), excluded.tail_number),
           pnr = COALESCE(NULLIF(pnr, ''), excluded.pnr),
           seat = COALESCE(NULLIF(seat, ''), excluded.seat),
           seat_type = COALESCE(NULLIF(seat_type, ''), excluded.seat_type),
           cabin_class = COALESCE(NULLIF(cabin_class, ''), excluded.cabin_class),
           flight_reason = COALESCE(NULLIF(flight_reason, ''), excluded.flight_reason),
           notes = COALESCE(NULLIF(notes, ''), excluded.notes),
           airline_id = COALESCE(NULLIF(airline_id, ''), excluded.airline_id),
           dep_airport_id = COALESCE(NULLIF(dep_airport_id, ''), excluded.dep_airport_id),
           arr_airport_id = COALESCE(NULLIF(arr_airport_id, ''), excluded.arr_airport_id),
           diverted_airport_id = COALESCE(NULLIF(diverted_airport_id, ''), excluded.diverted_airport_id),
           aircraft_type_id = COALESCE(NULLIF(aircraft_type_id, ''), excluded.aircraft_type_id)",
        hop_id,
        row.airline,
        row.flight_number,
        row.dep_terminal,
        row.dep_gate,
        row.arr_terminal,
        row.arr_gate,
        canceled,
        row.diverted_to,
        row.gate_dep_scheduled,
        row.gate_dep_actual,
        row.takeoff_scheduled,
        row.takeoff_actual,
        row.landing_scheduled,
        row.landing_actual,
        row.gate_arr_scheduled,
        row.gate_arr_actual,
        row.aircraft_type,
        row.tail_number,
        row.pnr,
        row.seat,
        row.seat_type,
        row.cabin_class,
        row.flight_reason,
        row.note,
        row.airline_id,
        row.dep_airport_id,
        row.arr_airport_id,
        row.diverted_airport_id,
        row.aircraft_type_id,
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}
