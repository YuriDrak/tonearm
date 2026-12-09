//! Typed settings schema. Values are stored as JSON by `tonearm-library`;
//! keys, types, defaults and scope are defined here, once, for every frontend.
//!
//! Only settings needed by implemented slices are declared; later slices add
//! keys next to the features that use them.

use serde::{Serialize, de::DeserializeOwned};
use std::marker::PhantomData;

/// Whether a setting follows the user to other devices (via backup) or stays on this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Synced,
    Device,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Synced => "synced",
            Scope::Device => "device",
        }
    }
}

/// A typed setting key.
#[derive(Debug)]
pub struct Key<T> {
    pub name: &'static str,
    pub scope: Scope,
    default: fn() -> T,
    validate: fn(&T) -> bool,
    _t: PhantomData<fn() -> T>,
}

impl<T: Serialize + DeserializeOwned> Key<T> {
    pub const fn new(
        name: &'static str,
        scope: Scope,
        default: fn() -> T,
        validate: fn(&T) -> bool,
    ) -> Self {
        Key {
            name,
            scope,
            default,
            validate,
            _t: PhantomData,
        }
    }
    pub fn default_value(&self) -> T {
        (self.default)()
    }
    pub fn is_valid(&self, v: &T) -> bool {
        (self.validate)(v)
    }
}

fn any<T>(_: &T) -> bool {
    true
}

/// Percentage of a track that must be heard to count as played (A09 §F9.1).
pub const PLAYED_THRESHOLD_PCT: Key<u8> = Key::new(
    "history.played_threshold_pct",
    Scope::Synced,
    || 50,
    |v| (1..=100).contains(v),
);
/// Seconds after which a manual skip counts as listened rather than skipped.
pub const SKIP_THRESHOLD_S: Key<u32> = Key::new(
    "history.skip_threshold_s",
    Scope::Synced,
    || 10,
    |v| *v <= 600,
);
/// Minimum track length for which a resume point is stored (A09 §F9.2).
pub const MIN_RESUME_TRACK_S: Key<u32> =
    Key::new("history.min_resume_track_s", Scope::Synced, || 600, any);
/// Number of queues kept (A03 §3: last 15).
pub const QUEUES_RETAINED: Key<u32> = Key::new(
    "queue.retained",
    Scope::Synced,
    || 15,
    |v| (1..=100).contains(v),
);
/// Leading articles ignored when sorting.
pub const SORT_ARTICLES: Key<Vec<String>> = Key::new(
    "library.sort_articles",
    Scope::Synced,
    || {
        crate::text::DEFAULT_ARTICLES
            .iter()
            .map(|s| (*s).to_owned())
            .collect()
    },
    any,
);
/// Remove albums/artists/genres left without tracks after a sync (A01 §5.2).
pub const PRUNE_EMPTY_AFTER_SYNC: Key<bool> = Key::new(
    "library.prune_empty_after_sync",
    Scope::Synced,
    || true,
    any,
);
/// Disable automatic library sync globally (A01 §5.1).
pub const AUTO_SYNC_DISABLED: Key<bool> =
    Key::new("library.auto_sync_disabled", Scope::Device, || false, any);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        assert!(PLAYED_THRESHOLD_PCT.is_valid(&PLAYED_THRESHOLD_PCT.default_value()));
        assert!(SKIP_THRESHOLD_S.is_valid(&SKIP_THRESHOLD_S.default_value()));
        assert!(QUEUES_RETAINED.is_valid(&QUEUES_RETAINED.default_value()));
        assert_eq!(QUEUES_RETAINED.default_value(), 15);
        assert!(!PLAYED_THRESHOLD_PCT.is_valid(&0));
        assert!(SORT_ARTICLES.default_value().contains(&"the".to_owned()));
    }
}
