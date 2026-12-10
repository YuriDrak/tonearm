-- Audio processing (spec A16): named profiles ("Save as" / "Load") and the
-- working profile of each output (speaker, wired, each Bluetooth or USB
-- device, …). `data` is a versioned JSON DspConfig (tonearm-dsp).
CREATE TABLE dsp_profile (
    id          INTEGER PRIMARY KEY,
    name        TEXT NOT NULL UNIQUE COLLATE NOCASE,
    data        TEXT NOT NULL,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);

CREATE TABLE dsp_output (
    output_key  TEXT PRIMARY KEY,
    label       TEXT NOT NULL,
    data        TEXT NOT NULL,
    -- The named profile last loaded or saved here (Saved / Modified state).
    profile_id  INTEGER REFERENCES dsp_profile (id) ON DELETE SET NULL,
    bypass      INTEGER NOT NULL DEFAULT 0,
    updated_at  INTEGER NOT NULL
);
