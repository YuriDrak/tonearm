//! Renders the desktop UI offscreen (software renderer) over a generated
//! fixture library and writes one PNG per page. Used to check layouts without
//! a display:
//!
//! ```text
//! cargo run -p tonearm-desktop --example snapshot -- OUT_DIR
//! ```

use slint::Rgb8Pixel;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter};
use slint::{ComponentHandle, Model, PhysicalSize, WindowSize};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tonearm_app::{AppConfig, AppCore, PlayerOptions};
use tonearm_playback::output::NullOutput;
use tonearm_testkit::{Tags, track};

const W: u32 = 1280;
const H: u32 = 800;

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

fn render(window: &MinimalSoftwareWindow, path: &Path) {
    let PhysicalSize {
        width: w,
        height: h,
    } = window.size();
    render_sized(window, path, w, h);
}

fn render_sized(window: &MinimalSoftwareWindow, path: &Path, width: u32, height: u32) {
    // Let timers (player refresh) and layout settle.
    for _ in 0..3 {
        slint::platform::update_timers_and_animations();
        std::thread::sleep(Duration::from_millis(100));
    }
    slint::platform::update_timers_and_animations();
    window.request_redraw();
    let mut buf = vec![Rgb8Pixel::default(); (width * height) as usize];
    window.draw_if_needed(|r| {
        r.render(&mut buf, width as usize);
    });
    let bytes: Vec<u8> = buf.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    let file = std::io::BufWriter::new(std::fs::File::create(path).expect("create png"));
    let mut enc = png::Encoder::new(file, width, height);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .and_then(|mut w| w.write_image_data(&bytes))
        .expect("write png");
    println!("wrote {}", path.display());
}

/// Album, artist, year, track titles, cover colours (top, bottom).
type Fixture = (
    &'static str,
    &'static str,
    u32,
    &'static [&'static str],
    [u8; 3],
    [u8; 3],
);

/// A cover: a diagonal two-tone gradient (encoded as PNG).
fn cover(top: [u8; 3], bottom: [u8; 3]) -> Vec<u8> {
    let (w, h) = (240u32, 240u32);
    let mut data = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            let t = (x + y) as f32 / (w + h) as f32;
            for c in 0..3 {
                data.push((top[c] as f32 * (1.0 - t) + bottom[c] as f32 * t) as u8);
            }
        }
    }
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .and_then(|mut wr| wr.write_image_data(&data))
        .expect("encode cover");
    out
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out = std::path::PathBuf::from(std::env::args().nth(1).ok_or("usage: snapshot OUT_DIR")?);
    std::fs::create_dir_all(&out)?;

    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    window.set_size(PhysicalSize::new(W, H));
    slint::platform::set_platform(Box::new(Offscreen {
        window: window.clone(),
        start: Instant::now(),
    }))
    .map_err(|e| format!("{e:?}"))?;
    tonearm_desktop::set_inline_mode();

    let dir = tempfile::tempdir()?;
    let music = dir.path().join("music");
    // Fictional albums; covers are generated gradients.
    let albums: [Fixture; 10] = [
        (
            "Blue Hours",
            "Mira Sand",
            2019,
            &[
                "Morning Static",
                "Paper Boats",
                "Low Tide",
                "Harbour Lights",
            ],
            [32, 74, 140],
            [12, 22, 48],
        ),
        (
            "Northern Lines",
            "The Quiet Arc",
            2022,
            &["Signal", "Long Exposure", "Kestrel"],
            [210, 120, 40],
            [90, 30, 20],
        ),
        (
            "Copper Sky",
            "Mira Sand",
            2015,
            &["Copper Sky", "Afterglow", "Dust", "Ninety Days"],
            [196, 98, 52],
            [60, 20, 40],
        ),
        (
            "Glasshouse",
            "Orchard Radio",
            2021,
            &["Glasshouse", "Fern", "Condensation"],
            [70, 150, 100],
            [20, 50, 40],
        ),
        (
            "Small Hours",
            "Lena Ward",
            2018,
            &["Small Hours", "Kitchen Light"],
            [230, 200, 120],
            [140, 90, 40],
        ),
        (
            "Slow Rivers",
            "Delta Choir",
            2012,
            &["Source", "Meander", "Estuary"],
            [40, 110, 130],
            [10, 30, 40],
        ),
        (
            "Neon Rain",
            "Kaito Mori",
            2023,
            &["Neon Rain", "Last Train"],
            [200, 40, 120],
            [40, 10, 60],
        ),
        (
            "Field Notes",
            "Orchard Radio",
            2017,
            &["Field Notes", "Clover"],
            [150, 160, 60],
            [50, 60, 20],
        ),
        (
            "Velvet Static",
            "The Quiet Arc",
            2020,
            &["Velvet", "Static"],
            [120, 60, 160],
            [30, 20, 60],
        ),
        (
            "Lantern",
            "Lena Ward",
            2024,
            &["Lantern", "Paper Moon", "Ember"],
            [240, 150, 60],
            [120, 40, 20],
        ),
    ];
    for (album, artist, year, titles, top, bottom) in albums {
        for (i, t) in titles.iter().enumerate() {
            let mut tags = Tags::basic(t, artist, album);
            tags.track = Some(i as u32 + 1);
            tags.year = Some(year);
            let path = track(
                &music,
                &format!("{album}/{:02}.flac", i + 1),
                1.0 + i as f64 * 0.5,
                &tags,
            );
            if i == 0 {
                tonearm_testkit::embed_cover(&path, &cover(top, bottom))?;
            }
        }
    }
    let core = Arc::new(AppCore::open(
        AppConfig {
            data_dir: dir.path().join("data"),
            player: PlayerOptions::default(),
        },
        Box::new(NullOutput::new(44_100)),
    )?);
    core.add_music_folder(&music)?;
    core.scan(false, &Default::default(), &mut |_| {})?;

    let remote = Arc::new(tonearm_app::remote::RemoteService::start(
        core.player().clone(),
        &dir.path().join("data"),
        Some(tonearm_app::remote::RemoteConfig {
            name: "Studio desk".into(),
            port: 0,
            discovery: false,
            ..Default::default()
        }),
    )?);
    let ui = tonearm_desktop::build(core.clone(), Some(remote), None)?;
    let w = &ui.window;
    w.show()?;
    let theme = w.global::<tonearm_desktop::Theme>();
    theme.set_reduce_motion(true);

    // Play something so Home, the bar and Now Playing have content.
    let first = w.get_albums().row_data(0).ok_or("no albums")?;
    w.invoke_open_album(first.id);
    w.invoke_play_track(1);
    std::thread::sleep(Duration::from_millis(300));
    w.invoke_toggle();
    w.invoke_show_home();
    for scheme in [1, 2] {
        theme.set_scheme(scheme);
        let tag = if scheme == 1 { "light" } else { "dark" };
        w.invoke_show_home();
        render(&window, &out.join(format!("01-home-{tag}.png")));
        w.invoke_show_albums();
        render(&window, &out.join(format!("02-albums-{tag}.png")));
        let a = w.get_albums().row_data(2).ok_or("no albums")?;
        w.invoke_open_album(a.id);
        render(&window, &out.join(format!("03-album-{tag}.png")));
        w.invoke_show_artists();
        render(&window, &out.join(format!("04-artists-{tag}.png")));
        let ar = w.get_artists().row_data(0).ok_or("no artists")?;
        w.invoke_open_artist(ar.id);
        render(&window, &out.join(format!("05-artist-{tag}.png")));
        w.invoke_show_all_tracks();
        w.invoke_show_queue();
        render(&window, &out.join(format!("06-tracks-queue-{tag}.png")));
        w.set_queue_open(false);
        w.set_now_playing_open(true);
        render(&window, &out.join(format!("07-now-playing-{tag}.png")));
        w.set_now_playing_open(false);
        w.invoke_show_folders();
        render(&window, &out.join(format!("08-sources-{tag}.png")));
        w.invoke_show_devices();
        w.invoke_allow_pairing();
        render(&window, &out.join(format!("09-devices-{tag}.png")));
        w.invoke_show_settings();
        render(&window, &out.join(format!("10-settings-{tag}.png")));
        if scheme == 1 {
            core.set_dsp_output("cpal:Speakers", "Speakers")?;
        }
        w.invoke_show_sound();
        render(&window, &out.join(format!("11-sound-{tag}.png")));
        {
            let g = w.global::<tonearm_desktop::DspUi>();
            g.invoke_flag("graphic.enabled".into(), true);
            for (i, db) in [
                (0, 4.0),
                (1, 3.0),
                (2, 1.5),
                (5, -2.5),
                (7, 2.0),
                (8, 3.5),
                (9, 5.0),
            ] {
                g.invoke_band(i, db);
            }
            render(&window, &out.join(format!("11b-eq-on-{tag}.png")));
            g.invoke_eq_flat();
            g.invoke_flag("graphic.enabled".into(), false);
        }
    }
    // Narrow window (rail) and 200 % text.
    theme.set_scheme(1);
    window.set_size(PhysicalSize::new(820, 640));
    w.window()
        .set_size(WindowSize::Physical(PhysicalSize::new(820, 640)));
    w.invoke_show_albums();
    render(&window, &out.join("12-narrow-albums.png"));
    window.set_size(PhysicalSize::new(W, H));
    w.window()
        .set_size(WindowSize::Physical(PhysicalSize::new(W, H)));
    theme.set_text_scale(2.0);
    let a = w.get_albums().row_data(0).ok_or("no albums")?;
    w.invoke_open_album(a.id);
    render(&window, &out.join("13-album-text-200.png"));
    core.shutdown();
    Ok(())
}
