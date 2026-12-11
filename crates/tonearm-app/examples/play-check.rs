//! Audio diagnostics: opens the app core on the default output device the
//! way the desktop app does, adds a music folder and plays it at once, then
//! prints the player state, position and output statistics four times a
//! second. Useful when "nothing plays":
//!
//! ```text
//! play-check DATA_DIR MUSIC_DIR [SECONDS] [--resume]
//! ```
//!
//! `--resume` presses Play on the queue saved by the previous run instead of
//! starting a new one (the app's play button after a restart).
//!
//! Use an empty `DATA_DIR` to reproduce a first launch.

use std::path::Path;
use std::time::{Duration, Instant};
use tonearm_app::{AppConfig, AppCore, PlayerOptions};
use tonearm_core::model::{LibraryFilter, Page, SortOrder, TrackSort};
use tonearm_playback::output::CpalOutput;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(data), Some(music)) = (args.first(), args.get(1)) else {
        return Err("usage: play-check DATA_DIR MUSIC_DIR [SECONDS]".into());
    };
    let secs: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(4);
    let resume = args.iter().any(|a| a == "--resume");
    let t0 = Instant::now();
    // The stored output format, as the desktop app opens it.
    let out = CpalOutput::open_with(&tonearm_app::stored_output_format(Path::new(data)))?;
    println!(
        "{:>6} ms  output {} at {} Hz",
        t0.elapsed().as_millis(),
        out.device_name(),
        {
            use tonearm_playback::output::Output;
            out.sample_rate()
        }
    );
    let core = AppCore::open(
        AppConfig {
            data_dir: Path::new(data).to_owned(),
            player: PlayerOptions::default(),
        },
        Box::new(out),
    )?;
    println!("{:>6} ms  core open", t0.elapsed().as_millis());
    if core.music_folders()?.is_empty() {
        core.add_music_folder(Path::new(music))?;
    }
    core.scan(false, &Default::default(), &mut |_| {})?;
    let tracks = core.library().tracks(
        &LibraryFilter::default(),
        TrackSort::Title,
        SortOrder::Asc,
        Page::new(0, 50),
    )?;
    if resume {
        let s = core.player().snapshot();
        println!(
            "{:>6} ms  restored {:?} at {} ms ({:?}); play",
            t0.elapsed().as_millis(),
            s.current.as_ref().map(|c| c.item.meta.title.clone()),
            core.player().position_ms(),
            s.playback
        );
        core.player()
            .command(tonearm_app::PlayerCommand::Play)
            .map_err(|e| e.message)?;
    } else {
        println!(
            "{:>6} ms  {} tracks; play",
            t0.elapsed().as_millis(),
            tracks.len()
        );
        core.play_tracks(&tracks, 0)?;
    }
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        let s = core.player().snapshot();
        let st = core.player().stats();
        println!(
            "{:>6} ms  {:?} {:?} pos {} ms  out frames {} latency {} underruns {} xruns {} clock faults {} reconnects {}",
            t0.elapsed().as_millis(),
            s.playback,
            s.current.as_ref().map(|c| c.item.meta.title.clone()),
            core.player().position_ms(),
            st.as_ref().map_or(0, |x| x.frames_out),
            st.as_ref().map_or(0, |x| x.latency_frames),
            st.as_ref().map_or(0, |x| x.underruns),
            st.as_ref().map_or(0, |x| x.device_xruns),
            st.as_ref().map_or(0, |x| x.clock_faults),
            st.as_ref().map_or(0, |x| x.output_reconnects),
        );
        std::thread::sleep(Duration::from_millis(250));
    }
    core.shutdown();
    Ok(())
}
