//! Manual test bench for the remote protocol.
//!
//! ```text
//! remote-demo player [--name NAME] [--port PORT] [--state DIR]   fake headless player (no audio)
//! remote-demo discover [--secs N]                                list players on the LAN
//! remote-demo pair     ADDR CODE [--state DIR]                   pair with a player
//! remote-demo status   ADDR [--state DIR]                        print state and queue
//! remote-demo add      ADDR COUNT [--state DIR]                  append COUNT demo tracks
//! remote-demo cmd      ADDR play|pause|toggle|stop|next|previous|vol <0..1>|seek <ms> [--state DIR]
//! remote-demo watch    ADDR [--state DIR]                        follow state changes
//! remote-demo transfer FROM_ADDR TO_ADDR [--state DIR]           move playback
//! ```
//!
//! `--state DIR` holds `identity` and `peers.json` (default `./remote-demo-state`).
//! The player prints a pairing code at start and every time you press Enter.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tonearm_remote::client::Controller;
use tonearm_remote::discovery::{AdvertiseInfo, DiscoveryEvent, advertise, browse};
use tonearm_remote::fake::FakePlayer;
use tonearm_remote::handoff::{TransferOptions, transfer};
use tonearm_remote::model::{
    DeviceKind, InsertAt, ItemMeta, MediaHint, MediaRef, NamedPosition, NewItem, Origin, Role,
    SourceRef,
};
use tonearm_remote::replica::{Apply, PlayerMirror};
use tonearm_remote::request::PlayerCommand;
use tonearm_remote::server::{PlayerServer, ServerConfig};
use tonearm_remote::trust::{PeerRecord, PeerStore};
use tonearm_remote::{DeviceId, Identity};

type AnyResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// JSON-file peer store, good enough for a demo.
#[derive(Debug)]
struct FileStore {
    path: PathBuf,
    peers: Mutex<HashMap<DeviceId, PeerRecord>>,
}

impl FileStore {
    fn open(dir: &Path) -> Self {
        let path = dir.join("peers.json");
        let peers = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Vec<PeerRecord>>(&b).ok())
            .unwrap_or_default()
            .into_iter()
            .map(|p| (p.id.clone(), p))
            .collect();
        FileStore {
            path,
            peers: Mutex::new(peers),
        }
    }
    fn save(&self, m: &HashMap<DeviceId, PeerRecord>) {
        let v: Vec<_> = m.values().collect();
        if let Ok(b) = serde_json::to_vec_pretty(&v) {
            let _ = std::fs::write(&self.path, b);
        }
    }
}

impl PeerStore for FileStore {
    fn get(&self, id: &DeviceId) -> Option<PeerRecord> {
        self.peers.lock().unwrap().get(id).cloned()
    }
    fn upsert(&self, peer: PeerRecord) {
        let mut m = self.peers.lock().unwrap();
        m.insert(peer.id.clone(), peer);
        self.save(&m);
    }
    fn remove(&self, id: &DeviceId) -> bool {
        let mut m = self.peers.lock().unwrap();
        let r = m.remove(id).is_some();
        self.save(&m);
        r
    }
    fn list(&self) -> Vec<PeerRecord> {
        self.peers.lock().unwrap().values().cloned().collect()
    }
}

fn load_identity(dir: &Path) -> AnyResult<Identity> {
    std::fs::create_dir_all(dir)?;
    let p = dir.join("identity");
    if let Some(id) = std::fs::read_to_string(&p)
        .ok()
        .and_then(|s| Identity::from_secret_string(s.trim()))
    {
        return Ok(id);
    }
    let id = Identity::generate();
    std::fs::write(&p, id.to_secret_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(id)
}

struct Args {
    pos: Vec<String>,
    opts: HashMap<String, String>,
}

fn parse_args() -> Args {
    let mut pos = Vec::new();
    let mut opts = HashMap::new();
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        if let Some(k) = a.strip_prefix("--") {
            opts.insert(k.to_owned(), it.next().unwrap_or_default());
        } else {
            pos.push(a);
        }
    }
    Args { pos, opts }
}

fn demo_item(n: usize) -> NewItem {
    NewItem {
        media: MediaRef {
            source: SourceRef {
                kind: "x-demo".into(),
                server: "demo".into(),
            },
            id: format!("demo-{n}"),
            hint: MediaHint::default(),
        },
        meta: ItemMeta {
            title: format!("Demo track {n}"),
            artist: Some("Demo artist".into()),
            duration_ms: Some(180_000),
            ..Default::default()
        },
        origin: Origin::User,
    }
}

#[tokio::main]
async fn main() -> AnyResult<()> {
    let args = parse_args();
    let dir = PathBuf::from(
        args.opts
            .get("state")
            .cloned()
            .unwrap_or_else(|| "remote-demo-state".into()),
    );
    let arg = |i: usize| {
        args.pos
            .get(i)
            .cloned()
            .ok_or_else(|| format!("missing argument {i}"))
    };
    match args.pos.first().map(String::as_str) {
        Some("player") => run_player(&args, &dir).await,
        Some("discover") => {
            let secs: u64 = args
                .opts
                .get("secs")
                .and_then(|s| s.parse().ok())
                .unwrap_or(3);
            let b = browse()?;
            let _ = tokio::time::timeout(Duration::from_secs(secs), async {
                while let Some(ev) = b.next().await {
                    if let DiscoveryEvent::Found(d) = ev {
                        println!(
                            "{}  {}  {}  pairing={}",
                            d.id.as_ref().map(|i| i.to_string()).unwrap_or("?".into()),
                            d.addr().unwrap_or_default(),
                            d.name,
                            d.pairing_open
                        );
                    }
                }
            })
            .await;
            Ok(())
        }
        Some(cmd) => {
            let ctl = Controller::new(
                load_identity(&dir)?,
                "remote-demo",
                Arc::new(FileStore::open(&dir)),
            );
            match cmd {
                "pair" => {
                    let s = ctl.pair(&arg(1)?, &arg(2)?).await?;
                    println!("paired with {} ({})", s.welcome().device.name, s.peer_id());
                }
                "status" => {
                    let s = ctl.connect(&arg(1)?).await?;
                    let mut m = PlayerMirror::default();
                    m.subscribe(&s).await?;
                    println!("{}", serde_json::to_string_pretty(&m.state.state())?);
                    for (i, it) in m.queue.items().iter().enumerate().take(20) {
                        println!("{i:>4}  {}  {}", it.uid, it.meta.title);
                    }
                }
                "add" => {
                    let s = ctl.connect(&arg(1)?).await?;
                    let n: usize = arg(2)?.parse()?;
                    let items: Vec<_> = (0..n).map(demo_item).collect();
                    for chunk in items.chunks(200) {
                        let at = InsertAt::Named(NamedPosition::End);
                        s.command(&PlayerCommand::QueueInsert {
                            at,
                            items: chunk.to_vec(),
                            if_version: None,
                        })
                        .await?;
                    }
                }
                "cmd" => {
                    let s = ctl.connect(&arg(1)?).await?;
                    let c = match arg(2)?.as_str() {
                        "play" => PlayerCommand::Play,
                        "pause" => PlayerCommand::Pause,
                        "toggle" => PlayerCommand::Toggle,
                        "stop" => PlayerCommand::Stop,
                        "next" => PlayerCommand::Next,
                        "previous" => PlayerCommand::Previous,
                        "vol" => PlayerCommand::SetVolume {
                            volume: Some(arg(3)?.parse()?),
                            delta: None,
                        },
                        "seek" => PlayerCommand::Seek {
                            position_ms: Some(arg(3)?.parse()?),
                            delta_ms: None,
                        },
                        other => return Err(format!("unknown command {other}").into()),
                    };
                    println!("{}", s.command(&c).await?);
                }
                "watch" => {
                    let mut s = ctl.connect(&arg(1)?).await?;
                    let mut m = PlayerMirror::default();
                    m.subscribe(&s).await?;
                    while let Some(ev) = s.next_event().await {
                        if m.on_event(&ev) == Apply::Resync {
                            m.subscribe(&s).await?;
                        }
                        if let Some(st) = m.state.state() {
                            let pos = st.position.position_at(s.player_now_ms(), None) / 1000;
                            let title = st
                                .current
                                .as_ref()
                                .map_or("-", |c| c.item.meta.title.as_str());
                            println!(
                                "v{} {:?} {title} @{pos}s vol={:.2}",
                                st.version, st.playback, st.volume
                            );
                        }
                    }
                }
                "transfer" => {
                    let from = ctl.connect(&arg(1)?).await?;
                    let to = ctl.connect(&arg(2)?).await?;
                    let r = transfer(&from, &to, &TransferOptions::default()).await?;
                    println!("{r:#?}");
                }
                other => return Err(format!("unknown subcommand {other}").into()),
            }
            Ok(())
        }
        None => {
            eprintln!("usage: see the doc comment at the top of examples/remote-demo.rs");
            Ok(())
        }
    }
}

async fn run_player(args: &Args, dir: &Path) -> AnyResult<()> {
    let identity = load_identity(dir)?;
    let name = args
        .opts
        .get("name")
        .cloned()
        .unwrap_or_else(|| "remote-demo player".into());
    let port: u16 = args
        .opts
        .get("port")
        .and_then(|p| p.parse().ok())
        .unwrap_or(tonearm_remote::DEFAULT_PORT);
    let mut cfg = ServerConfig::new(identity.clone(), &name);
    cfg.bind = ([0, 0, 0, 0], port).into();
    cfg.kind = DeviceKind::Headless;
    cfg.roles = vec![Role::Player];
    let fake = FakePlayer::new("d");
    let server = PlayerServer::start(cfg, fake, Arc::new(FileStore::open(dir))).await?;
    let mut ad = advertise(AdvertiseInfo {
        id: identity.device_id(),
        name: name.clone(),
        port: server.local_addr().port(),
        player: true,
        controller: false,
        hub: false,
        pairing_open: false,
    })
    .map_err(|e| format!("mDNS: {e}"))?;
    println!(
        "player {} ({}) listening on {}",
        name,
        identity.device_id(),
        server.local_addr()
    );
    let open = |ad: &mut tonearm_remote::discovery::Advertisement| {
        let code = server.open_pairing_window(Duration::from_secs(120));
        let _ = ad.set_pairing_open(true);
        println!("pairing code: {code}  (valid 120 s; press Enter for a new one, Ctrl-C to quit)");
    };
    open(&mut ad);
    let mut lines =
        tokio::io::AsyncBufReadExt::lines(tokio::io::BufReader::new(tokio::io::stdin()));
    loop {
        tokio::select! {
            l = lines.next_line() => match l? {
                Some(_) => open(&mut ad),
                None => std::future::pending::<()>().await,
            },
            _ = tokio::signal::ctrl_c() => break,
        }
    }
    server.shutdown().await;
    Ok(())
}
