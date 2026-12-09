//! Pinned peers (PROTOCOL.md §2, §6.3).

use crate::id::{DeviceId, key_b64};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Mutex;

/// What a paired controller may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Grant {
    #[default]
    Control,
    Observe,
}

/// A pinned peer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeerRecord {
    pub id: DeviceId,
    pub name: String,
    #[serde(with = "key_b64")]
    pub public_key: [u8; 32],
    pub grant: Grant,
    /// Last known `host:port`, for reconnecting without discovery.
    #[serde(default)]
    pub last_addr: Option<String>,
}

/// Persistence for pinned peers. The app implements this on its database;
/// [`MemoryPeerStore`] is for tests and demos.
pub trait PeerStore: Send + Sync + 'static {
    fn get(&self, id: &DeviceId) -> Option<PeerRecord>;
    fn upsert(&self, peer: PeerRecord);
    fn remove(&self, id: &DeviceId) -> bool;
    fn list(&self) -> Vec<PeerRecord>;

    /// The pinned record for `public_key`, if it is pinned under its own ID.
    fn lookup_key(&self, public_key: &[u8]) -> Option<PeerRecord> {
        let id = DeviceId::from_public_key(public_key);
        self.get(&id)
            .filter(|p| p.public_key.as_slice() == public_key)
    }
}

#[derive(Debug, Default)]
pub struct MemoryPeerStore {
    peers: Mutex<HashMap<DeviceId, PeerRecord>>,
}

impl MemoryPeerStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl PeerStore for MemoryPeerStore {
    fn get(&self, id: &DeviceId) -> Option<PeerRecord> {
        self.peers.lock().unwrap().get(id).cloned()
    }
    fn upsert(&self, peer: PeerRecord) {
        self.peers.lock().unwrap().insert(peer.id.clone(), peer);
    }
    fn remove(&self, id: &DeviceId) -> bool {
        self.peers.lock().unwrap().remove(id).is_some()
    }
    fn list(&self) -> Vec<PeerRecord> {
        let mut v: Vec<_> = self.peers.lock().unwrap().values().cloned().collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::Identity;

    #[test]
    fn lookup_requires_matching_key() {
        let s = MemoryPeerStore::new();
        let a = Identity::generate();
        s.upsert(PeerRecord {
            id: a.device_id(),
            name: "a".into(),
            public_key: *a.public_key(),
            grant: Grant::Control,
            last_addr: None,
        });
        assert!(s.lookup_key(a.public_key()).is_some());
        assert!(s.lookup_key(Identity::generate().public_key()).is_none());
        let json = serde_json::to_string(&s.list()[0]).unwrap();
        let back: PeerRecord = serde_json::from_str(&json).unwrap();
        assert_eq!(back.public_key, *a.public_key());
        assert!(s.remove(&a.device_id()));
    }
}
