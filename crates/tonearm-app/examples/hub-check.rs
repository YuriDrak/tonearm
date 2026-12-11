//! Live check against a real hub (e.g. the Orange Pi): two throwaway
//! instances on this machine pair with the hub, register through their
//! uplinks, and one controls the other **only through the hub's relay**.
//!
//! ```text
//! hub-check pair DIR NAME HUB_ADDR CODE   # once per instance, with a fresh hub code
//! hub-check run DIR_A DIR_B               # registry + relayed control
//! hub-check leave DIR                     # unpair a throwaway at the hub
//! hub-check handoff DIR ADDR CODE MUSIC   # direct pairing + play there
//! ```

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tonearm_app::remote::{RemoteConfig, RemoteService};
use tonearm_app::{AppConfig, AppCore, PlayerCommand, PlayerOptions};
use tonearm_playback::output::NullOutput;

type R<T> = Result<T, Box<dyn std::error::Error>>;

fn instance(dir: &Path, name: &str) -> R<(AppCore, RemoteService)> {
    let core = AppCore::open(
        AppConfig {
            data_dir: dir.to_owned(),
            player: PlayerOptions::default(),
        },
        Box::new(NullOutput::new(44_100)),
    )?;
    // Keep the saved hub address; only override what a throwaway needs.
    let mut cfg: RemoteConfig = std::fs::read(dir.join("remote.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    cfg.name = name.to_owned();
    cfg.port = 0;
    cfg.discovery = false;
    let remote = RemoteService::start(core.player().clone(), dir, Some(cfg))?;
    Ok((core, remote))
}

fn wait(what: &str, secs: u64, f: impl Fn() -> bool) -> R<Duration> {
    let t = Instant::now();
    while !f() {
        if t.elapsed() > Duration::from_secs(secs) {
            return Err(format!("timed out: {what}").into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(t.elapsed())
}

fn main() -> R<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["handoff", dir, addr, code, music] => {
            // Pairs directly with a player (e.g. `tonearmd --player`), plays
            // this instance's library and moves playback there.
            let (core, r) = instance(Path::new(dir), "Check controller")?;
            core.add_music_folder(Path::new(music))?;
            core.scan(false, &Default::default(), &mut |_| {})?;
            let tracks = core.library().tracks(
                &Default::default(),
                tonearm_core::model::TrackSort::Title,
                tonearm_core::model::SortOrder::Asc,
                tonearm_core::model::Page::new(0, 50),
            )?;
            println!("controller library: {} tracks", tracks.len());
            core.play_tracks(&tracks, 0)?;
            let player = r.pair(addr, code)?;
            let id = player.id.ok_or("player has no id")?;
            let t = Instant::now();
            let target = r.control(&id)?;
            println!("direct session to {} in {:?}", target.name(), t.elapsed());
            r.play_there(&target)?;
            let took = wait("playing there", 10, || {
                target.state().is_some_and(|s| {
                    s.playback == tonearm_remote::model::Playback::Playing && s.current.is_some()
                })
            })?;
            let s = target.state().unwrap();
            println!(
                "playing on {} after {took:?}: {:?}",
                target.name(),
                s.current.map(|c| c.item.meta.title)
            );
            std::thread::sleep(Duration::from_secs(2));
            println!("position there: {} ms", target.position_ms());
            target.command(PlayerCommand::Next)?;
            std::thread::sleep(Duration::from_millis(500));
            println!(
                "after next: {:?}",
                target
                    .state()
                    .and_then(|s| s.current)
                    .map(|c| c.item.meta.title)
            );
            target.command(PlayerCommand::Pause)?;
            r.forget(&id);
            println!("OK");
        }
        ["leave", dir] => {
            // Unpairs a throwaway instance at the hub (hub.forget on itself).
            let (_core, r) = instance(Path::new(dir), "leaving")?;
            wait("hub session", 10, || {
                r.devices().iter().any(|d| d.is_hub && d.online)
            })?;
            let hub = r
                .devices()
                .into_iter()
                .find(|d| d.is_hub)
                .and_then(|d| d.id)
                .ok_or("no hub")?;
            r.forget(&hub);
            println!("{} left the hub", r.device_id());
        }
        ["pair", dir, name, hub, code] => {
            let (_core, r) = instance(Path::new(dir), name)?;
            let d = r.pair(hub, code)?;
            r.set_hub(Some((*hub).to_owned()));
            println!(
                "{name} ({}) paired with {} (hub: {})",
                r.device_id(),
                d.name,
                d.is_hub
            );
            std::fs::write(
                Path::new(dir).join("remote.json"),
                serde_json::to_vec_pretty(&r.config())?,
            )?;
            r.shutdown();
        }
        ["run", a_dir, b_dir] => {
            let (_a, ra) = instance(Path::new(a_dir), "Check A")?;
            let (b, rb) = instance(Path::new(b_dir), "Check B")?;
            let bid = rb.device_id();
            let t = wait("both uplinks online", 15, || {
                matches!(
                    ra.hub_status(),
                    Some(tonearm_remote::hub::UplinkStatus::Online)
                ) && matches!(
                    rb.hub_status(),
                    Some(tonearm_remote::hub::UplinkStatus::Online)
                ) && ra.hub_connected()
            })?;
            println!("uplinks online after {t:?}");
            if !ra
                .devices()
                .iter()
                .any(|d| d.id.as_ref() == Some(&bid) && d.paired)
            {
                let code = rb.open_pairing();
                ra.pair(&format!("127.0.0.1:{}", rb.port()), &code)?;
                println!("A paired with B");
            }
            wait("B online in the hub registry", 15, || {
                ra.devices()
                    .iter()
                    .any(|d| d.id.as_ref() == Some(&bid) && d.online)
            })?;
            for d in ra.devices() {
                println!(
                    "  registry: {:<12} online={} paired={} hub={} addr={:?}",
                    d.name, d.online, d.paired, d.is_hub, d.addr
                );
            }
            let t0 = Instant::now();
            let ctl = Arc::new(ra.control_via_hub(&bid)?);
            println!(
                "relayed session to {} opened in {:?}",
                ctl.name(),
                t0.elapsed()
            );
            let mut rtts = Vec::new();
            for v in [0.25, 0.5, 0.75] {
                let t = Instant::now();
                ctl.command(PlayerCommand::SetVolume {
                    volume: Some(v),
                    delta: None,
                })?;
                rtts.push(t.elapsed());
                wait("B applies the volume", 5, || {
                    (b.player().snapshot().volume - v).abs() < 1e-9
                })?;
            }
            println!("relayed commands applied on B; round trips {rtts:?}");
            wait("A's mirror follows B", 5, || {
                ctl.state().is_some_and(|s| (s.volume - 0.75).abs() < 1e-9)
            })?;
            println!("A's mirror shows B's state (volume 0.75)");
            println!("OK");
        }
        _ => {
            return Err(
                "usage: hub-check pair DIR NAME HUB CODE | hub-check run DIR_A DIR_B".into(),
            );
        }
    }
    Ok(())
}
