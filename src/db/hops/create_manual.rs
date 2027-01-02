use super::{
    ManualDetail,
    matching::{Details, NewHop, OnMatch},
    scoped_trip_id,
};
use crate::geocode::airports;
use sqlx::SqlitePool;
use uuid::Uuid;

/// Add a single manually-entered hop with type-specific details. If the user
/// already has this journey, `on_match` says whose values win.
pub struct CreateManual<'a> {
    pub user_id: i64,
    pub origin: String,
    pub destination: String,
    pub date: String,
    pub detail: ManualDetail,
    pub cost_amount: Option<f64>,
    pub cost_currency: Option<String>,
    pub loyalty_program: Option<&'a str>,
    pub miles_earned: Option<f64>,
    pub on_match: OnMatch,
}

impl CreateManual<'_> {
    /// # Errors
    ///
    /// Returns an error if inserting the hop or its details fails.
    pub async fn execute(&self, pool: &SqlitePool) -> Result<u64, sqlx::Error> {
        let trip_id = scoped_trip_id(self.user_id, &format!("manual:{}", Uuid::new_v4()));
        let (travel_type, details) = match &self.detail {
            ManualDetail::Air(d) => (
                "air",
                Details {
                    flight: Some(d),
                    ..Details::default()
                },
            ),
            ManualDetail::Rail(d) => (
                "rail",
                Details {
                    rail: Some(d),
                    ..Details::default()
                },
            ),
            ManualDetail::Boat(d) => (
                "boat",
                Details {
                    boat: Some(d),
                    ..Details::default()
                },
            ),
            ManualDetail::Transport(d) => (
                "transport",
                Details {
                    transport: Some(d),
                    ..Details::default()
                },
            ),
        };
        let airport = |code: &str| {
            (travel_type == "air")
                .then(|| airports::lookup_enriched(code))
                .flatten()
        };
        let origin = airport(&self.origin);
        let dest = airport(&self.destination);

        let mut tx = pool.begin().await?;
        let hop_id = NewHop {
            user_id: self.user_id,
            trip_id: &trip_id,
            travel_type,
            origin_name: &self.origin,
            origin_lat: origin.as_ref().map_or(0.0, |a| a.latitude),
            origin_lng: origin.as_ref().map_or(0.0, |a| a.longitude),
            origin_country: origin.as_ref().map(|a| a.country_code.as_str()),
            dest_name: &self.destination,
            dest_lat: dest.as_ref().map_or(0.0, |a| a.latitude),
            dest_lng: dest.as_ref().map_or(0.0, |a| a.longitude),
            dest_country: dest.as_ref().map(|a| a.country_code.as_str()),
            start_date: &self.date,
            end_date: &self.date,
            raw_json: None,
        }
        .upsert(&mut tx, details.service_number())
        .await?
        .id;
        details.write(&mut tx, hop_id, self.on_match).await?;

        let overwrite = self.on_match == OnMatch::Overwrite;
        sqlx::query!(
            r"UPDATE hops
              SET cost_amount = CASE WHEN ?1 THEN COALESCE(?2, cost_amount) ELSE COALESCE(cost_amount, ?2) END,
                  cost_currency = CASE WHEN ?1 THEN COALESCE(?3, cost_currency) ELSE COALESCE(cost_currency, ?3) END,
                  loyalty_program = CASE WHEN ?1 THEN COALESCE(?4, loyalty_program) ELSE COALESCE(loyalty_program, ?4) END,
                  miles_earned = CASE WHEN ?1 THEN COALESCE(?5, miles_earned) ELSE COALESCE(miles_earned, ?5) END
              WHERE id = ?6",
            overwrite,
            self.cost_amount,
            self.cost_currency,
            self.loyalty_program,
            self.miles_earned,
            hop_id,
        )
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(1)
    }
}

#[cfg(test)]
mod tests {
    use crate::db::{
        hops::{
            BoatDetail, FlightDetail, GetAll, ManualDetail, RailDetail, TransportDetail, TravelType,
        },
        tests::{test_pool, test_user},
    };

    use super::{CreateManual, OnMatch};

    #[tokio::test]
    async fn create_manual_inserts_hop_and_flight_detail() {
        let pool = test_pool().await;
        let user_id = test_user(&pool, "alice").await;

        CreateManual {
            user_id,
            origin: "DUB".to_string(),
            destination: "LHR".to_string(),
            date: "2024-07-01".to_string(),
            detail: ManualDetail::Air(FlightDetail {
                airline: "EI".to_string(),
                flight_number: "EI154".to_string(),
                aircraft_type: "A320".to_string(),
                cabin_class: "business".to_string(),
                seat: String::new(),
                pnr: String::new(),
            }),
            cost_amount: None,
            cost_currency: None,
            loyalty_program: None,
            miles_earned: None,
            on_match: OnMatch::Overwrite,
        }
        .execute(&pool)
        .await
        .expect("create_manual failed");

        let hops = GetAll {
            user_id,
            travel_type_filter: Some("air"),
        }
        .execute(&pool)
        .await
        .expect("fetch failed");

        assert_eq!(hops.len(), 1);
        assert_eq!(hops[0].travel_type, TravelType::Air);
        assert_eq!(hops[0].origin_name, "DUB");
        assert_eq!(hops[0].dest_name, "LHR");

        let row = sqlx::query!(
            "SELECT airline, flight_number, aircraft_type, cabin_class FROM flight_details WHERE hop_id = ?",
            hops[0].id,
        )
        .fetch_one(&pool)
        .await
        .expect("flight_details query failed");

        assert_eq!(row.airline, "EI");
        assert_eq!(row.flight_number, "EI154");
        assert_eq!(row.aircraft_type, "A320");
        assert_eq!(row.cabin_class, "business");
    }

    #[tokio::test]
    async fn create_manual_inserts_rail_hop() {
        let pool = test_pool().await;
        let user_id = test_user(&pool, "bob").await;

        CreateManual {
            user_id,
            origin: "London Euston".to_string(),
            destination: "Manchester Piccadilly".to_string(),
            date: "2024-08-15".to_string(),
            detail: ManualDetail::Rail(RailDetail {
                carrier: "Avanti".to_string(),
                train_number: "9S42".to_string(),
                service_class: "standard".to_string(),
                coach_number: "B".to_string(),
                seats: "42A".to_string(),
                confirmation_num: "XYZ123".to_string(),
                booking_site: String::new(),
                notes: String::new(),
            }),
            cost_amount: None,
            cost_currency: None,
            loyalty_program: None,
            miles_earned: None,
            on_match: OnMatch::Overwrite,
        }
        .execute(&pool)
        .await
        .expect("create_manual rail failed");

        let hops = GetAll {
            user_id,
            travel_type_filter: Some("rail"),
        }
        .execute(&pool)
        .await
        .expect("fetch failed");

        assert_eq!(hops.len(), 1);
        assert_eq!(hops[0].travel_type, TravelType::Rail);
        assert_eq!(hops[0].origin_name, "London Euston");

        let row = sqlx::query!(
            "SELECT carrier, train_number FROM rail_details WHERE hop_id = ?",
            hops[0].id,
        )
        .fetch_one(&pool)
        .await
        .expect("rail_details query failed");

        assert_eq!(row.carrier, "Avanti");
        assert_eq!(row.train_number, "9S42");
    }

    #[tokio::test]
    async fn create_manual_inserts_boat_hop() {
        let pool = test_pool().await;
        let user_id = test_user(&pool, "carol").await;

        CreateManual {
            user_id,
            origin: "Dover".to_string(),
            destination: "Calais".to_string(),
            date: "2024-09-01".to_string(),
            detail: ManualDetail::Boat(BoatDetail {
                ship_name: "Spirit of Britain".to_string(),
                cabin_type: String::new(),
                cabin_number: String::new(),
                confirmation_num: "PO999".to_string(),
                booking_site: String::new(),
                notes: String::new(),
            }),
            cost_amount: None,
            cost_currency: None,
            loyalty_program: None,
            miles_earned: None,
            on_match: OnMatch::Overwrite,
        }
        .execute(&pool)
        .await
        .expect("create_manual boat failed");

        let hops = GetAll {
            user_id,
            travel_type_filter: Some("boat"),
        }
        .execute(&pool)
        .await
        .expect("fetch failed");

        assert_eq!(hops.len(), 1);
        assert_eq!(hops[0].travel_type, TravelType::Boat);

        let row = sqlx::query!(
            "SELECT ship_name, confirmation_num FROM boat_details WHERE hop_id = ?",
            hops[0].id,
        )
        .fetch_one(&pool)
        .await
        .expect("boat_details query failed");

        assert_eq!(row.ship_name, "Spirit of Britain");
        assert_eq!(row.confirmation_num, "PO999");
    }

    #[tokio::test]
    async fn create_manual_inserts_transport_hop() {
        let pool = test_pool().await;
        let user_id = test_user(&pool, "dave").await;

        CreateManual {
            user_id,
            origin: "Dublin".to_string(),
            destination: "Cork".to_string(),
            date: "2024-10-05".to_string(),
            detail: ManualDetail::Transport(TransportDetail {
                carrier_name: "Bus Eireann".to_string(),
                vehicle_description: "Coach".to_string(),
                confirmation_num: String::new(),
                notes: "Window seat preferred".to_string(),
            }),
            cost_amount: None,
            cost_currency: None,
            loyalty_program: None,
            miles_earned: None,
            on_match: OnMatch::Overwrite,
        }
        .execute(&pool)
        .await
        .expect("create_manual transport failed");

        let hops = GetAll {
            user_id,
            travel_type_filter: Some("transport"),
        }
        .execute(&pool)
        .await
        .expect("fetch failed");

        assert_eq!(hops.len(), 1);
        assert_eq!(hops[0].travel_type, TravelType::Transport);

        let row = sqlx::query!(
            "SELECT carrier_name, vehicle_description, notes FROM transport_details WHERE hop_id = ?",
            hops[0].id,
        )
        .fetch_one(&pool)
        .await
        .expect("transport_details query failed");

        assert_eq!(row.carrier_name, "Bus Eireann");
        assert_eq!(row.vehicle_description, "Coach");
        assert_eq!(row.notes, "Window seat preferred");
    }
}
