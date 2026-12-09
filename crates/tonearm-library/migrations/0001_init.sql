-- tonearm library schema, version 1.
-- Original design (ARCHITECTURE.md §6). All timestamps are epoch milliseconds (UTC).
-- Booleans are INTEGER 0/1. Every table is STRICT.

CREATE TABLE provider (
    id                   INTEGER PRIMARY KEY,
    kind                 TEXT    NOT NULL,
    name                 TEXT    NOT NULL,
    display_order        INTEGER NOT NULL DEFAULT 0,
    config               TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(config)),
    secret_ref           TEXT,
    wifi_only            INTEGER NOT NULL DEFAULT 0,
    auto_image_cache     INTEGER NOT NULL DEFAULT 0,
    auto_offline_cache   INTEGER NOT NULL DEFAULT 0,
    auto_playlist_import INTEGER NOT NULL DEFAULT 0,
    created_at           INTEGER NOT NULL
) STRICT;

CREATE TABLE source_library (
    id          INTEGER PRIMARY KEY,
    provider_id INTEGER NOT NULL REFERENCES provider(id) ON DELETE CASCADE,
    remote_id   TEXT    NOT NULL,
    name        TEXT    NOT NULL,
    media_kind  TEXT    NOT NULL DEFAULT 'music',
    excluded    INTEGER NOT NULL DEFAULT 0,
    auto_cache  INTEGER NOT NULL DEFAULT 0,
    UNIQUE (provider_id, remote_id)
) STRICT;

CREATE TABLE artist (
    id          INTEGER PRIMARY KEY,
    provider_id INTEGER NOT NULL REFERENCES provider(id) ON DELETE CASCADE,
    name        TEXT    NOT NULL,
    name_key    TEXT    NOT NULL,
    sort_key    TEXT    NOT NULL,
    mbid        TEXT,
    UNIQUE (provider_id, name_key)
) STRICT;
CREATE INDEX artist_sort ON artist (sort_key);

CREATE TABLE album (
    id             INTEGER PRIMARY KEY,
    provider_id    INTEGER NOT NULL REFERENCES provider(id) ON DELETE CASCADE,
    album_key      TEXT    NOT NULL,
    remote_id      TEXT,
    title          TEXT    NOT NULL,
    sort_key       TEXT    NOT NULL,
    artist_display TEXT    NOT NULL DEFAULT '',
    artist_sort    TEXT    NOT NULL DEFAULT '',
    year           INTEGER,
    compilation    INTEGER NOT NULL DEFAULT 0,
    mbid           TEXT,
    date_added     INTEGER NOT NULL,
    UNIQUE (provider_id, album_key)
) STRICT;
CREATE INDEX album_sort ON album (sort_key);
CREATE INDEX album_artist_sort ON album (artist_sort);
CREATE INDEX album_date_added ON album (date_added);

CREATE TABLE album_artist (
    album_id  INTEGER NOT NULL REFERENCES album(id) ON DELETE CASCADE,
    artist_id INTEGER NOT NULL REFERENCES artist(id) ON DELETE CASCADE,
    position  INTEGER NOT NULL,
    PRIMARY KEY (album_id, artist_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX album_artist_by_artist ON album_artist (artist_id);

CREATE TABLE genre (
    id          INTEGER PRIMARY KEY,
    provider_id INTEGER NOT NULL REFERENCES provider(id) ON DELETE CASCADE,
    name        TEXT    NOT NULL,
    name_key    TEXT    NOT NULL,
    sort_key    TEXT    NOT NULL,
    UNIQUE (provider_id, name_key)
) STRICT;

CREATE TABLE track (
    id             INTEGER PRIMARY KEY,
    provider_id    INTEGER NOT NULL REFERENCES provider(id) ON DELETE CASCADE,
    library_id     INTEGER REFERENCES source_library(id) ON DELETE SET NULL,
    remote_id      TEXT    NOT NULL,
    title          TEXT    NOT NULL,
    sort_key       TEXT    NOT NULL,
    album_id       INTEGER REFERENCES album(id) ON DELETE SET NULL,
    artist_display TEXT    NOT NULL DEFAULT '',
    artist_sort    TEXT    NOT NULL DEFAULT '',
    track_no       INTEGER,
    disc_no        INTEGER,
    duration_ms    INTEGER,
    year           INTEGER,
    path           TEXT,
    size_bytes     INTEGER,
    mtime_ms       INTEGER,
    container      TEXT,
    codec          TEXT,
    bitrate_kbps   INTEGER,
    sample_rate    INTEGER,
    bit_depth      INTEGER,
    channels       INTEGER,
    rg_track_gain  REAL,
    rg_track_peak  REAL,
    rg_album_gain  REAL,
    rg_album_peak  REAL,
    mbid           TEXT,
    isrc           TEXT,
    explicit       INTEGER NOT NULL DEFAULT 0,
    bpm            REAL,
    comment        TEXT,
    date_added     INTEGER NOT NULL,
    updated_at     INTEGER NOT NULL,
    UNIQUE (provider_id, remote_id)
) STRICT;
CREATE INDEX track_album ON track (album_id, disc_no, track_no);
CREATE INDEX track_sort ON track (sort_key);
CREATE INDEX track_artist_sort ON track (artist_sort);
CREATE INDEX track_date_added ON track (date_added);
CREATE INDEX track_library ON track (library_id);

CREATE TABLE track_artist (
    track_id  INTEGER NOT NULL REFERENCES track(id) ON DELETE CASCADE,
    artist_id INTEGER NOT NULL REFERENCES artist(id) ON DELETE CASCADE,
    role      TEXT    NOT NULL,
    position  INTEGER NOT NULL,
    PRIMARY KEY (track_id, artist_id, role)
) STRICT, WITHOUT ROWID;
CREATE INDEX track_artist_by_artist ON track_artist (artist_id, role);

CREATE TABLE track_genre (
    track_id INTEGER NOT NULL REFERENCES track(id) ON DELETE CASCADE,
    genre_id INTEGER NOT NULL REFERENCES genre(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    PRIMARY KEY (track_id, genre_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX track_genre_by_genre ON track_genre (genre_id);

-- User data lives apart from metadata so a re-sync never overwrites it.
CREATE TABLE track_user (
    track_id     INTEGER PRIMARY KEY REFERENCES track(id) ON DELETE CASCADE,
    rating       INTEGER CHECK (rating BETWEEN 0 AND 10),
    favourite    INTEGER NOT NULL DEFAULT 0,
    favourite_at INTEGER,
    play_count   INTEGER NOT NULL DEFAULT 0,
    skip_count   INTEGER NOT NULL DEFAULT 0,
    last_played  INTEGER,
    last_skipped INTEGER,
    resume_ms    INTEGER
) STRICT;

CREATE TABLE play_event (
    id          INTEGER PRIMARY KEY,
    track_id    INTEGER NOT NULL REFERENCES track(id) ON DELETE CASCADE,
    at          INTEGER NOT NULL,
    outcome     TEXT    NOT NULL CHECK (outcome IN ('played', 'skipped')),
    listened_ms INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE INDEX play_event_track ON play_event (track_id, at);
CREATE INDEX play_event_at ON play_event (at);

CREATE TABLE setting (
    key        TEXT PRIMARY KEY,
    value      TEXT NOT NULL CHECK (json_valid(value)),
    scope      TEXT NOT NULL CHECK (scope IN ('synced', 'device')),
    updated_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

CREATE TABLE sync_state (
    provider_id  INTEGER PRIMARY KEY REFERENCES provider(id) ON DELETE CASCADE,
    last_full_at INTEGER,
    last_diff_at INTEGER,
    cursor       TEXT,
    last_result  TEXT,
    last_message TEXT
) STRICT;

-- Full-text search. Rows are written by the repository code inside the same
-- transaction as the entity; deletions are mirrored by triggers so cascades
-- (e.g. deleting a provider) cannot leave stale index rows.
CREATE VIRTUAL TABLE fts_track  USING fts5 (title, artists, album, tokenize = 'unicode61 remove_diacritics 2');
CREATE VIRTUAL TABLE fts_album  USING fts5 (title, artists,        tokenize = 'unicode61 remove_diacritics 2');
CREATE VIRTUAL TABLE fts_artist USING fts5 (name,                  tokenize = 'unicode61 remove_diacritics 2');

CREATE TRIGGER track_fts_delete  AFTER DELETE ON track  BEGIN DELETE FROM fts_track  WHERE rowid = old.id; END;
CREATE TRIGGER album_fts_delete  AFTER DELETE ON album  BEGIN DELETE FROM fts_album  WHERE rowid = old.id; END;
CREATE TRIGGER artist_fts_delete AFTER DELETE ON artist BEGIN DELETE FROM fts_artist WHERE rowid = old.id; END;
