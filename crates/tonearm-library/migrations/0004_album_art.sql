-- Provider reference to an album's artwork (Subsonic coverArt id, Jellyfin
-- item id). Local albums find their art in the files and need none.
ALTER TABLE album ADD COLUMN art_ref TEXT;
