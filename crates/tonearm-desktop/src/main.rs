//! `tonearm`: the desktop app.

use slint::ComponentHandle;
use std::path::PathBuf;
use std::sync::Arc;
use tonearm_app::{AppConfig, AppCore, PlayerOptions};
use tonearm_playback::output::{NullOutput, Output};

fn open_output() -> (Box<dyn Output>, Option<String>) {
    match tonearm_playback::output::CpalOutput::open_default() {
        Ok(o) => {
            tracing::info!(device = %o.device_name(), rate = o.sample_rate(), "audio output");
            (Box::new(o), None)
        }
        Err(e) => {
            tracing::warn!(error = %e, "no audio device; playing silently");
            (
                Box::new(NullOutput::new(48_000)),
                Some(format!("No audio device ({e}); playing silently")),
            )
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let mut data_dir = AppConfig::default_data_dir();
    let mut add_folders = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--data-dir" => data_dir = args.next().ok_or("--data-dir needs a path")?.into(),
            "--add-folder" => add_folders.push(PathBuf::from(
                args.next().ok_or("--add-folder needs a path")?,
            )),
            "-h" | "--help" => {
                println!("usage: tonearm [--data-dir DIR] [--add-folder DIR]...");
                return Ok(());
            }
            other => return Err(format!("unknown argument {other}").into()),
        }
    }

    let (output, warning) = open_output();
    let core = Arc::new(AppCore::open(
        AppConfig {
            data_dir,
            player: PlayerOptions::default(),
        },
        output,
    )?);
    for f in &add_folders {
        core.add_music_folder(f)?;
    }
    let ui = tonearm_desktop::build(core.clone(), warning)?;
    ui.window.run()?;
    core.shutdown();
    Ok(())
}
