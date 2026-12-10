-- Saved play queues (A03 §3: the last N queues are kept; one is active).
-- Items are stored as opaque JSON documents owned by the app layer, in their
-- original order; `play_ord` holds the shuffled play order when shuffle is on.

CREATE TABLE play_queue (
    id         INTEGER PRIMARY KEY,
    name       TEXT    NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    active     INTEGER NOT NULL DEFAULT 0 CHECK (active IN (0, 1)),
    -- App-owned JSON: current item, position, repeat, uid counter, …
    state      TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(state))
) STRICT;
CREATE UNIQUE INDEX play_queue_one_active ON play_queue (active) WHERE active = 1;
CREATE INDEX play_queue_updated ON play_queue (updated_at);

CREATE TABLE play_queue_item (
    queue_id INTEGER NOT NULL REFERENCES play_queue(id) ON DELETE CASCADE,
    ord      INTEGER NOT NULL,
    play_ord INTEGER,
    item     TEXT    NOT NULL CHECK (json_valid(item)),
    PRIMARY KEY (queue_id, ord)
) STRICT, WITHOUT ROWID;
