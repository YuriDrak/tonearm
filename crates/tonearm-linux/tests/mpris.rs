//! MPRIS over a real D-Bus session bus, driven like `playerctl` would.
//!
//! Needs a session bus. Runs only when `TONEARM_DBUS_TESTS=1`, under a private
//! bus: `TONEARM_DBUS_TESTS=1 dbus-run-session -- cargo test -p tonearm-linux`.

use futures_util::StreamExt;
use mpris_server::zbus::{Connection, OwnedVariant, Proxy};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tonearm_app::{AppConfig, AppCore, Playback, PlayerOptions, Repeat};
use tonearm_core::model::{LibraryFilter, Page, SortOrder, TrackSort};
use tonearm_linux::mpris;
use tonearm_playback::output::NullOutput;
use tonearm_testkit::{Tags, track};

const DEST: &str = "org.mpris.MediaPlayer2.tonearm_test";
const PATH: &str = "/org/mpris/MediaPlayer2";

async fn wait(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !f() {
        assert!(Instant::now() < end, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn status(p: &Proxy<'_>) -> String {
    p.get_property::<String>("PlaybackStatus").await.unwrap()
}

async fn wait_status(p: &Proxy<'_>, want: &str) {
    let end = Instant::now() + Duration::from_secs(5);
    while status(p).await != want {
        assert!(Instant::now() < end, "timed out waiting for {want}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn control_and_properties_over_dbus() {
    if std::env::var("TONEARM_DBUS_TESTS").as_deref() != Ok("1") {
        eprintln!("skipped: set TONEARM_DBUS_TESTS=1 and run under dbus-run-session");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("music");
    for i in 0..3 {
        let tags = Tags::basic(&format!("Song {i}"), "Artist", "Album");
        track(&music, &format!("{i}.flac"), 5.0, &tags);
    }
    let core = AppCore::open(
        AppConfig {
            data_dir: dir.path().join("data"),
            player: PlayerOptions::default(),
        },
        Box::new(NullOutput::new(44_100)),
    )
    .unwrap();
    core.add_music_folder(&music).unwrap();
    core.scan(false, &Default::default(), &mut |_| {}).unwrap();
    let tracks = core
        .library()
        .tracks(
            &LibraryFilter::default(),
            TrackSort::Title,
            SortOrder::Asc,
            Page::new(0, 10),
        )
        .unwrap();

    let raised = Arc::new(AtomicBool::new(false));
    let r = raised.clone();
    let _handle = mpris::start(
        core.player().clone(),
        mpris::Options {
            bus_name: "tonearm_test".into(),
            identity: "Tonearm".into(),
            desktop_entry: "tonearm".into(),
            raise: Some(Arc::new(move || r.store(true, Ordering::SeqCst))),
            quit: None,
        },
    )
    .unwrap();

    let conn = Connection::session().await.unwrap();
    let root = Proxy::new(&conn, DEST, PATH, "org.mpris.MediaPlayer2")
        .await
        .unwrap();
    let player = Proxy::new(&conn, DEST, PATH, "org.mpris.MediaPlayer2.Player")
        .await
        .unwrap();
    assert_eq!(
        root.get_property::<String>("Identity").await.unwrap(),
        "Tonearm"
    );
    assert!(root.get_property::<bool>("CanRaise").await.unwrap());
    root.call_method("Raise", &()).await.unwrap();
    assert!(raised.load(Ordering::SeqCst));

    assert_eq!(status(&player).await, "Stopped");
    core.play_tracks(&tracks, 0).unwrap();
    wait_status(&player, "Playing").await;
    let md: HashMap<String, OwnedVariant> = player.get_property("Metadata").await.unwrap();
    assert_eq!(
        String::try_from(md["xesam:title"].clone()).unwrap(),
        "Song 0"
    );
    assert_eq!(
        i64::try_from(md["mpris:length"].clone()).unwrap(),
        5_000_000
    );

    // Media keys.
    player.call_method("PlayPause", &()).await.unwrap();
    wait("paused", || {
        core.player().snapshot().playback == Playback::Paused
    })
    .await;
    // The proxy's cache follows our PropertiesChanged signal.
    wait_status(&player, "Paused").await;
    player.call_method("Next", &()).await.unwrap();
    wait("song 1", || {
        core.player().snapshot().current.map(|c| c.item.meta.title) == Some("Song 1".into())
    })
    .await;
    let mut seeked = player.receive_signal("Seeked").await.unwrap();
    player.call_method("Seek", &(2_000_000i64,)).await.unwrap();
    wait("seeked", || core.player().position_ms() >= 2_000).await;
    // Clients (the KDE applet, playerctl) only re-read the position on Seeked.
    let msg = tokio::time::timeout(Duration::from_secs(5), seeked.next())
        .await
        .expect("Seeked signal")
        .unwrap();
    let at: i64 = msg.body().deserialize().unwrap();
    assert!((1_900_000..2_600_000).contains(&at), "Seeked at {at} us");
    // Position is never signalled; clients read it fresh (no proxy cache).
    let fresh = mpris_server::zbus::proxy::Builder::<Proxy<'_>>::new(&conn)
        .destination(DEST)
        .path(PATH)
        .interface("org.mpris.MediaPlayer2.Player")
        .cache_properties(mpris_server::zbus::proxy::CacheProperties::No)
        .build()
        .await
        .unwrap();
    let pos: i64 = fresh.get_property("Position").await.unwrap();
    assert!(pos >= 2_000_000, "{pos}");

    player.set_property("LoopStatus", "Track").await.unwrap();
    wait("repeat one", || {
        core.player().snapshot().repeat == Repeat::One
    })
    .await;
    player.set_property("Shuffle", true).await.unwrap();
    wait("shuffle", || core.player().snapshot().shuffle).await;
    player.set_property("Volume", 0.25f64).await.unwrap();
    wait("volume", || {
        (core.player().snapshot().volume - 0.25).abs() < 1e-9
    })
    .await;

    player.call_method("Stop", &()).await.unwrap();
    wait_status(&player, "Stopped").await;
    core.shutdown();
}
