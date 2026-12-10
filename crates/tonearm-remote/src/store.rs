//! File-backed persistence for an instance's identity and pinned peers.

use crate::id::{DeviceId, Identity};
use crate::trust::{PeerRecord, PeerStore};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Pinned peers stored as JSON next to the library.
#[derive(Debug)]
pub struct FilePeerStore {
    path: PathBuf,
    peers: Mutex<HashMap<DeviceId, PeerRecord>>,
}

impl FilePeerStore {
    pub fn open(path: PathBuf) -> Self {
        let peers = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Vec<PeerRecord>>(&b).ok())
            .unwrap_or_default()
            .into_iter()
            .map(|p| (p.id.clone(), p))
            .collect();
        FilePeerStore {
            path,
            peers: Mutex::new(peers),
        }
    }

    fn save(&self, peers: &HashMap<DeviceId, PeerRecord>) {
        let list: Vec<&PeerRecord> = peers.values().collect();
        if let Ok(b) = serde_json::to_vec_pretty(&list)
            && let Err(e) = write_private(&self.path, &b)
        {
            tracing::warn!(error = %e, "cannot save pinned peers");
        }
    }
}

impl PeerStore for FilePeerStore {
    fn get(&self, id: &DeviceId) -> Option<PeerRecord> {
        self.peers.lock().unwrap().get(id).cloned()
    }
    fn upsert(&self, peer: PeerRecord) {
        let mut p = self.peers.lock().unwrap();
        p.insert(peer.id.clone(), peer);
        self.save(&p);
    }
    fn remove(&self, id: &DeviceId) -> bool {
        let mut p = self.peers.lock().unwrap();
        let removed = p.remove(id).is_some();
        if removed {
            self.save(&p);
        }
        removed
    }
    fn list(&self) -> Vec<PeerRecord> {
        self.peers.lock().unwrap().values().cloned().collect()
    }
}

/// Writes a file readable only by the user (keys and peers).
pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(tmp, path)
}

/// Loads the identity stored at `path`, creating it on first use.
pub fn load_identity(path: &Path) -> std::io::Result<Identity> {
    if let Ok(s) = std::fs::read_to_string(path)
        && let Some(id) = Identity::from_secret_string(s.trim())
    {
        return Ok(id);
    }
    let id = Identity::generate();
    write_private(path, id.to_secret_string().as_bytes())?;
    Ok(id)
}
