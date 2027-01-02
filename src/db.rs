//! Database layer — connection pool setup, migrations, and per-table query objects.

/// CRUD operations on the `api_keys` table — programmatic access tokens.
pub mod api_keys;
/// CRUD operations on the `attachments` table — photo/file attachments on journeys.
pub mod attachments;
/// Query objects for the `user_tripit_credentials` table — encrypted OAuth tokens.
pub mod credentials;
/// Query objects for the `email_verifications` table — pending email verification tokens.
pub mod email_verifications;
/// Query objects for the `feed_tokens` table — per-user calendar feed access tokens.
pub mod feed_tokens;
/// Query objects for the `geocode_cache` table — cached Nominatim geocoding results.
pub mod geocode_cache;
/// Query objects for the `hops` table — individual travel legs.
pub mod hops;
/// Query objects for the `inbound_email_tokens` table — per-user email import forwarding tokens.
pub mod inbound_email_tokens;
/// Query objects for the `journey_share_tokens` table — per-journey public live status share links.
pub mod journey_share_tokens;
/// Query objects for the `oauth_request_tokens` table — temporary OAuth flow tokens.
pub mod oauth_tokens;
/// Query objects for the `push_subscriptions` table — Web Push notification subscriptions.
pub mod push_subscriptions;
/// Query objects for the `sessions` table — cookie-based browser sessions.
pub mod sessions;
/// Query objects for the `share_tokens` table — per-user shareable stats access tokens.
pub mod share_tokens;
/// Query objects for the `station_eva_cache` table — German station EVA number cache.
pub mod station_eva_cache;
/// Query objects for the `status_enrichments` table — live/historical flight status data.
pub mod status_enrichments;
/// Query objects for the `sync_jobs` table — background sync job queue.
pub mod sync_jobs;
/// Query objects for the `sync_state` table — per-user sync progress and status.
pub mod sync_state;
/// Query objects for the `trips` table — named travel trip groups.
pub mod trips;
/// Query objects for the `users` table — registration and lookup.
pub mod users;

/// Create a configured `SQLite` pool and run all migrations.
///
/// # Errors
///
/// Returns an error if the pool cannot be created, pragmas cannot be applied,
/// or migrations fail.
pub async fn create_pool(database_url: &str) -> Result<sqlx::SqlitePool, sqlx::Error> {
    let pool = connect(database_url).await?;
    sqlx::migrate!().run(&pool).await?;
    Ok(pool)
}

/// Settings go in the connect options, so they hold for every connection in the
/// pool and not only the first.
async fn connect(database_url: &str) -> Result<sqlx::SqlitePool, sqlx::Error> {
    let options = database_url
        .parse::<sqlx::sqlite::SqliteConnectOptions>()?
        .create_if_missing(true)
        .foreign_keys(true)
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
        .busy_timeout(std::time::Duration::from_secs(5));
    sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use sqlx::SqlitePool;
    use uuid::Uuid;

    pub(crate) async fn test_pool() -> SqlitePool {
        let db_name = Uuid::new_v4();
        let url = format!("sqlite:file:{db_name}?mode=memory&cache=shared");
        create_pool(&url).await.expect("failed to create test pool")
    }

    pub(crate) async fn test_user(pool: &SqlitePool, username: &str) -> i64 {
        users::Create {
            username,
            password_hash: "hash",
            email: "",
            first_name: "",
            last_name: "",
        }
        .execute(pool)
        .await
        .expect("failed to create test user")
    }

    #[tokio::test]
    async fn create_pool_works_with_in_memory_sqlite() {
        let pool = test_pool().await;
        let user_id = test_user(&pool, "alice").await;
        let state = sync_state::GetOrCreate { user_id }
            .execute(&pool)
            .await
            .expect("sync_state missing");
        assert_eq!(state.sync_status, "idle");
    }

    /// Rebuilding `hops` drops a table that others reference with a cascade, so
    /// check on a database from before that everything attached survives.
    #[tokio::test]
    async fn rebuilding_hops_keeps_what_is_attached_to_a_journey() {
        let url = format!("sqlite:file:{}?mode=memory&cache=shared", Uuid::new_v4());
        let pool = connect(&url).await.expect("connect failed");
        let migrator = sqlx::migrate!();
        migrator.run_to(21, &pool).await.expect("old schema failed");

        let user_id = test_user(&pool, "alice").await;
        sqlx::query!(
            r"INSERT INTO hops (id, trip_id, travel_type, origin_name, dest_name, start_date,
                                end_date, user_id, cost_amount)
              VALUES (7, '1:tripit:5', 'air', 'DUB', 'LHR', '2024-01-01', '2024-01-01', ?, 99.5)",
            user_id,
        )
        .execute(&pool)
        .await
        .expect("hop failed");
        sqlx::query!("INSERT INTO flight_details (hop_id, airline) VALUES (7, 'EI')")
            .execute(&pool)
            .await
            .expect("details failed");
        sqlx::query!(
            r"INSERT INTO attachments (hop_id, user_id, filename, content_type, size_bytes, storage_path)
              VALUES (7, ?, 'a.png', 'image/png', 1, '1/a.png')",
            user_id,
        )
        .execute(&pool)
        .await
        .expect("attachment failed");
        sqlx::query!("INSERT INTO status_enrichments (hop_id, status) VALUES (7, 'landed')")
            .execute(&pool)
            .await
            .expect("status failed");

        migrator.run(&pool).await.expect("upgrade failed");

        let kept = sqlx::query!(
            r#"SELECT h.cost_amount as "cost: f64", f.airline, a.filename, s.status
               FROM hops h
               JOIN flight_details f ON f.hop_id = h.id
               JOIN attachments a ON a.hop_id = h.id
               JOIN status_enrichments s ON s.hop_id = h.id
               WHERE h.id = 7 AND h.user_id = ?"#,
            user_id,
        )
        .fetch_one(&pool)
        .await
        .expect("journey or something attached to it is gone");
        assert_eq!(kept.cost, Some(99.5));
        assert_eq!(kept.airline, "EI");
        assert_eq!(kept.filename, "a.png");
        assert_eq!(kept.status, "landed");
        let broken = sqlx::query("PRAGMA foreign_key_check")
            .fetch_all(&pool)
            .await
            .expect("check failed");
        assert!(broken.is_empty());
    }
}
