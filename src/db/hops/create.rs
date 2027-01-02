use super::{
    Row,
    matching::{Details, NewHop, OnMatch},
    scoped_trip_id,
};
use sqlx::SqlitePool;

/// Add travel hops for a trip in a single transaction. A hop the user already
/// has is filled in rather than added again.
pub struct Create<'a> {
    pub trip_id: &'a str,
    pub user_id: i64,
    pub hops: &'a [Row],
}

impl Create<'_> {
    /// # Errors
    ///
    /// Returns an error if inserting any hop fails.
    pub async fn execute(&self, pool: &SqlitePool) -> Result<u64, sqlx::Error> {
        let mut tx = pool.begin().await?;
        let mut stored = 0_u64;
        let db_trip_id = scoped_trip_id(self.user_id, self.trip_id);

        for hop in self.hops {
            let travel_type = hop.travel_type.to_string();
            let details = Details::from(hop);
            let hop_id = NewHop::from_row(self.user_id, &db_trip_id, &travel_type, hop)
                .upsert(&mut tx, details.service_number())
                .await?
                .id;
            details
                .write(&mut tx, hop_id, OnMatch::KeepExisting)
                .await?;
            stored += 1;
        }

        tx.commit().await?;
        Ok(stored)
    }
}

#[cfg(test)]
mod tests {
    use crate::db::{
        hops::{GetAll, TravelType, sample_hop},
        tests::{test_pool, test_user},
    };

    use super::Create;

    #[tokio::test]
    async fn insert_and_get_all_hops_roundtrip() {
        let pool = test_pool().await;
        let user_id = test_user(&pool, "alice").await;
        let hops = vec![
            sample_hop(
                TravelType::Rail,
                "Paris",
                "London",
                "2024-01-01",
                "2024-01-01",
            ),
            sample_hop(TravelType::Air, "LHR", "JFK", "2024-02-01", "2024-02-01"),
        ];

        let inserted = Create {
            trip_id: "trip-1",
            user_id,
            hops: &hops,
        }
        .execute(&pool)
        .await
        .expect("insert failed");
        assert_eq!(inserted, 2);

        let fetched = GetAll {
            user_id,
            travel_type_filter: None,
        }
        .execute(&pool)
        .await
        .expect("fetch failed");
        assert_eq!(fetched.len(), 2);
        assert_eq!(fetched[0].start_date, "2024-01-01");
        assert_eq!(fetched[1].start_date, "2024-02-01");
    }

    #[tokio::test]
    async fn adding_a_journey_twice_keeps_one_and_its_values() {
        let pool = test_pool().await;
        let user_id = test_user(&pool, "alice").await;

        let first = sample_hop(TravelType::Air, "LHR", "JFK", "2024-03-01", "2024-03-01");
        let original_lat = first.origin_lat;
        let mut again = first.clone();
        again.origin_lat = 99.9;

        Create {
            trip_id: "trip-1",
            user_id,
            hops: &[first],
        }
        .execute(&pool)
        .await
        .expect("first insert failed");
        Create {
            trip_id: "trip-1",
            user_id,
            hops: &[again],
        }
        .execute(&pool)
        .await
        .expect("second insert failed");

        let fetched = GetAll {
            user_id,
            travel_type_filter: Some("air"),
        }
        .execute(&pool)
        .await
        .expect("fetch failed");
        assert_eq!(fetched.len(), 1);
        assert!((fetched[0].origin_lat - original_lat).abs() < f64::EPSILON);
    }
}
