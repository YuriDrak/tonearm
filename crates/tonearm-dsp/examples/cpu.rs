//! Per-stage CPU cost of the DSP chain.
//!
//! `cargo run --release -p tonearm-dsp --example cpu [seconds]`
//!
//! Prints, for each sample rate, the time each stage takes per second of
//! stereo audio (and as a percentage of real time, one core).

use std::time::Instant;
use tonearm_dsp::biquad::FilterKind;
use tonearm_dsp::chain::{Plan, Processor, Stage};
use tonearm_dsp::config::*;
use tonearm_dsp::silence::SilenceSkipper;
use tonearm_dsp::stretch::Tempo;

fn busy_profile() -> DspConfig {
    let mut c = DspConfig::default();
    c.preamp.gain_db = -3.0;
    c.preamp.auto = true;
    c.graphic.enabled = true;
    c.graphic.gains_db = vec![3.0, 2.0, -1.0, 0.5, -2.0, 1.0, 2.5, -3.0, 1.5, 4.0];
    c.parametric.enabled = true;
    c.parametric.filters = (0..10)
        .map(|i| PeqFilter {
            kind: if i == 0 {
                FilterKind::LowShelf
            } else {
                FilterKind::Peaking
            },
            freq_hz: 60.0 * 1.8f32.powi(i),
            gain_db: if i % 2 == 0 { 2.0 } else { -2.5 },
            q: 1.2,
            ..PeqFilter::default()
        })
        .collect();
    c.tone.bass_boost = 0.3;
    c.tone.treble_db = 2.0;
    c.dynamics.compressor.enabled = true;
    c.dynamics.expander.enabled = true;
    c.dynamics.gate.enabled = true;
    c.spatial.crossfeed.enabled = true;
    c.spatial.virtualizer = VirtualizerMode::Binaural;
    c.spatial.width = 1.2;
    c.spatial.balance = 0.1;
    c.boost_mb = 300.0;
    c.limiter.enabled = true;
    c
}

fn noise(frames: usize) -> Vec<f32> {
    let mut x = 12345u32;
    (0..frames * 2)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            0.25 * ((x as f32 / u32::MAX as f32) * 2.0 - 1.0)
        })
        .collect()
}

fn main() {
    let secs: f64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(10.0);
    let cfg = busy_profile();
    println!(
        "{} {} — {secs} s of stereo noise per rate, block 256 frames",
        std::env::consts::ARCH,
        std::env::consts::OS
    );
    println!(
        "{:<28} {:>8} {:>8} {:>8} {:>8}   (ms per second of audio; ÷ 10 = % of one core)",
        "stage", "44.1k", "48k", "96k", "192k"
    );
    let rates = [44_100u32, 48_000, 96_000, 192_000];
    let mut rows: Vec<(String, Vec<f64>)> = Vec::new();
    let mut add = |name: &str, col: usize, ms: f64| {
        if let Some(r) = rows.iter_mut().find(|r| r.0 == name) {
            r.1[col] = ms;
        } else {
            let mut v = vec![0.0; rates.len()];
            v[col] = ms;
            rows.push((name.to_owned(), v));
        }
    };
    for (col, &rate) in rates.iter().enumerate() {
        let frames = (f64::from(rate) * secs) as usize;
        let input = noise(frames);
        let plan = Plan::compile(&cfg, rate, false);
        let mut p = Processor::new(rate);
        p.configure(&plan, true);
        let mut buf = input.clone();
        let mut t = [0f64; 6];
        for block in buf.chunks_mut(512) {
            for (i, s) in Stage::ALL.iter().enumerate() {
                let t0 = Instant::now();
                p.run_stage(*s, block, 2);
                t[i] += t0.elapsed().as_secs_f64();
            }
        }
        let per_s = |x: f64| x * 1000.0 / secs;
        let labels = [
            "preamp",
            "eq (10 graphic+10 peq+2 tone)",
            "compressor+expander+gate",
            "crossfeed+virtualizer+width",
            "volume boost",
            "true-peak limiter",
        ];
        for (i, l) in labels.iter().enumerate() {
            add(l, col, per_s(t[i]));
        }
        add("chain total", col, per_s(t.iter().sum()));

        // 31-band graphic alone.
        let mut g = DspConfig::default();
        g.graphic.enabled = true;
        g.graphic.set_layout(BandLayout::ThirtyOne, vec![]);
        g.graphic.apply_preset(GraphicPreset::Loudness);
        let mut p31 = Processor::new(rate);
        p31.configure(&Plan::compile(&g, rate, false), true);
        let mut b = input.clone();
        let t0 = Instant::now();
        for block in b.chunks_mut(512) {
            p31.run_stage(Stage::Eq, block, 2);
        }
        add("eq 31-band graphic", col, per_s(t0.elapsed().as_secs_f64()));

        // Variable-rate stages.
        let mut sk = SilenceSkipper::new(rate);
        sk.set_enabled(true);
        let mut b = input.clone();
        let t0 = Instant::now();
        for block in b.chunks_mut(512) {
            sk.process(block, 2);
        }
        add("skip silence", col, per_s(t0.elapsed().as_secs_f64()));

        for (name, speed, semis) in [
            ("speed 1.5x (wsola)", 1.5f32, 0.0f32),
            ("speed 1.0x pitch +3 st", 1.0, 3.0),
        ] {
            let mut tempo = Tempo::new(rate, 2);
            tempo.set(speed, semis);
            let mut out = vec![0f32; 8192];
            let t0 = Instant::now();
            for block in input.chunks(512) {
                let mut piece = block;
                while !piece.is_empty() {
                    let n = tempo.push(piece);
                    piece = &piece[n * 2..];
                    while tempo.pull(&mut out) > 0 {}
                }
            }
            add(name, col, per_s(t0.elapsed().as_secs_f64()));
        }
    }
    for (name, v) in rows {
        print!("{name:<28}");
        for ms in v {
            print!(" {ms:>8.2}");
        }
        println!();
    }
}
