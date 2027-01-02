-- Rebuild `hops` without the unique key on (user, type, route, date), which
-- merged two same-day journeys on one route, and add the columns that keep a
-- removed journey recoverable.
--
-- Dropping the old table deletes its rows first, which cascades to every table
-- that references it. Turning foreign keys off is not possible inside the
-- migration's transaction, so the child rows are copied aside and put back.
CREATE TEMP TABLE keep_flight_details AS SELECT * FROM flight_details;
CREATE TEMP TABLE keep_rail_details AS SELECT * FROM rail_details;
CREATE TEMP TABLE keep_boat_details AS SELECT * FROM boat_details;
CREATE TEMP TABLE keep_transport_details AS SELECT * FROM transport_details;
CREATE TEMP TABLE keep_attachments AS SELECT * FROM attachments;
CREATE TEMP TABLE keep_journey_share_tokens AS SELECT * FROM journey_share_tokens;
CREATE TEMP TABLE keep_status_enrichments AS SELECT * FROM status_enrichments;

CREATE TABLE hops_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    trip_id TEXT NOT NULL,
    travel_type TEXT NOT NULL,
    origin_name TEXT NOT NULL,
    origin_lat REAL NOT NULL DEFAULT 0.0,
    origin_lng REAL NOT NULL DEFAULT 0.0,
    origin_country TEXT,
    dest_name TEXT NOT NULL,
    dest_lat REAL NOT NULL DEFAULT 0.0,
    dest_lng REAL NOT NULL DEFAULT 0.0,
    dest_country TEXT,
    start_date TEXT NOT NULL,
    end_date TEXT NOT NULL,
    raw_json TEXT,
    -- NULL while the journey is in the trash, so every query scoped to an owner
    -- leaves it out. `deleted_user_id` then holds the owner.
    user_id INTEGER REFERENCES users(id) ON DELETE CASCADE,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    updated_at TEXT NOT NULL DEFAULT (datetime('now')),
    user_trip_id INTEGER REFERENCES trips(id) ON DELETE SET NULL,
    cost_amount REAL,
    cost_currency TEXT,
    loyalty_program TEXT,
    miles_earned REAL,
    deleted_at TEXT,
    deleted_by TEXT CHECK (deleted_by IN ('sync', 'user')),
    deleted_user_id INTEGER REFERENCES users(id) ON DELETE CASCADE
);

INSERT INTO hops_new (
    id, trip_id, travel_type, origin_name, origin_lat, origin_lng, origin_country,
    dest_name, dest_lat, dest_lng, dest_country, start_date, end_date, raw_json,
    user_id, created_at, updated_at, user_trip_id, cost_amount, cost_currency,
    loyalty_program, miles_earned
)
SELECT
    id, trip_id, travel_type, origin_name, origin_lat, origin_lng, origin_country,
    dest_name, dest_lat, dest_lng, dest_country, start_date, end_date, raw_json,
    user_id, created_at, updated_at, user_trip_id, cost_amount, cost_currency,
    loyalty_program, miles_earned
FROM hops;

-- Carry the id counter over, so an id that was once deleted is not reused.
DELETE FROM sqlite_sequence WHERE name = 'hops_new';
INSERT INTO sqlite_sequence (name, seq)
SELECT 'hops_new', seq FROM sqlite_sequence WHERE name = 'hops';

DROP TABLE hops;
ALTER TABLE hops_new RENAME TO hops;

-- The cascade already emptied these when foreign keys are on; clear them in case
-- they are off.
DELETE FROM flight_details;
INSERT INTO flight_details SELECT * FROM keep_flight_details;
DROP TABLE keep_flight_details;
DELETE FROM rail_details;
INSERT INTO rail_details SELECT * FROM keep_rail_details;
DROP TABLE keep_rail_details;
DELETE FROM boat_details;
INSERT INTO boat_details SELECT * FROM keep_boat_details;
DROP TABLE keep_boat_details;
DELETE FROM transport_details;
INSERT INTO transport_details SELECT * FROM keep_transport_details;
DROP TABLE keep_transport_details;
DELETE FROM attachments;
INSERT INTO attachments SELECT * FROM keep_attachments;
DROP TABLE keep_attachments;
DELETE FROM journey_share_tokens;
INSERT INTO journey_share_tokens SELECT * FROM keep_journey_share_tokens;
DROP TABLE keep_journey_share_tokens;
DELETE FROM status_enrichments;
INSERT INTO status_enrichments SELECT * FROM keep_status_enrichments;
DROP TABLE keep_status_enrichments;

CREATE INDEX idx_hops_user_id ON hops(user_id);
CREATE INDEX idx_hops_user_trip_id ON hops(user_trip_id);
CREATE INDEX idx_hops_user_source_trip ON hops(user_id, trip_id);
CREATE INDEX idx_hops_match ON hops(user_id, travel_type, origin_name, dest_name, start_date);
CREATE INDEX idx_hops_origin_name ON hops(origin_name);
CREATE INDEX idx_hops_dest_name ON hops(dest_name);
CREATE INDEX idx_hops_start_date ON hops(start_date);
CREATE INDEX idx_hops_deleted ON hops(deleted_user_id, deleted_at) WHERE deleted_at IS NOT NULL;

-- What TripIt last sent for a journey. A field that still equals this copy has
-- not been edited and follows TripIt; any other value belongs to the user.
CREATE TABLE tripit_hops (
    hop_id      INTEGER PRIMARY KEY REFERENCES hops(id) ON DELETE CASCADE,
    user_id     INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    tripit_trip_id TEXT NOT NULL,
    segment_id  TEXT,
    values_json TEXT NOT NULL,
    synced_at   TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE UNIQUE INDEX idx_tripit_hops_segment
    ON tripit_hops(user_id, segment_id) WHERE segment_id IS NOT NULL;
