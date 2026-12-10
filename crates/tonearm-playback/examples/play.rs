//! Plays files gaplessly on the default output device.
//!
//! ```text
//! cargo run -p tonearm-playback --example play -- [--crossfade MS] FILE...
//! ```

use std::sync::Arc;
use tonearm_playback::output::CpalOutput;
use tonearm_playback::{
    EndReason, Engine, EngineConfig, Event, FileOpener, PlayItem, PlayState, Transitions,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut transitions = Transitions::default();
    if args.first().map(String::as_str) == Some("--crossfade") && args.len() > 1 {
        let ms: u32 = args[1].parse()?;
        transitions = Transitions {
            crossfade: true,
            fade_in_ms: ms,
            fade_out_ms: ms,
            ..transitions
        };
        args.drain(..2);
    }
    if args.is_empty() {
        eprintln!("usage: play [--crossfade MS] FILE...");
        std::process::exit(2);
    }
    let items: Vec<PlayItem> = args
        .iter()
        .enumerate()
        .map(|(i, p)| PlayItem::file(i as u64, std::path::Path::new(p)))
        .collect();

    let output = CpalOutput::open_default()?;
    println!(
        "device: {} @ {} Hz",
        output.device_name(),
        tonearm_playback::output::Output::sample_rate(&output)
    );
    let cfg = EngineConfig {
        transitions,
        ..EngineConfig::default()
    };
    let (engine, events) = Engine::start(Box::new(output), Arc::new(FileOpener), cfg)?;
    engine.load(items[0].clone(), 0, true);

    // An unplayable file is skipped (the app's skip-on-error policy, reduced to its simplest form).
    let mut reloading = false;
    for e in events {
        match e {
            Event::NeedNext { after } => engine.set_next(items.get(after as usize + 1).cloned()),
            Event::TrackStarted { key } => {
                reloading = false;
                println!("▶ {}", args[key as usize]);
            }
            Event::Error { key, message } => eprintln!("✗ {}: {message}", args[key as usize]),
            Event::TrackEnded {
                key,
                reason: EndReason::Error,
                ..
            } => {
                reloading = match items.get(key as usize + 1) {
                    Some(next) => {
                        engine.load(next.clone(), 0, true);
                        true
                    }
                    None => false,
                };
            }
            Event::State(PlayState::Stopped) if !reloading => break,
            _ => {}
        }
    }
    println!("{:?}", engine.stats());
    engine.shutdown();
    Ok(())
}
