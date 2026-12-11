//! `tonearmd`: the always-on home daemon.
//!
//! * **Hub** (always): registry, state cache and relay for the other devices
//!   (PROTOCOL.md §16), advertised on the LAN.
//! * **Player** (`--player`, feature `player`): plays through the board's
//!   audio output, controllable like any other device.
//!
//! Pairing: run `tonearmd pair` on the hub's machine (it talks to the running
//! daemon over a private socket) and enter the printed code on the device.
//! The first start also opens a window. SIGUSR1 still works.

mod control;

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

const USAGE: &str = "usage: tonearmd [options]          run the hub
       tonearmd pair [MINUTES]          new pairing code from the running hub
       tonearmd devices                 devices paired with the hub
       tonearmd forget ID               remove a device from the hub
       tonearmd status                  is the hub running, and where

options (also as environment variables):
  --data-dir DIR     state directory   TONEARMD_DATA_DIR  (default: $XDG_DATA_HOME/tonearmd)
  --name NAME        shown to devices  TONEARMD_NAME      (default: hostname)
  --port PORT        TCP port          TONEARMD_PORT      (default: 47130)
  --no-discovery     no mDNS advert    TONEARMD_DISCOVERY=0
                     address to show   TONEARMD_ADDRESS   (default: LAN IP and port)
  --pair [MINUTES]   open a pairing window at start (the first start always does)
  --player           also play audio (needs the `player` feature)
  --music DIR        library folder for --player (repeatable)
";

/// `tonearmd pair|devices|forget|status`: ask the running daemon.
fn client(args: &[String]) -> Option<Result<(), String>> {
    let cmd = args.first()?.as_str();
    if !matches!(cmd, "pair" | "devices" | "forget" | "status") {
        return None;
    }
    let mut dir: Option<PathBuf> = std::env::var_os("TONEARMD_DATA_DIR").map(PathBuf::from);
    let mut rest: Vec<&str> = Vec::new();
    let mut it = args[1..].iter();
    while let Some(a) = it.next() {
        if a == "--data-dir" {
            dir = it.next().map(PathBuf::from);
        } else {
            rest.push(a);
        }
    }
    let line = std::iter::once(cmd)
        .chain(rest)
        .collect::<Vec<_>>()
        .join(" ");
    let sockets = control::candidates(dir.as_deref(), &default_data_dir());
    Some(control::send(&sockets, &line).map(|out| print!("{out}")))
}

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
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let mut a = Args {
        data_dir: env("TONEARMD_DATA_DIR").map_or_else(default_data_dir, PathBuf::from),
        name: env("TONEARMD_NAME").unwrap_or_else(hostname),
        port: match env("TONEARMD_PORT") {
            Some(p) => p.parse().map_err(|e| format!("TONEARMD_PORT: {e}"))?,
            None => tonearm_remote::DEFAULT_PORT,
        },
        pair_minutes: None,
        discovery: !matches!(
            env("TONEARMD_DISCOVERY").as_deref(),
            Some("0" | "false" | "no")
        ),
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
    let hub = backend.clone();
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
        println!("{}", pairing_text(&code, mins, server.local_addr().port()));
    }
    #[cfg(unix)]
    let mut requests = {
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        match control::server::listen(&args.data_dir, tx) {
            Ok(()) => tracing::info!(
                socket = %args.data_dir.join(control::SOCKET).display(),
                "control socket ready (tonearmd pair, devices, forget, status)"
            ),
            Err(e) => tracing::warn!(error = %e, "no control socket: use SIGUSR1 to pair"),
        }
        rx
    };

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
                    println!("{}", pairing_text(&code, 10, server.local_addr().port()));
                    tracing::info!("pairing window opened");
                }
                Some((req, reply)) = requests.recv() => {
                    let answer = answer(req, &server, &hub, args);
                    let _ = reply.send(answer);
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

/// The address devices should enter: this machine's LAN IP (no packet is
/// sent; the OS only picks the outgoing interface).
fn lan_ip() -> Option<std::net::IpAddr> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    s.local_addr()
        .ok()
        .map(|a| a.ip())
        .filter(|ip| !ip.is_loopback())
}

fn pairing_text(code: &str, minutes: u64, port: u16) -> String {
    let shown = format!(
        "{} {}",
        &code[..code.len().min(3)],
        &code[code.len().min(3)..]
    );
    // TONEARMD_ADDRESS: what devices should enter (Docker without host
    // networking, a DNS name, a reverse proxy...).
    let addr = std::env::var("TONEARMD_ADDRESS")
        .ok()
        .filter(|a| !a.is_empty())
        .or_else(|| lan_ip().map(|ip| format!("{ip}:{port}")))
        .unwrap_or_else(|| format!("<this machine's IP>:{port}"));
    format!(
        "Pairing code: {shown}\n\
         Valid for {minutes} minutes; it pairs one device.\n\
         On the device: Devices → Pair by address → {addr}, then this code."
    )
}

/// Answers a control-socket request (see `control`).
fn answer<B: PlayerBackend>(
    req: control::Request,
    server: &PlayerServer<HubBackend<B>>,
    hub: &HubBackend<B>,
    args: &Args,
) -> String {
    use control::Request;
    match req {
        Request::Pair { minutes } => {
            let code = server.open_pairing_window(Duration::from_secs(minutes * 60));
            tracing::info!(minutes, "pairing window opened from the control socket");
            format!(
                "{}\n",
                pairing_text(&code, minutes, server.local_addr().port())
            )
        }
        Request::Devices => {
            let devices = hub.devices();
            if devices.is_empty() {
                return "No devices paired yet. Run `tonearmd pair` and enter the code on a device.\n".into();
            }
            let mut out = String::new();
            for d in devices {
                out.push_str(&format!(
                    "{}  {:<24} {:<8} {:<8} {}\n",
                    d.id,
                    d.name,
                    if d.online { "online" } else { "offline" },
                    format!("{:?}", d.kind).to_lowercase(),
                    d.addrs.first().map(String::as_str).unwrap_or("")
                ));
            }
            out
        }
        Request::Forget { id } => match tonearm_remote::DeviceId::parse(&id) {
            Some(id) => {
                hub.forget(&id);
                format!("Removed {id}. It must pair again to use the hub.\n")
            }
            None => format!("error: not a device id: {id}\n"),
        },
        Request::Status => {
            let devices = hub.devices();
            format!(
                "Tonearm hub \"{}\" running, port {}, data in {}\n{} paired devices, {} online\n",
                args.name,
                server.local_addr().port(),
                args.data_dir.display(),
                devices.len(),
                devices.iter().filter(|d| d.online).count()
            )
        }
    }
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
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if let Some(r) = client(&raw) {
        return r.map_err(|e| {
            eprintln!("tonearmd: {e}");
            std::process::exit(1)
        });
    }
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
