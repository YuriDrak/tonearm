use tonearm_core::CoreError;

#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Core(#[from] CoreError),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{what} {id} not found")]
    NotFound { what: &'static str, id: i64 },
    /// The file was written by a newer app version; refusing to downgrade it.
    #[error("database schema version {found} is newer than supported version {supported}")]
    SchemaTooNew { found: i64, supported: i64 },
    #[error("invalid value for setting {0}")]
    InvalidSetting(&'static str),
    #[error("invalid input: {0}")]
    Invalid(String),
}

pub type Result<T, E = LibraryError> = std::result::Result<T, E>;
