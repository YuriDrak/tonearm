//! Checks the remote sources configured in an app data folder: for each, how
//! many tracks are in the library, and whether a few of them resolve, open
//! and decode (time to first audio). Uses the app's stored credentials and
//! never prints URLs or secrets.
//!
//! ```text
//! cargo run -p tonearm-app --example source-check -- [DATA_DIR] [TRACKS_PER_SOURCE]
//! ```

use std::sync::Arc;
use std::time::Instant;
use tonearm_app::resolve::{LibraryResolver, Resolver};
use tonearm_app::sources::{AppOpener, SecretStore};
use tonearm_core::model::{LibraryFilter, Page, ProviderKind, SortOrder, TrackSort};
use tonearm_library::Database;
use tonearm_playback::MediaOpener;
use tonearm_playback::decode::Decoder;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let dir = args
        .next()
        .map(Into::into)
        .unwrap_or_else(tonearm_app::AppConfig::default_data_dir);
    let per: u32 = args.next().and_then(|n| n.parse().ok()).unwrap_or(3);
    let db = Arc::new(Database::open(dir.join("library.db"))?);
    let secrets = Arc::new(SecretStore::open(dir.join("secrets.json")));
    let resolver = LibraryResolver::with_secrets(db.clone(), secrets);
    let opener = AppOpener::default();
    for p in db
        .providers()?
        .into_iter()
        .filter(|p| p.kind != ProviderKind::Local)
    {
        let filter = LibraryFilter {
            providers: vec![p.id],
            ..Default::default()
        };
        let state = db.sync_state(p.id)?;
        println!(
            "{} ({}): {} tracks, last sync {:?}: {}",
            p.name,
            p.kind,
            db.track_count(&filter)?,
            state.last_result.as_deref().unwrap_or("never"),
            state.last_message.as_deref().unwrap_or("")
        );
        let tracks = db.tracks(&filter, TrackSort::Title, SortOrder::Asc, Page::new(0, per))?;
        let providers = db.providers()?;
        for t in tracks {
            let item = tonearm_app::resolve::new_item(
                providers.iter().find(|x| x.id == p.id).expect("provider"),
                &t,
            );
            let t0 = Instant::now();
            let Some(r) = resolver.resolve(&item.media) else {
                println!("  ✗ {}: not resolvable", t.title);
                continue;
            };
            let res = opener
                .open(&r.locator)
                .map_err(|e| e.to_string())
                .and_then(|src| {
                    Decoder::open(src, r.extension.as_deref(), 48_000).map_err(|e| e.to_string())
                })
                .and_then(|mut d| {
                    let mut buf = vec![0f32; 4096];
                    let n = d.read(&mut buf).map_err(|e| e.to_string())?;
                    let first = t0.elapsed();
                    // Decode ~2 s to make sure the stream keeps flowing.
                    let mut total = n;
                    while total < 96_000 {
                        let n = d.read(&mut buf).map_err(|e| e.to_string())?;
                        if n == 0 {
                            break;
                        }
                        total += n;
                    }
                    Ok((d.source_rate(), first, total))
                });
            match res {
                Ok((rate, first, frames)) => println!(
                    "  ✓ {} — {} {} Hz, first audio after {:?}, decoded {:.1} s",
                    t.title,
                    t.format.container.as_deref().unwrap_or("?"),
                    rate,
                    first,
                    frames as f64 / 48_000.0
                ),
                Err(e) => println!("  ✗ {}: {e}", t.title),
            }
        }
    }
    Ok(())
}
