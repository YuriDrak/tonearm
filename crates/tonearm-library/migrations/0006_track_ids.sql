-- Lookups for queue items coming from another device (Database::find_equivalent).
CREATE INDEX track_mbid ON track (mbid) WHERE mbid IS NOT NULL;
CREATE INDEX track_isrc ON track (isrc) WHERE isrc IS NOT NULL;
