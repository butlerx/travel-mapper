-- When to ask a provider about a journey again. Kept apart from `fetched_at`,
-- which says how old the stored status is, so finding nothing new no longer
-- means blanking what was found before.
ALTER TABLE status_enrichments ADD COLUMN next_check_at TEXT;

-- What the last sync could not fetch, and what it moved to the trash.
ALTER TABLE sync_state ADD COLUMN trips_failed INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sync_state ADD COLUMN hops_removed INTEGER NOT NULL DEFAULT 0;
