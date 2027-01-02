//! Journeys that were removed but can still be brought back.
//!
//! A journey in the trash has no `user_id`, so every query scoped to an owner
//! leaves it out, while its attachments, share links and status stay in place.

use super::scoped_trip_id;
use crate::db::trips::refresh_trip_dates;
use sqlx::SqlitePool;

/// How long a removed journey can be restored.
pub const TRASH_DAYS: i64 = 30;

/// Move journeys `TripIt` no longer lists to the trash, and remove the trips
/// this leaves empty. Returns how many journeys were moved.
///
/// Only call this after every trip was fetched: a trip that failed to load
/// looks the same as one that was deleted.
pub struct TrashMissingTripItHops<'a> {
    pub user_id: i64,
    /// Ids of every journey the sync saw.
    pub keep: &'a [i64],
    /// `TripIt` ids of every trip the sync saw.
    pub active_trips: &'a [String],
}

impl TrashMissingTripItHops<'_> {
    /// # Errors
    ///
    /// Returns an error if a query fails. Nothing is changed in that case.
    pub async fn execute(&self, pool: &SqlitePool) -> Result<u64, sqlx::Error> {
        let keep =
            serde_json::to_string(self.keep).map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
        let active = serde_json::to_string(self.active_trips)
            .map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
        let from_tripit = scoped_trip_id(self.user_id, "tripit:%");

        let mut tx = pool.begin().await?;
        // A journey that came from elsewhere is the user's own; only forget the link.
        sqlx::query!(
            r"DELETE FROM tripit_hops
              WHERE user_id = ? AND hop_id IN (
                  SELECT id FROM hops
                  WHERE user_id = ? AND trip_id NOT LIKE ?
                    AND id NOT IN (SELECT value FROM json_each(?))
              )",
            self.user_id,
            self.user_id,
            from_tripit,
            keep,
        )
        .execute(&mut *tx)
        .await?;

        let affected_trips = sqlx::query_scalar!(
            r#"SELECT DISTINCT user_trip_id as "id!: i64" FROM hops
               WHERE user_id = ? AND trip_id LIKE ? AND user_trip_id IS NOT NULL
                 AND id NOT IN (SELECT value FROM json_each(?))"#,
            self.user_id,
            from_tripit,
            keep,
        )
        .fetch_all(&mut *tx)
        .await?;
        let trashed = sqlx::query!(
            r"UPDATE hops
              SET deleted_at = datetime('now'), deleted_by = 'sync',
                  deleted_user_id = user_id, user_id = NULL
              WHERE user_id = ? AND trip_id LIKE ?
                AND id NOT IN (SELECT value FROM json_each(?))",
            self.user_id,
            from_tripit,
            keep,
        )
        .execute(&mut *tx)
        .await?;
        for trip_id in affected_trips {
            refresh_trip_dates(&mut tx, self.user_id, trip_id).await?;
        }

        sqlx::query!(
            r"DELETE FROM trips
              WHERE user_id = ? AND tripit_id IS NOT NULL
                AND tripit_id NOT IN (SELECT value FROM json_each(?))
                AND NOT EXISTS (
                    SELECT 1 FROM hops h
                    WHERE h.user_trip_id = trips.id AND h.user_id = trips.user_id
                )",
            self.user_id,
            active,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(trashed.rows_affected())
    }
}

/// Move a journey to the trash at the user's request. A sync will not bring it back.
pub struct Trash {
    pub hop_id: i64,
    pub user_id: i64,
}

impl Trash {
    /// # Errors
    ///
    /// Returns an error if a query fails.
    pub async fn execute(&self, pool: &SqlitePool) -> Result<bool, sqlx::Error> {
        let mut tx = pool.begin().await?;
        let Some(trip_id) = sqlx::query_scalar!(
            r#"SELECT user_trip_id as "user_trip_id?: i64" FROM hops WHERE id = ? AND user_id = ?"#,
            self.hop_id,
            self.user_id,
        )
        .fetch_optional(&mut *tx)
        .await?
        else {
            return Ok(false);
        };
        sqlx::query!(
            r"UPDATE hops
              SET deleted_at = datetime('now'), deleted_by = 'user',
                  deleted_user_id = user_id, user_id = NULL
              WHERE id = ? AND user_id = ?",
            self.hop_id,
            self.user_id,
        )
        .execute(&mut *tx)
        .await?;
        if let Some(trip_id) = trip_id {
            refresh_trip_dates(&mut tx, self.user_id, trip_id).await?;
        }
        tx.commit().await?;
        Ok(true)
    }
}

/// Bring a journey back from the trash. Returns `false` if it is not there.
pub struct RestoreFromTrash {
    pub hop_id: i64,
    pub user_id: i64,
}

impl RestoreFromTrash {
    /// # Errors
    ///
    /// Returns an error if a query fails.
    pub async fn execute(&self, pool: &SqlitePool) -> Result<bool, sqlx::Error> {
        let mut tx = pool.begin().await?;
        let restored = sqlx::query!(
            r"UPDATE hops
              SET user_id = deleted_user_id,
                  deleted_at = NULL, deleted_by = NULL, deleted_user_id = NULL
              WHERE id = ? AND deleted_user_id = ?",
            self.hop_id,
            self.user_id,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected()
            > 0;
        if restored {
            let trip_id = sqlx::query_scalar!(
                r#"SELECT user_trip_id as "user_trip_id?: i64" FROM hops WHERE id = ?"#,
                self.hop_id,
            )
            .fetch_one(&mut *tx)
            .await?;
            if let Some(trip_id) = trip_id {
                refresh_trip_dates(&mut tx, self.user_id, trip_id).await?;
            }
        }
        tx.commit().await?;
        Ok(restored)
    }
}

/// A journey in the trash.
#[derive(Debug, Clone)]
pub struct TrashedRow {
    pub id: i64,
    pub travel_type: String,
    pub origin_name: String,
    pub dest_name: String,
    pub start_date: String,
    pub deleted_at: String,
    /// `sync` when `TripIt` stopped listing it, `user` when the user removed it.
    pub deleted_by: String,
}

/// The user's removed journeys, most recently removed first.
pub struct GetTrash {
    pub user_id: i64,
}

impl GetTrash {
    /// # Errors
    ///
    /// Returns an error if the query fails.
    pub async fn execute(&self, pool: &SqlitePool) -> Result<Vec<TrashedRow>, sqlx::Error> {
        sqlx::query_as!(
            TrashedRow,
            r#"SELECT id as "id!: i64", travel_type, origin_name, dest_name, start_date,
                      deleted_at as "deleted_at!: String", deleted_by as "deleted_by!: String"
               FROM hops
               WHERE deleted_user_id = ? AND deleted_at IS NOT NULL
               ORDER BY deleted_at DESC, id DESC"#,
            self.user_id,
        )
        .fetch_all(pool)
        .await
    }
}

/// Delete journeys that have been in the trash for longer than [`TRASH_DAYS`].
/// Returns the storage paths of their attachments, for the caller to remove.
pub struct PurgeTrash;

impl PurgeTrash {
    /// # Errors
    ///
    /// Returns an error if a query fails. Nothing is deleted in that case.
    pub async fn execute(&self, pool: &SqlitePool) -> Result<Vec<String>, sqlx::Error> {
        let age = format!("-{TRASH_DAYS} days");
        let mut tx = pool.begin().await?;
        let paths = sqlx::query_scalar!(
            r"SELECT a.storage_path FROM attachments a JOIN hops h ON h.id = a.hop_id
              WHERE h.deleted_at < datetime('now', ?)",
            age,
        )
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query!(
            "DELETE FROM hops WHERE deleted_at < datetime('now', ?)",
            age
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{
        attachments,
        hops::{Create, GetAll, TravelType, sample_hop},
        tests::{test_pool, test_user},
    };

    async fn journey(pool: &SqlitePool, user_id: i64) -> i64 {
        Create {
            trip_id: "manual:1",
            user_id,
            hops: &[sample_hop(
                TravelType::Air,
                "LHR",
                "JFK",
                "2024-01-01",
                "2024-01-01",
            )],
        }
        .execute(pool)
        .await
        .expect("insert failed");
        all(pool, user_id).await[0]
    }

    async fn all(pool: &SqlitePool, user_id: i64) -> Vec<i64> {
        GetAll {
            user_id,
            travel_type_filter: None,
        }
        .execute(pool)
        .await
        .expect("fetch failed")
        .iter()
        .map(|h| h.id)
        .collect()
    }

    #[tokio::test]
    async fn a_removed_journey_can_be_restored_only_by_its_owner() {
        let pool = test_pool().await;
        let alice = test_user(&pool, "alice").await;
        let bob = test_user(&pool, "bob").await;
        let hop_id = journey(&pool, alice).await;

        let by_bob = Trash {
            hop_id,
            user_id: bob,
        };
        assert!(!by_bob.execute(&pool).await.expect("trash failed"));
        let by_alice = Trash {
            hop_id,
            user_id: alice,
        };
        assert!(by_alice.execute(&pool).await.expect("trash failed"));
        assert!(all(&pool, alice).await.is_empty());
        let trash = GetTrash { user_id: alice };
        assert_eq!(trash.execute(&pool).await.expect("list failed").len(), 1);

        let restore = |user_id| RestoreFromTrash { hop_id, user_id };
        assert!(!restore(bob).execute(&pool).await.expect("restore failed"));
        assert!(restore(alice).execute(&pool).await.expect("restore failed"));
        assert_eq!(all(&pool, alice).await, vec![hop_id]);
    }

    #[tokio::test]
    async fn purge_removes_only_old_trash_and_reports_its_files() {
        let pool = test_pool().await;
        let user_id = test_user(&pool, "alice").await;
        let hop_id = journey(&pool, user_id).await;
        attachments::Create {
            hop_id,
            user_id,
            filename: "a.png",
            content_type: "image/png",
            size_bytes: 1,
            storage_path: "1/a.png",
        }
        .execute(&pool)
        .await
        .expect("attachment failed");
        let trash = Trash { hop_id, user_id };
        assert!(trash.execute(&pool).await.expect("trash failed"));
        assert!(
            PurgeTrash
                .execute(&pool)
                .await
                .expect("purge failed")
                .is_empty()
        );

        sqlx::query!("UPDATE hops SET deleted_at = datetime('now', '-31 days')")
            .execute(&pool)
            .await
            .expect("age failed");
        let paths = PurgeTrash.execute(&pool).await.expect("purge failed");
        assert_eq!(paths, vec!["1/a.png".to_owned()]);
        let trash = GetTrash { user_id };
        assert!(trash.execute(&pool).await.expect("list failed").is_empty());
    }
}
