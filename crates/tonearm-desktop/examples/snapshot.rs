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
use slint::{ComponentHandle, Model, PhysicalSize};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tonearm_app::{AppConfig, AppCore, PlayerOptions};
use tonearm_playback::output::NullOutput;
use tonearm_testkit::{Tags, track};

const W: u32 = 1100;
const H: u32 = 720;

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
    // Let timers (player refresh) and layout settle.
    for _ in 0..3 {
        slint::platform::update_timers_and_animations();
        std::thread::sleep(Duration::from_millis(100));
    }
    slint::platform::update_timers_and_animations();
    window.request_redraw();
    let mut buf = vec![Rgb8Pixel::default(); (W * H) as usize];
    window.draw_if_needed(|r| {
        r.render(&mut buf, W as usize);
    });
    let bytes: Vec<u8> = buf.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    let file = std::io::BufWriter::new(std::fs::File::create(path).expect("create png"));
    let mut enc = png::Encoder::new(file, W, H);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .and_then(|mut w| w.write_image_data(&bytes))
        .expect("write png");
    println!("wrote {}", path.display());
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
    let albums = [
        (
            "Blue Hours",
            "Mira Sand",
            2019,
            ["Morning Static", "Paper Boats", "Low Tide"].as_slice(),
        ),
        (
            "Northern Lines",
            "The Quiet Arc",
            2022,
            ["Signal", "Long Exposure"].as_slice(),
        ),
        (
            "Copper Sky",
            "Mira Sand",
            2015,
            ["Copper Sky", "Afterglow", "Dust", "Ninety Days"].as_slice(),
        ),
    ];
    for (album, artist, year, titles) in albums {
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
                tonearm_testkit::embed_cover(&path, &tonearm_testkit::png_image(300, 300))?;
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
    let ui = tonearm_desktop::build(
        core.clone(),
        Some(remote),
        Some("Scan done: 9 files, 9 added".into()),
    )?;
    let w = &ui.window;
    w.show()?;
    render(&window, &out.join("1-albums.png"));

    let first = w.get_albums().row_data(0).ok_or("no albums")?;
    w.invoke_open_album(first.id);
    w.invoke_play_track(1);
    std::thread::sleep(Duration::from_millis(400));
    render(&window, &out.join("2-album.png"));

    w.invoke_show_artists();
    render(&window, &out.join("3-artists.png"));
    w.invoke_show_queue();
    render(&window, &out.join("4-queue.png"));
    w.invoke_show_folders();
    render(&window, &out.join("5-folders.png"));
    w.invoke_search("sky".into());
    render(&window, &out.join("6-search.png"));
    w.invoke_show_devices();
    w.invoke_allow_pairing();
    render(&window, &out.join("7-devices.png"));
    core.set_dsp_output("cpal:Speakers", "Speakers")?;
    w.invoke_show_sound();
    {
        use slint::ComponentHandle;
        let g = w.global::<tonearm_desktop::DspUi>();
        g.invoke_preset(1);
        g.invoke_peq_add();
        g.invoke_flag("comp.on".into(), true);
        g.invoke_save_profile_as("Warm".into());
    }
    render(&window, &out.join("8-sound.png"));
    core.shutdown();
    Ok(())
}
