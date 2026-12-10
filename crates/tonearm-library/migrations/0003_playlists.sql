-- User playlists (A04 §F4.1). An entry points at a library track when one
-- matches; otherwise it keeps the path and title it was imported with, so an
-- M3U entry that is not (yet) in the library survives a round trip.

CREATE TABLE playlist (
    id         INTEGER PRIMARY KEY,
    name       TEXT    NOT NULL,
    comment    TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE TABLE playlist_entry (
    playlist_id INTEGER NOT NULL REFERENCES playlist(id) ON DELETE CASCADE,
    ord         INTEGER NOT NULL,
    track_id    INTEGER REFERENCES track(id) ON DELETE SET NULL,
    path        TEXT,
    title       TEXT,
    duration_ms INTEGER,
    PRIMARY KEY (playlist_id, ord)
) STRICT, WITHOUT ROWID;
CREATE INDEX playlist_entry_track ON playlist_entry (track_id);
