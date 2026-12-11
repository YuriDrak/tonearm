//! UI smoke test: drives the real window offscreen over a fixture library and
//! checks what each page shows (one test: a process can set the platform once).

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter};
use slint::{ComponentHandle, Model, PhysicalSize};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tonearm_app::{AppConfig, AppCore, PlayerOptions};
use tonearm_playback::output::NullOutput;
use tonearm_testkit::{Tags, track};

struct Offscreen {
    window: Rc<MinimalSoftwareWindow>,
    start: Instant,
}

impl Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }
    fn duration_since_start(&self) -> Duration {
        self.start.elapsed()
    }
}

fn settle() {
    for _ in 0..4 {
        slint::platform::update_timers_and_animations();
        std::thread::sleep(Duration::from_millis(80));
    }
}

#[test]
fn browse_play_and_queue() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    window.set_size(PhysicalSize::new(900, 600));
    slint::platform::set_platform(Box::new(Offscreen {
        window: window.clone(),
        start: Instant::now(),
    }))
    .unwrap();
    tonearm_desktop::set_inline_mode();

    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("music");
    for (album, artist, n) in [("A1", "Ar1", 3), ("A2", "Ar2", 2)] {
        for i in 0..n {
            let mut tags = Tags::basic(&format!("{album} song {i}"), artist, album);
            tags.track = Some(i + 1);
            track(&music, &format!("{album}/{i}.flac"), 2.0, &tags);
        }
    }
    let core = Arc::new(
        AppCore::open(
            AppConfig {
                data_dir: dir.path().join("data"),
                player: PlayerOptions::default(),
            },
            Box::new(NullOutput::new(44_100)),
        )
        .unwrap(),
    );

    // First start without folders: the folders page is shown.
    let ui = tonearm_desktop::build(core.clone(), None, None).unwrap();
    let w = &ui.window;
    w.show().unwrap();
    assert_eq!(w.get_page(), 4);
    w.invoke_add_folder(music.to_string_lossy().as_ref().into());
    assert_eq!(w.get_folders().row_count(), 1);
    assert_eq!(w.get_albums().row_count(), 2, "scan ran and albums loaded");
    assert_eq!(w.get_artists().row_count(), 2);

    // A Subsonic server added from the Sources page is synced at once.
    let srv_file = dir.path().join("srv.flac");
    tonearm_testkit::write_audio(&srv_file, &tonearm_testkit::Audio::secs(1.0)).unwrap();
    let fake = tonearm_testkit::servers::subsonic(
        vec![tonearm_testkit::servers::FakeSong {
            id: "r1".into(),
            title: "Remote song".into(),
            artist: "Ar3".into(),
            album: "Remote album".into(),
            album_id: "ra".into(),
            track: 1,
            duration_s: 1,
            folder: "1".into(),
            file: srv_file,
        }],
        "ann",
        "pw",
        Default::default(),
    );
    w.invoke_add_source(
        0,
        "".into(),
        fake.base_url.as_str().into(),
        "ann".into(),
        "bad".into(),
    );
    assert!(
        w.get_status().contains("wrong username or password"),
        "{}",
        w.get_status()
    );
    w.invoke_add_source(
        0,
        "Home server".into(),
        fake.base_url.as_str().into(),
        "ann".into(),
        "pw".into(),
    );
    w.invoke_show_folders();
    assert_eq!(w.get_sources().row_count(), 1);
    let src = w.get_sources().row_data(0).unwrap();
    assert!(src.detail.contains("1 tracks"), "{}", src.detail);
    assert_eq!(
        w.get_albums().row_count(),
        3,
        "the server's album joins the library"
    );
    w.invoke_remove_source(src.id);
    assert_eq!(w.get_sources().row_count(), 0);
    w.invoke_show_albums();
    assert_eq!(w.get_albums().row_count(), 2);

    w.invoke_show_all_tracks();
    assert_eq!(w.get_page(), 2);
    assert!(w.get_tracks_all());
    assert_eq!(w.get_tracks().row_count(), 5);

    let a1 = w.get_albums().iter().find(|a| a.title == "A1").unwrap();
    w.invoke_open_album(a1.id);
    assert!(!w.get_tracks_all());
    assert_eq!(w.get_tracks().row_count(), 3);
    assert_eq!(w.get_tracks().row_data(0).unwrap().title, "A1 song 0");

    w.invoke_play_track(1);
    settle();
    assert_eq!(w.get_np_title(), "A1 song 1");
    assert!(w.get_playing());
    assert_eq!(w.get_queue().row_count(), 3);
    assert!(w.get_queue().row_data(1).unwrap().current);

    // Play next from another album, then remove it from the queue.
    w.invoke_search("A2".into());
    assert_eq!(w.get_tracks().row_count(), 2);
    w.invoke_queue_track(0, true);
    settle();
    let q = w.get_queue();
    assert_eq!(q.row_count(), 4);
    assert_eq!(q.row_data(2).unwrap().title, "A2 song 0");
    w.invoke_queue_remove(q.row_data(2).unwrap().uid);
    settle();
    assert_eq!(w.get_queue().row_count(), 3);

    w.invoke_toggle();
    settle();
    assert!(!w.get_playing());
    w.invoke_cycle_repeat();
    w.invoke_toggle_shuffle();
    settle();
    assert_eq!(w.get_repeat(), 1);
    assert!(w.get_shuffle());

    // Playlists: save the queue, open it, export and import it back, delete.
    w.invoke_save_queue_playlist("Evening".into());
    w.invoke_show_playlists();
    assert_eq!(w.get_page(), 6);
    assert_eq!(w.get_playlists().row_count(), 1);
    let pl = w.get_playlists().row_data(0).unwrap();
    assert_eq!(pl.name, "Evening");
    w.invoke_open_playlist(pl.id);
    assert_eq!(w.get_page(), 2);
    assert_eq!(w.get_tracks().row_count(), 3);
    let exported = dir.path().join("evening.m3u8");
    w.invoke_export_playlist(pl.id, exported.to_string_lossy().as_ref().into());
    assert!(
        std::fs::read_to_string(&exported)
            .unwrap()
            .starts_with("#EXTM3U")
    );
    w.invoke_import_playlist(exported.to_string_lossy().as_ref().into());
    assert_eq!(w.get_playlists().row_count(), 2);
    assert!(
        w.get_status().contains("3 tracks matched"),
        "{}",
        w.get_status()
    );
    w.invoke_delete_playlist(pl.id);
    assert_eq!(w.get_playlists().row_count(), 1);

    w.invoke_queue_clear();
    settle();
    assert_eq!(w.get_queue().row_count(), 0);
    assert_eq!(w.get_np_title(), "");

    // Sound page: every edit is applied and stored.
    w.invoke_show_sound();
    assert_eq!(w.get_page(), 7);
    let g = w.global::<tonearm_desktop::DspUi>();
    assert_eq!(g.get_bands().row_count(), 10);
    let titles: Vec<String> = g
        .get_sections()
        .iter()
        .map(|s| s.title.to_string())
        .collect();
    assert!(titles.contains(&"Compressor".to_owned()), "{titles:?}");
    g.invoke_layout(3);
    assert_eq!(g.get_bands().row_count(), 31);
    g.invoke_band(0, 4.0);
    assert_eq!(
        g.get_bands().row_data(0).unwrap().gain,
        4.0,
        "the handle stays where it was released"
    );
    assert!(
        g.get_bands().row_data(0).unwrap().x < 0.01,
        "20 Hz band at the left"
    );
    assert!(g.get_curve_fill().ends_with('Z'));
    g.invoke_num("speed".into(), 1.5);
    g.invoke_flag("lim.on".into(), true);
    g.invoke_choice("rg.mode".into(), 1);
    g.invoke_peq_add();
    g.invoke_peq_edit(0, "freq".into(), "250 Hz".into());
    g.invoke_peq_edit(0, "gain".into(), "abc".into());
    assert!(
        w.get_status().contains("not a number"),
        "{}",
        w.get_status()
    );
    let s = core.dsp_state().unwrap();
    assert_eq!(s.config.graphic.gains_db.len(), 31);
    assert_eq!(s.config.graphic.gains_db[0], 4.0);
    assert_eq!(s.speed, 1.5);
    assert!(s.config.limiter.enabled);
    assert_eq!(s.config.parametric.filters[0].freq_hz, 250.0);
    assert!(!g.get_curve().is_empty());
    g.invoke_eq_flat();
    assert!(
        core.dsp_state()
            .unwrap()
            .config
            .graphic
            .gains_db
            .iter()
            .all(|g| *g == 0.0),
        "Flat sets every band to 0 dB"
    );
    assert_eq!(g.get_bands().row_data(0).unwrap().gain, 0.0);
    g.invoke_band(0, 4.0);
    g.invoke_save_profile_as("Mine".into());
    assert!(g.get_profile_text().contains("Mine"));
    g.invoke_num("tone.bass".into(), 3.0);
    assert!(
        g.get_profile_text().contains("modified"),
        "{}",
        g.get_profile_text()
    );
    let autoeq = dir.path().join("ParametricEQ.txt");
    std::fs::write(
        &autoeq,
        "Preamp: -4 dB\nFilter 1: ON PK Fc 100 Hz Gain 3 dB Q 1\n",
    )
    .unwrap();
    g.invoke_import_autoeq(autoeq.to_string_lossy().as_ref().into());
    assert!(
        w.get_status().contains("Imported 1 filters"),
        "{}",
        w.get_status()
    );
    assert_eq!(g.get_peq().row_count(), 1);
    g.invoke_reset();
    assert_eq!(g.get_peq().row_count(), 0);

    // Home, detail headers, album order, play album, saved appearance.
    w.invoke_show_home();
    assert_eq!(w.get_page(), 8);
    assert_eq!(w.get_recent_added().row_count(), 2);
    let a1 = w.get_albums().iter().find(|a| a.title == "A1").unwrap();
    w.invoke_open_album(a1.id);
    assert_eq!(w.get_detail_kind(), 1);
    assert_eq!(w.get_tracks_title(), "A1");
    assert!(
        w.get_detail_subtitle().starts_with("Ar1 · 3 tracks"),
        "{}",
        w.get_detail_subtitle()
    );
    assert_eq!(w.get_back_page(), 8, "Back returns to Home");
    w.invoke_play_album(a1.id);
    settle();
    assert_eq!(w.get_np_album(), "A1");
    assert_eq!(w.get_np_title(), "A1 song 0");
    w.invoke_show_artists();
    let ar2 = w.get_artists().iter().find(|a| a.name == "Ar2").unwrap();
    w.invoke_open_artist(ar2.id);
    assert_eq!(w.get_detail_kind(), 2);
    assert_eq!(w.get_detail_albums().row_count(), 1);
    assert_eq!(w.get_tracks().row_count(), 2);
    w.invoke_show_all_tracks();
    assert_eq!(w.get_detail_kind(), 0, "plain list has no header");
    w.invoke_set_album_sort(1);
    let titles: Vec<String> = w.get_albums().iter().map(|a| a.title.to_string()).collect();
    assert_eq!(titles, ["A1", "A2"]);
    assert_eq!(w.get_album_sort(), 1);
    w.invoke_show_queue();
    assert!(w.get_queue_open());
    let theme = w.global::<tonearm_desktop::Theme>();
    theme.set_scheme(2);
    theme.set_text_scale(1.5);
    w.invoke_appearance_changed();
    let saved = std::fs::read_to_string(dir.path().join("data/desktop-ui.json")).unwrap();
    assert!(
        saved.contains("\"scheme\": 2") && saved.contains("1.5"),
        "{saved}"
    );
    assert!(saved.contains("\"album_sort\": 1"), "{saved}");
    core.shutdown();
}
