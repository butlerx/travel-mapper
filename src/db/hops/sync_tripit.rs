//! Bringing a `TripIt` trip into the user's journeys without undoing their work.

use super::{
    Row, TripItValues,
    matching::{Details, Identity, NewHop, OnMatch},
    scoped_trip_id,
};
use crate::db::trips::refresh_trip_dates;
use serde_json::Value;
use sqlx::{Sqlite, SqlitePool, Transaction};
use std::collections::BTreeSet;

/// Bring one trip, as `TripIt` has it now, up to date.
///
/// Journeys keep their id, and with it their attachments, share links and
/// status. Fields the user edited keep the user's value.
pub struct SyncTripItTrip<'a> {
    pub user_id: i64,
    /// `TripIt`'s id for the trip.
    pub tripit_id: &'a str,
    pub name: &'a str,
    pub hops: &'a [Row],
}

/// A stored journey an incoming segment was matched to.
struct Found {
    hop_id: i64,
    previous: Option<Previous>,
    deleted_by: Option<String>,
}

/// What the last sync recorded for a journey.
struct Previous {
    tripit_trip_id: String,
    values: TripItValues,
}

/// A journey of this trip that carries no segment id to match on.
struct Candidate {
    hop_id: i64,
    previous: Option<Previous>,
    values: TripItValues,
}

impl Candidate {
    fn is_same(&self, incoming: &TripItValues) -> bool {
        self.values.travel_type == incoming.travel_type
            && self.values.origin.name == incoming.origin.name
            && self.values.dest.name == incoming.dest.name
            && self.values.start_date == incoming.start_date
    }

    /// The same journey with its route or its date changed, but not both.
    fn is_similar(&self, incoming: &TripItValues) -> bool {
        let same_origin = self.values.origin.name == incoming.origin.name;
        let same_dest = self.values.dest.name == incoming.dest.name;
        let same_date = self.values.start_date == incoming.start_date;
        self.values.travel_type == incoming.travel_type
            && ((same_origin && same_dest) || (same_date && (same_origin || same_dest)))
    }
}

impl SyncTripItTrip<'_> {
    /// Returns the ids of every journey the trip refers to.
    ///
    /// # Errors
    ///
    /// Returns an error if any query fails. Nothing is changed in that case.
    pub async fn execute(&self, pool: &SqlitePool) -> Result<Vec<i64>, sqlx::Error> {
        let mut tx = pool.begin().await?;
        let incoming: Vec<TripItValues> = self.hops.iter().map(TripItValues::from).collect();
        let found = self.match_stored(&mut tx, &incoming).await?;

        let mut hop_ids = Vec::with_capacity(self.hops.len());
        let mut touched_trips = BTreeSet::new();
        for ((hop, incoming), found) in self.hops.iter().zip(&incoming).zip(found) {
            let hop_id = match &found {
                Some(found) if found.deleted_by.as_deref() == Some("user") => {
                    hop_ids.push(found.hop_id);
                    continue;
                }
                Some(found) => {
                    self.update(&mut tx, found, incoming, hop).await?;
                    found.hop_id
                }
                None => self.insert(&mut tx, hop).await?,
            };
            self.record(&mut tx, hop_id, segment_id(hop).as_deref(), incoming)
                .await?;
            let previous_trip = found
                .as_ref()
                .and_then(|f| f.previous.as_ref())
                .map(|p| p.tripit_trip_id.as_str());
            touched_trips.extend(self.group(&mut tx, hop_id, previous_trip).await?);
            hop_ids.push(hop_id);
        }

        self.rename(&mut tx).await?;
        for trip_id in touched_trips {
            refresh_trip_dates(&mut tx, self.user_id, trip_id).await?;
        }
        tx.commit().await?;
        Ok(hop_ids)
    }

    /// Find the stored journey for each segment: by segment id, then by what
    /// the journey was, then among journeys that came from another source.
    async fn match_stored(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        incoming: &[TripItValues],
    ) -> Result<Vec<Option<Found>>, sqlx::Error> {
        let mut found = Vec::with_capacity(incoming.len());
        for hop in self.hops {
            found.push(match segment_id(hop) {
                Some(segment_id) => self.find_segment(tx, &segment_id).await?,
                None => None,
            });
        }

        let mut candidates = self.candidates(tx).await?;
        let passes: [fn(&Candidate, &TripItValues) -> bool; 2] =
            [Candidate::is_same, Candidate::is_similar];
        for matches in passes {
            for (slot, incoming) in found.iter_mut().zip(incoming) {
                if slot.is_some() {
                    continue;
                }
                if let Some(at) = candidates.iter().position(|c| matches(c, incoming)) {
                    let candidate = candidates.remove(at);
                    *slot = Some(Found {
                        hop_id: candidate.hop_id,
                        previous: candidate.previous,
                        deleted_by: None,
                    });
                }
            }
        }

        let mut claimed = sqlx::query_scalar!(
            "SELECT hop_id FROM tripit_hops WHERE user_id = ?",
            self.user_id,
        )
        .fetch_all(&mut **tx)
        .await?;
        claimed.extend(found.iter().flatten().map(|f| f.hop_id));
        for (slot, hop) in found.iter_mut().zip(self.hops) {
            if slot.is_some() {
                continue;
            }
            let travel_type = hop.travel_type.to_string();
            let details = Details::from(hop);
            let other_source = Identity {
                user_id: self.user_id,
                travel_type: &travel_type,
                origin_name: &hop.origin_name,
                dest_name: &hop.dest_name,
                start_date: &hop.start_date,
                service_number: details.service_number(),
            }
            .find(tx, &claimed)
            .await?;
            if let Some(hop_id) = other_source {
                claimed.push(hop_id);
                *slot = Some(Found {
                    hop_id,
                    previous: None,
                    deleted_by: None,
                });
            }
        }
        Ok(found)
    }

    async fn find_segment(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        segment_id: &str,
    ) -> Result<Option<Found>, sqlx::Error> {
        let Some(row) = sqlx::query!(
            r#"SELECT t.hop_id as "hop_id!: i64", t.tripit_trip_id, t.values_json, h.deleted_by
               FROM tripit_hops t JOIN hops h ON h.id = t.hop_id
               WHERE t.user_id = ? AND t.segment_id = ?"#,
            self.user_id,
            segment_id,
        )
        .fetch_optional(&mut **tx)
        .await?
        else {
            return Ok(None);
        };
        Ok(Some(Found {
            hop_id: row.hop_id,
            previous: Some(Previous {
                tripit_trip_id: row.tripit_trip_id,
                values: TripItValues::from_json(&row.values_json)?,
            }),
            deleted_by: row.deleted_by,
        }))
    }

    async fn candidates(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
    ) -> Result<Vec<Candidate>, sqlx::Error> {
        let source_trip = self.source_trip();
        let rows = sqlx::query!(
            r#"SELECT h.id as "id!: i64",
                      t.tripit_trip_id as "tripit_trip_id?: String",
                      t.values_json as "values_json?: String"
               FROM hops h
               LEFT JOIN tripit_hops t ON t.hop_id = h.id
               WHERE h.user_id = ? AND h.trip_id = ? AND t.segment_id IS NULL
               ORDER BY h.id"#,
            self.user_id,
            source_trip,
        )
        .fetch_all(&mut **tx)
        .await?;

        let mut candidates = Vec::with_capacity(rows.len());
        for row in rows {
            let previous = match (row.tripit_trip_id, row.values_json) {
                (Some(tripit_trip_id), Some(json)) => Some(Previous {
                    tripit_trip_id,
                    values: TripItValues::from_json(&json)?,
                }),
                _ => None,
            };
            let values = match &previous {
                Some(previous) => previous.values.clone(),
                None => TripItValues::load(tx, row.id).await?,
            };
            candidates.push(Candidate {
                hop_id: row.id,
                previous,
                values,
            });
        }
        Ok(candidates)
    }

    async fn update(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        found: &Found,
        incoming: &TripItValues,
        hop: &Row,
    ) -> Result<(), sqlx::Error> {
        let current = TripItValues::load(tx, found.hop_id).await?;
        let previous = found.previous.as_ref().map(|p| &p.values);
        TripItValues::merge(previous, &current, incoming)
            .store(tx, found.hop_id)
            .await?;
        // A journey the last sync removed comes back when TripIt lists it again.
        sqlx::query!(
            r"UPDATE hops
              SET raw_json = ?, user_id = ?,
                  deleted_at = NULL, deleted_by = NULL, deleted_user_id = NULL
              WHERE id = ?",
            hop.raw_json,
            self.user_id,
            found.hop_id,
        )
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    async fn insert(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        hop: &Row,
    ) -> Result<i64, sqlx::Error> {
        let source_trip = self.source_trip();
        let hop_id = NewHop::from_row(
            self.user_id,
            &source_trip,
            &hop.travel_type.to_string(),
            hop,
        )
        .insert(tx)
        .await?;
        Details::from(hop)
            .write(tx, hop_id, OnMatch::KeepExisting)
            .await?;
        Ok(hop_id)
    }

    async fn record(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        hop_id: i64,
        segment_id: Option<&str>,
        incoming: &TripItValues,
    ) -> Result<(), sqlx::Error> {
        let values_json = incoming.to_json()?;
        sqlx::query!(
            r"INSERT INTO tripit_hops (hop_id, user_id, tripit_trip_id, segment_id, values_json)
              VALUES (?, ?, ?, ?, ?)
              ON CONFLICT(hop_id) DO UPDATE SET
                  tripit_trip_id = excluded.tripit_trip_id,
                  segment_id = COALESCE(excluded.segment_id, segment_id),
                  values_json = excluded.values_json,
                  synced_at = datetime('now')",
            hop_id,
            self.user_id,
            self.tripit_id,
            segment_id,
            values_json,
        )
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    /// Put a journey in the trip it came from, unless the user has grouped it
    /// themselves. Returns the trips whose journeys may have changed.
    async fn group(
        &self,
        tx: &mut Transaction<'_, Sqlite>,
        hop_id: i64,
        previous_trip: Option<&str>,
    ) -> Result<Vec<i64>, sqlx::Error> {
        let current = sqlx::query!(
            r#"SELECT h.user_trip_id as "user_trip_id?: i64", t.tripit_id as "tripit_id?: String"
               FROM hops h LEFT JOIN trips t ON t.id = h.user_trip_id
               WHERE h.id = ?"#,
            hop_id,
        )
        .fetch_one(&mut **tx)
        .await?;

        let moved_in_tripit = previous_trip.is_some_and(|previous| {
            previous != self.tripit_id && current.tripit_id.as_deref() == Some(previous)
        });
        // Synced before and in no trip now: the user took it out.
        let ungrouped_by_user = previous_trip.is_some() && current.user_trip_id.is_none();
        if !moved_in_tripit && (current.user_trip_id.is_some() || ungrouped_by_user) {
            return Ok(current.user_trip_id.into_iter().collect());
        }

        let trip_id = self.local_trip(tx).await?;
        sqlx::query!(
            "UPDATE hops SET user_trip_id = ? WHERE id = ?",
            trip_id,
            hop_id,
        )
        .execute(&mut **tx)
        .await?;
        Ok(current.user_trip_id.into_iter().chain([trip_id]).collect())
    }

    async fn local_trip(&self, tx: &mut Transaction<'_, Sqlite>) -> Result<i64, sqlx::Error> {
        let existing = sqlx::query_scalar!(
            r#"SELECT id as "id!: i64" FROM trips WHERE user_id = ? AND tripit_id = ?"#,
            self.user_id,
            self.tripit_id,
        )
        .fetch_optional(&mut **tx)
        .await?;
        if let Some(id) = existing {
            return Ok(id);
        }
        let created = sqlx::query!(
            "INSERT INTO trips (user_id, name, tripit_id, tripit_name) VALUES (?, ?, ?, ?)",
            self.user_id,
            self.name,
            self.tripit_id,
            self.name,
        )
        .execute(&mut **tx)
        .await?;
        Ok(created.last_insert_rowid())
    }

    /// Follow a rename in `TripIt`, unless the user renamed the trip here.
    async fn rename(&self, tx: &mut Transaction<'_, Sqlite>) -> Result<(), sqlx::Error> {
        sqlx::query!(
            r"UPDATE trips
              SET name = CASE WHEN name = tripit_name THEN ? ELSE name END,
                  tripit_name = ?
              WHERE user_id = ? AND tripit_id = ? AND tripit_name IS NOT ?",
            self.name,
            self.name,
            self.user_id,
            self.tripit_id,
            self.name,
        )
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    fn source_trip(&self) -> String {
        scoped_trip_id(self.user_id, &format!("tripit:{}", self.tripit_id))
    }
}

/// `TripIt`'s own id for a segment, from the record it was parsed from.
fn segment_id(hop: &Row) -> Option<String> {
    let raw: Value = serde_json::from_str(hop.raw_json.as_deref()?).ok()?;
    match raw.get("id")? {
        Value::String(id) if !id.is_empty() => Some(id.clone()),
        Value::Number(id) => Some(id.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{
        attachments,
        hops::{
            FlightDetail, GetAll, GetById, TrashMissingTripItHops, TravelType, matching::OnMatch,
            sample_hop,
        },
        journey_share_tokens, status_enrichments,
        tests::{test_pool, test_user},
        trips,
    };
    use serde_json::json;

    fn segment(id: &str, origin: &str, date: &str, seat: &str) -> Row {
        let mut hop = sample_hop(TravelType::Air, origin, "JFK", date, date);
        hop.raw_json = Some(json!({ "id": id }).to_string());
        hop.flight_detail = Some(FlightDetail {
            airline: "BA".to_owned(),
            flight_number: "117".to_owned(),
            seat: seat.to_owned(),
            ..FlightDetail::default()
        });
        hop
    }

    async fn sync(pool: &SqlitePool, user_id: i64, trip: &str, hops: &[Row]) -> Vec<i64> {
        SyncTripItTrip {
            user_id,
            tripit_id: trip,
            name: "Work",
            hops,
        }
        .execute(pool)
        .await
        .expect("sync failed")
    }

    async fn all(pool: &SqlitePool, user_id: i64) -> Vec<Row> {
        GetAll {
            user_id,
            travel_type_filter: None,
        }
        .execute(pool)
        .await
        .expect("fetch failed")
    }

    async fn seat_of(pool: &SqlitePool, user_id: i64, id: i64) -> String {
        GetById { id, user_id }
            .execute(pool)
            .await
            .expect("fetch failed")
            .expect("journey missing")
            .flight_detail
            .expect("no flight detail")
            .seat
    }

    #[tokio::test]
    async fn resync_keeps_everything_the_user_added() {
        let pool = test_pool().await;
        let user_id = test_user(&pool, "alice").await;
        let id = sync(
            &pool,
            user_id,
            "9",
            &[segment("1", "LHR", "2024-01-01", "2A")],
        )
        .await[0];

        attachments::Create {
            hop_id: id,
            user_id,
            filename: "pass.pdf",
            content_type: "application/pdf",
            size_bytes: 3,
            storage_path: "x/pass.pdf",
        }
        .execute(&pool)
        .await
        .expect("attachment failed");
        journey_share_tokens::Create {
            user_id,
            hop_id: id,
            token_hash: "hash",
            expires_at: "2099-01-01",
        }
        .execute(&pool)
        .await
        .expect("share failed");
        sqlx::query!("UPDATE hops SET cost_amount = 99.5, loyalty_program = 'Avios'")
            .execute(&pool)
            .await
            .expect("cost failed");

        let again = sync(
            &pool,
            user_id,
            "9",
            &[segment("1", "LHR", "2024-01-01", "3C")],
        )
        .await;
        assert_eq!(again, vec![id]);

        let hop = GetById { id, user_id }
            .execute(&pool)
            .await
            .expect("fetch failed")
            .expect("journey missing");
        assert_eq!(hop.cost_amount, Some(99.5));
        assert_eq!(hop.loyalty_program.as_deref(), Some("Avios"));
        assert_eq!(hop.flight_detail.expect("no flight detail").seat, "3C");
        assert_eq!(
            attachments::CountByHopId {
                hop_id: id,
                user_id
            }
            .execute(&pool)
            .await
            .expect("count failed"),
            1
        );
        let shares = sqlx::query_scalar!("SELECT COUNT(*) FROM journey_share_tokens")
            .fetch_one(&pool)
            .await
            .expect("count failed");
        assert_eq!(shares, 1);
    }

    #[tokio::test]
    async fn an_edited_route_still_matches_its_segment() {
        let pool = test_pool().await;
        let user_id = test_user(&pool, "alice").await;
        let id = sync(
            &pool,
            user_id,
            "9",
            &[segment("1", "LHR", "2024-01-01", "")],
        )
        .await[0];
        sqlx::query!("UPDATE hops SET origin_name = 'LCY', start_date = '2024-01-02'")
            .execute(&pool)
            .await
            .expect("edit failed");

        sync(
            &pool,
            user_id,
            "9",
            &[segment("1", "LGW", "2024-01-01", "4D")],
        )
        .await;

        let hops = all(&pool, user_id).await;
        assert_eq!(hops.len(), 1);
        assert_eq!(hops[0].id, id);
        assert_eq!(hops[0].origin_name, "LCY");
        assert_eq!(hops[0].start_date, "2024-01-02");
        assert_eq!(seat_of(&pool, user_id, id).await, "4D");
    }

    #[tokio::test]
    async fn two_segments_on_one_route_and_day_stay_apart() {
        let pool = test_pool().await;
        let user_id = test_user(&pool, "alice").await;
        let hops = [
            segment("1", "LHR", "2024-01-01", "2A"),
            segment("2", "LHR", "2024-01-01", "7B"),
        ];
        let first = sync(&pool, user_id, "9", &hops).await;
        assert_eq!(sync(&pool, user_id, "9", &hops).await, first);
        assert_eq!(all(&pool, user_id).await.len(), 2);
    }

    #[tokio::test]
    async fn a_journey_synced_before_segment_ids_is_adopted() {
        let pool = test_pool().await;
        let user_id = test_user(&pool, "alice").await;
        let source = scoped_trip_id(user_id, "tripit:9");
        sqlx::query!(
            "INSERT INTO hops (trip_id, user_id, travel_type, origin_name, dest_name, start_date, end_date)
             VALUES (?, ?, 'air', 'LHR', 'JFK', '2024-01-05', '2024-01-05')",
            source,
            user_id,
        )
        .execute(&pool)
        .await
        .expect("insert failed");

        // TripIt has another date, which might be the user's edit, so it stays.
        sync(
            &pool,
            user_id,
            "9",
            &[segment("1", "LHR", "2024-01-01", "")],
        )
        .await;
        let hops = all(&pool, user_id).await;
        assert_eq!(hops.len(), 1);
        assert_eq!(hops[0].start_date, "2024-01-05");
    }

    #[tokio::test]
    async fn a_removed_segment_goes_to_the_trash_and_can_return() {
        let pool = test_pool().await;
        let user_id = test_user(&pool, "alice").await;
        let hops = [
            segment("1", "LHR", "2024-01-01", ""),
            segment("2", "CDG", "2024-01-03", ""),
        ];
        let ids = sync(&pool, user_id, "9", &hops).await;
        status_enrichments::Upsert {
            hop_id: ids[1],
            provider: "airlabs",
            status: "landed",
            delay_minutes: Some(5),
            dep_gate: "",
            dep_terminal: "",
            arr_gate: "",
            arr_terminal: "",
            dep_platform: "",
            arr_platform: "",
            aircraft_reg: "",
            raw_json: "{}",
        }
        .execute(&pool)
        .await
        .expect("status failed");

        let keep = sync(&pool, user_id, "9", &hops[..1]).await;
        let trashed = TrashMissingTripItHops {
            user_id,
            keep: &keep,
            active_trips: &["9".to_owned()],
        }
        .execute(&pool)
        .await
        .expect("trash failed");
        assert_eq!(trashed, 1);
        assert_eq!(all(&pool, user_id).await.len(), 1);

        assert_eq!(sync(&pool, user_id, "9", &hops).await, ids);
        assert_eq!(all(&pool, user_id).await.len(), 2);
        let status = (status_enrichments::GetByHopId { hop_id: ids[1] })
            .execute(&pool)
            .await
            .expect("status failed");
        assert!(status.is_some());
    }

    #[tokio::test]
    async fn renames_and_regrouping_survive_a_sync() {
        let pool = test_pool().await;
        let user_id = test_user(&pool, "alice").await;
        let hops = [
            segment("1", "LHR", "2024-01-01", ""),
            segment("2", "CDG", "2024-01-03", ""),
        ];
        let ids = sync(&pool, user_id, "9", &hops).await;
        let trip = trips::GetAll { user_id }
            .execute(&pool)
            .await
            .expect("trips failed")
            .remove(0);
        assert_eq!(trip.hop_count, 2);
        trips::Update {
            id: trip.id,
            user_id,
            name: "Honeymoon",
        }
        .execute(&pool)
        .await
        .expect("rename failed");
        let other = trips::Create {
            user_id,
            name: "Other",
        }
        .execute(&pool)
        .await
        .expect("create failed");
        trips::AssignHop {
            hop_id: ids[0],
            trip_id: other,
            user_id,
        }
        .execute(&pool)
        .await
        .expect("assign failed");
        trips::UnassignHop {
            hop_id: ids[1],
            user_id,
        }
        .execute(&pool)
        .await
        .expect("unassign failed");

        sync(&pool, user_id, "9", &hops).await;

        let after = trips::GetAll { user_id }
            .execute(&pool)
            .await
            .expect("trips failed");
        let named = |name: &str| after.iter().find(|t| t.name == name).expect("trip missing");
        assert_eq!(named("Honeymoon").hop_count, 0);
        assert_eq!(named("Other").hop_count, 1);
    }

    #[tokio::test]
    async fn a_journey_from_another_source_is_joined_not_replaced() {
        let pool = test_pool().await;
        let user_id = test_user(&pool, "alice").await;
        let mut tx = pool.begin().await.expect("begin failed");
        let existing = sample_hop(TravelType::Air, "LHR", "JFK", "2024-01-01", "2024-01-01");
        let source = scoped_trip_id(user_id, "manual:1");
        let id = NewHop::from_row(user_id, &source, "air", &existing)
            .insert(&mut tx)
            .await
            .expect("insert failed");
        Details::from(&segment("1", "LHR", "2024-01-01", "1A"))
            .write(&mut tx, id, OnMatch::KeepExisting)
            .await
            .expect("details failed");
        tx.commit().await.expect("commit failed");

        let synced = sync(
            &pool,
            user_id,
            "9",
            &[segment("1", "LHR", "2024-01-01", "3C")],
        )
        .await;
        assert_eq!(synced, vec![id]);
        assert_eq!(seat_of(&pool, user_id, id).await, "1A");

        // TripIt dropping it later must not remove the user's own entry.
        TrashMissingTripItHops {
            user_id,
            keep: &[],
            active_trips: &[],
        }
        .execute(&pool)
        .await
        .expect("trash failed");
        assert_eq!(all(&pool, user_id).await.len(), 1);
    }
}
