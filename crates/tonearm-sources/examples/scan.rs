//! Scans a folder into a throw-away database and prints what was found.
//! Usage: cargo run -p tonearm-sources --example scan -- <folder>
use std::sync::atomic::AtomicBool;
use tonearm_core::model::*;
use tonearm_library::Database;
use tonearm_sources::local::{LocalConfig, LocalRoot, SyncMode, sync};

fn main() {
    let root = std::path::PathBuf::from(std::env::args().nth(1).expect("folder"));
    let db = Database::open_in_memory().unwrap();
    let cfg = LocalConfig {
        roots: vec![LocalRoot {
            path: root,
            media_kind: MediaKind::Music,
        }],
        ..Default::default()
    };
    let p = db
        .create_provider(&NewProvider {
            kind: ProviderKind::Local,
            name: "scan".into(),
            config: serde_json::to_value(&cfg).unwrap(),
            secret_ref: None,
            flags: ProviderFlags::default(),
        })
        .unwrap()
        .id;
    let r = sync(&db, p, SyncMode::Full, &AtomicBool::new(false), &mut |_| {}).unwrap();
    println!("{}", r.summary());
    for (path, why) in &r.errors {
        println!("  error {}: {why}", path.display());
    }
    for t in db
        .tracks(
            &LibraryFilter::default(),
            TrackSort::Title,
            SortOrder::Asc,
            Page::first(1000),
        )
        .unwrap()
    {
        println!(
            "{:<28} {:<22} {:<16} {:>5}ms {:>6}Hz {:?}/{:?} rg={:?} y={:?} #{:?}",
            t.title,
            t.artist_display,
            t.album_title.unwrap_or_default(),
            t.duration_ms.unwrap_or(0),
            t.format.sample_rate.unwrap_or(0),
            t.format.container,
            t.format.codec,
            t.replay_gain.track_gain_db,
            t.year,
            t.track_no
        );
    }
}
