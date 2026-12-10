//! `tonearmd`: the always-on home daemon.
//!
//! * **Hub** (always): registry, state cache and relay for the other devices
//!   (PROTOCOL.md §16), advertised on the LAN.
//! * **Player** (`--player`, feature `player`): plays through the board's
//!   audio output, controllable like any other device.
//!
//! On first start, or with `--pair`, a pairing window opens and the code is
//! printed: enter it on a device's Devices page. A code pairs one device; send
//! SIGUSR1 to a running daemon to open a new window.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tonearm_remote::backend::PlayerBackend;
use tonearm_remote::hub::{HubBackend, NoPlayer};
use tonearm_remote::model::{DeviceKind, Role};
use tonearm_remote::relay::RelayTable;
use tonearm_remote::server::{PlayerServer, ServerConfig};
use tonearm_remote::store::{FilePeerStore, load_identity};
use tonearm_remote::trust::PeerStore;

const USAGE: &str = "usage: tonearmd [options]

  --data-dir DIR     state directory (default: $XDG_DATA_HOME/tonearmd)
  --name NAME        name shown to other devices (default: hostname)
  --port PORT        TCP port (default: 47130)
  --pair [MINUTES]   open a pairing window now (default 10 minutes)
  --no-discovery     do not advertise on the LAN (mDNS)
  --player           also play audio (needs the `player` feature)
  --music DIR        library folder for --player (repeatable)
";

#[derive(Debug)]
struct Args {
    data_dir: PathBuf,
    name: String,
    port: u16,
    pair_minutes: Option<u64>,
    discovery: bool,
    player: bool,
    music: Vec<PathBuf>,
}

fn default_data_dir() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("/var/lib"))
        .join("tonearmd")
}

fn hostname() -> String {
    std::fs::read_to_string("/etc/hostname")
        .map(|s| s.trim().to_owned())
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Home hub".into())
}

fn parse() -> Result<Args, String> {
    let mut a = Args {
        data_dir: default_data_dir(),
        name: hostname(),
        port: tonearm_remote::DEFAULT_PORT,
        pair_minutes: None,
        discovery: true,
        player: false,
        music: Vec::new(),
    };
    let mut it = std::env::args().skip(1).peekable();
    while let Some(arg) = it.next() {
        let mut value = |what: &str| it.next().ok_or(format!("{what} needs a value"));
        match arg.as_str() {
            "--data-dir" => a.data_dir = value("--data-dir")?.into(),
            "--name" => a.name = value("--name")?,
            "--port" => {
                a.port = value("--port")?
                    .parse()
                    .map_err(|e| format!("--port: {e}"))?
            }
            "--pair" => {
                let mins = match it.peek() {
                    Some(v) if !v.starts_with("--") => it
                        .next()
                        .unwrap()
                        .parse()
                        .map_err(|e| format!("--pair: {e}"))?,
                    _ => 10,
                };
                a.pair_minutes = Some(mins);
            }
            "--no-discovery" => a.discovery = false,
            "--player" => a.player = true,
            "--music" => a.music.push(value("--music")?.into()),
            "-h" | "--help" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument {other}\n\n{USAGE}")),
        }
    }
    if a.player && !cfg!(feature = "player") {
        return Err("this build has no player (feature `player` disabled)".into());
    }
    Ok(a)
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

/// Serves `backend` as hub until a shutdown signal.
async fn serve<B: PlayerBackend>(
    args: &Args,
    backend: Arc<HubBackend<B>>,
    peers: Arc<FilePeerStore>,
    relays: Arc<RelayTable>,
    identity: tonearm_remote::Identity,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut cfg = ServerConfig::new(identity.clone(), args.name.clone());
    cfg.kind = DeviceKind::Headless;
    cfg.roles = if args.player {
        vec![Role::Hub, Role::Player]
    } else {
        vec![Role::Hub]
    };
    cfg.bind = std::net::SocketAddr::from(([0, 0, 0, 0], args.port));
    cfg.relay = Some(relays);
    let server = PlayerServer::start(cfg, backend, peers.clone()).await?;
    tracing::info!(
        id = %identity.device_id(),
        name = %args.name,
        addr = %server.local_addr(),
        "hub ready"
    );

    let first_run = peers.list().is_empty();
    let pairing = args.pair_minutes.or(first_run.then_some(10));
    if let Some(mins) = pairing {
        let code = server.open_pairing_window(Duration::from_secs(mins * 60));
        println!("Pairing code: {code}  (valid {mins} minutes; enter it on each device)");
    }

    let _advert = if args.discovery {
        tonearm_remote::discovery::advertise(tonearm_remote::discovery::AdvertiseInfo {
            id: identity.device_id(),
            name: args.name.clone(),
            port: server.local_addr().port(),
            player: args.player,
            controller: false,
            hub: true,
            pairing_open: pairing.is_some(),
        })
        .map_err(|e| tracing::warn!(error = %e, "mDNS advertise failed"))
        .ok()
    } else {
        None
    };

    // SIGUSR1 opens a new pairing window on a running daemon:
    //   systemctl --user kill -s USR1 tonearmd   (or: pkill -USR1 tonearmd)
    #[cfg(unix)]
    {
        let mut usr1 =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::user_defined1())?;
        let shutdown = shutdown_signal();
        tokio::pin!(shutdown);
        loop {
            tokio::select! {
                _ = &mut shutdown => break,
                _ = usr1.recv() => {
                    let code = server.open_pairing_window(Duration::from_secs(600));
                    println!("Pairing code: {code}  (valid 10 minutes; enter it on each device)");
                    tracing::info!("pairing window opened");
                }
            }
        }
    }
    #[cfg(not(unix))]
    shutdown_signal().await;
    tracing::info!("shutting down");
    server.shutdown().await;
    Ok(())
}

#[cfg(feature = "player")]
fn open_player(args: &Args) -> Result<tonearm_app::AppCore, Box<dyn std::error::Error>> {
    use tonearm_playback::output::{CpalOutput, NullOutput, Output};
    let output: Box<dyn Output> = match CpalOutput::open_default() {
        Ok(o) => {
            tracing::info!(device = %o.device_name(), "audio output");
            Box::new(o)
        }
        Err(e) => {
            tracing::warn!(error = %e, "no audio device; playing silently");
            Box::new(NullOutput::new(48_000))
        }
    };
    let core = tonearm_app::AppCore::open(
        tonearm_app::AppConfig {
            data_dir: args.data_dir.join("player"),
            player: tonearm_app::PlayerOptions {
                uid_prefix: "pi-".into(),
                ..Default::default()
            },
        },
        output,
    )?;
    for m in &args.music {
        core.add_music_folder(m)?;
    }
    if !args.music.is_empty() || !core.music_folders()?.is_empty() {
        let r = core.scan(false, &Default::default(), &mut |_| {})?;
        tracing::info!(
            files = r.files_found,
            added = r.added,
            removed = r.removed,
            "library scanned"
        );
    }
    Ok(core)
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let args = parse()?;
    std::fs::create_dir_all(&args.data_dir)?;
    let identity = load_identity(&args.data_dir.join("remote-identity"))?;
    let peers = Arc::new(FilePeerStore::open(args.data_dir.join("remote-peers.json")));
    let relays = RelayTable::new();

    #[cfg(feature = "player")]
    if args.player {
        let core = tokio::task::block_in_place(|| open_player(&args))?;
        let backend = HubBackend::new(core.player().clone(), peers.clone(), relays.clone());
        let r = serve(&args, backend, peers, relays, identity).await;
        core.shutdown();
        return r;
    }
    let backend = HubBackend::new(NoPlayer::new(), peers.clone(), relays.clone());
    serve(&args, backend, peers, relays, identity).await
}
