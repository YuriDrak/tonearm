//! SMB against a real share. Opt-in: set
//! `TONEARM_SMB_TEST="host|share|folder|username|password"` (the folder may be
//! empty) and run `cargo test -p tonearm-sources --test smb`. Without it the
//! test only reports that it was skipped.

#![cfg(feature = "smb")]

use std::io::Read;
use tonearm_core::model::{LibraryFilter, NewProvider, ProviderFlags, ProviderKind};
use tonearm_library::Database;
use tonearm_sources::smb::{self, SmbConfig};
use tonearm_sources::sync::SyncMode;

#[test]
fn real_share_sync_and_read() {
    let Ok(spec) = std::env::var("TONEARM_SMB_TEST") else {
        eprintln!("skipped: set TONEARM_SMB_TEST=host|share|folder|username|password");
        return;
    };
    let parts: Vec<&str> = spec.splitn(5, '|').collect();
    assert_eq!(parts.len(), 5, "TONEARM_SMB_TEST needs 5 fields");
    let cfg = SmbConfig {
        host: parts[0].into(),
        share: parts[1].into(),
        folder: parts[2].into(),
        username: parts[3].into(),
        ..Default::default()
    };
    let password = parts[4];
    let n = smb::test(&cfg, password).expect("connect and list");
    println!("first folder has {n} entries");

    let db = Database::open_in_memory().unwrap();
    let p = db
        .create_provider(&NewProvider {
            kind: ProviderKind::Smb,
            name: "share".into(),
            config: serde_json::to_value(&cfg).unwrap(),
            secret_ref: None,
            flags: ProviderFlags::default(),
        })
        .unwrap();
    let r = smb::sync(
        &db,
        &p,
        password,
        SyncMode::Full,
        &Default::default(),
        &mut |_| {},
    )
    .unwrap();
    println!("{}", r.summary());
    let again = smb::sync(
        &db,
        &p,
        password,
        SyncMode::Differential,
        &Default::default(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(
        again.unchanged,
        r.added + r.updated,
        "second sync re-reads nothing"
    );
    let total = db.track_count(&LibraryFilter::default()).unwrap();
    if let Some(t) = db
        .tracks(
            &LibraryFilter::default(),
            Default::default(),
            Default::default(),
            tonearm_core::model::Page::new(0, 1),
        )
        .unwrap()
        .first()
    {
        let mut r = smb::open_locator(&smb::locator(&cfg, password, &t.remote_id)).unwrap();
        let mut head = [0u8; 4096];
        r.read_exact(&mut head).unwrap();
        println!("{total} tracks; read the start of {}", t.title);
    }
}
