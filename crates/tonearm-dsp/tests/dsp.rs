//! Integration tests for the processing chain (spec A16 §9).

use tonearm_dsp::biquad::{Biquad, Coefs, FilterKind, Width};
use tonearm_dsp::chain::{Plan, Processor, Stage, chain};
use tonearm_dsp::config::*;
use tonearm_dsp::limiter::{Limiter, LimiterParams};
use tonearm_dsp::stretch::Tempo;
use tonearm_testkit::signal;

const RATE: u32 = 48_000;
const LSB24: f32 = 1.0 / 8_388_608.0;

/// Steady-state gain (dB) of `out` relative to a unit sine at `freq`, by
/// I/Q correlation over whole cycles after `skip` frames (channel 0).
fn measured_db(out: &[f32], channels: usize, freq: f64, skip: usize) -> f64 {
    let rate = f64::from(RATE);
    let period = rate / freq;
    let cycles = ((out.len() / channels - skip) as f64 / period)
        .floor()
        .max(1.0);
    let n = (cycles * period) as usize;
    let (mut i_sum, mut q_sum) = (0f64, 0f64);
    for k in 0..n {
        let idx = skip + k;
        let w = 2.0 * std::f64::consts::PI * freq * idx as f64 / rate;
        let x = f64::from(out[idx * channels]);
        i_sum += x * w.sin();
        q_sum += x * w.cos();
    }
    let amp = 2.0 * (i_sum * i_sum + q_sum * q_sum).sqrt() / n as f64;
    20.0 * amp.log10()
}

#[test]
fn every_filter_matches_its_analytic_response() {
    let cases = [
        (FilterKind::Peaking, 1000.0, 6.0, Width::Q(1.0)),
        (FilterKind::Peaking, 120.0, -9.0, Width::Q(4.0)),
        (FilterKind::LowShelf, 200.0, 5.0, Width::Q(0.7)),
        (FilterKind::LowShelf, 300.0, -6.0, Width::Slope(1.0)),
        (FilterKind::HighShelf, 5000.0, 4.0, Width::Slope(0.6)),
        (FilterKind::LowPass, 2000.0, 0.0, Width::Q(0.707)),
        (FilterKind::HighPass, 150.0, 0.0, Width::Q(1.2)),
        (FilterKind::BandPass, 1000.0, 0.0, Width::Q(2.0)),
        (FilterKind::Notch, 3000.0, 0.0, Width::Q(3.0)),
        (FilterKind::AllPass, 800.0, 0.0, Width::Q(0.9)),
    ];
    for (kind, f0, g, w) in cases {
        let c = Coefs::design(kind, f0, g, w, f64::from(RATE));
        for f in [60.0, 250.0, 700.0, 1000.0, 2400.0, 6100.0, 12_000.0] {
            let mut buf = signal::sine(RATE, 0.5, f, 1.0, 2);
            let mut bq = Biquad::new(c, 1);
            bq.process(&mut buf, 2);
            let expect = c.response_db(f, f64::from(RATE));
            if expect < -60.0 {
                continue; // deep notch / stop band: below what a 0.5 s measurement resolves
            }
            let got = measured_db(&buf, 2, f, RATE as usize / 10);
            assert!(
                (got - expect).abs() < 0.1,
                "{kind:?} f0={f0} at {f} Hz: measured {got:.3} dB, analytic {expect:.3} dB"
            );
        }
    }
}

#[test]
fn graphic_eq_and_tone_match_response_curve() {
    let mut cfg = DspConfig::default();
    cfg.graphic.enabled = true;
    cfg.graphic.gains_db = vec![3.0, -2.0, 0.0, 4.0, 0.0, -6.0, 2.0, 0.0, 5.0, -3.0];
    cfg.tone.bass_boost = 0.5;
    cfg.tone.treble_db = -3.0;
    cfg.preamp.gain_db = -4.0;
    let curve = tonearm_dsp::response_curve(&cfg, RATE, 24);
    let plan = Plan::compile(&cfg, RATE, false);
    for (f, db) in curve {
        let mut p = Processor::new(RATE);
        p.configure(&plan, true);
        let mut buf = signal::sine(RATE, 0.6, f64::from(f), 0.05, 2);
        p.process(&mut buf, 2);
        let got = measured_db(&buf, 2, f64::from(f), RATE as usize / 5) - 20.0 * 0.05f64.log10();
        assert!(
            (got - f64::from(db)).abs() < 0.1,
            "{f} Hz: measured {got:.3}, curve {db:.3}"
        );
    }
}

#[test]
fn crossfeed_matches_analytic_response() {
    let mut cfg = DspConfig::default();
    cfg.spatial.crossfeed.enabled = true;
    cfg.spatial.crossfeed.preset = CrossfeedPreset::Custom;
    cfg.spatial.crossfeed.cutoff_hz = 700.0;
    cfg.spatial.crossfeed.feed_db = 6.0;
    let plan = Plan::compile(&cfg, RATE, false);
    let k = f64::from(tonearm_dsp::spatial::crossfeed_k(6.0));
    let lp = Coefs::one_pole_lowpass(700.0, f64::from(RATE));
    for f in [50.0, 300.0, 700.0, 2000.0, 8000.0] {
        let mut p = Processor::new(RATE);
        p.configure(&plan, true);
        // Left only.
        let mono = signal::sine(RATE, 0.5, f, 1.0, 1);
        let mut buf: Vec<f32> = mono.iter().flat_map(|&s| [s, 0.0]).collect();
        p.process(&mut buf, 2);
        let (re, im) = lp.response(f, f64::from(RATE));
        // L' = L − k·LP(L), R' = k·LP(L)
        let ll = 20.0 * ((1.0 - k * re).powi(2) + (k * im).powi(2)).sqrt().log10();
        let rl = 20.0 * (k * (re * re + im * im).sqrt()).log10();
        let right: Vec<f32> = buf.chunks(2).map(|c| c[1]).collect();
        let got_l = measured_db(&buf, 2, f, RATE as usize / 10);
        let got_r = measured_db(&right, 1, f, RATE as usize / 10);
        assert!((got_l - ll).abs() < 0.1, "{f}: L {got_l} vs {ll}");
        assert!((got_r - rl).abs() < 0.1, "{f}: R {got_r} vs {rl}");
    }
}

#[test]
fn bypass_and_default_profile_are_bit_exact() {
    let input = signal::noise(RATE as usize, 0.9, 2, 7);
    for bypass in [true, false] {
        let mut busy = DspConfig::default();
        busy.graphic.enabled = true;
        busy.graphic.gains_db[3] = 6.0;
        let cfg = if bypass { busy } else { DspConfig::default() };
        let (_ctl, mut ch) = chain(RATE, &cfg, bypass);
        let mut buf = input.clone();
        for piece in buf.chunks_mut(512) {
            ch.process(piece, 2);
        }
        assert_eq!(buf, input, "bypass={bypass}");
    }
}

/// Each stage enabled with neutral settings stays within 1 LSB at 24 bits.
#[test]
fn neutral_stages_null_within_one_lsb() {
    let mut cases: Vec<(&str, DspConfig, usize)> = Vec::new();
    let mut c = DspConfig::default();
    c.graphic.enabled = true;
    cases.push(("graphic eq at 0 dB", c, 0));
    let mut c = DspConfig::default();
    c.graphic.enabled = true;
    c.graphic.set_layout(BandLayout::ThirtyOne, vec![]);
    cases.push(("31-band eq at 0 dB", c, 0));
    let mut c = DspConfig::default();
    c.parametric.enabled = true;
    c.parametric.filters = vec![PeqFilter::default(); 5];
    cases.push(("parametric 0 dB peaks", c, 0));
    let mut c = DspConfig::default();
    c.preamp.auto = true;
    cases.push(("auto preamp without eq", c, 0));
    let mut c = DspConfig::default();
    c.dynamics.compressor.enabled = true;
    c.dynamics.compressor.ratio = 1.0;
    cases.push(("compressor 1:1", c, 0));
    let mut c = DspConfig::default();
    c.dynamics.expander.enabled = true;
    c.dynamics.expander.ratio = 1.0;
    cases.push(("expander 1:1", c, 0));
    let mut c = DspConfig::default();
    c.spatial.width = 1.0;
    c.spatial.balance = 0.0;
    cases.push(("width 1, balance 0", c, 0));
    let mut c = DspConfig::default();
    c.limiter.enabled = true;
    c.limiter.ceiling_db = 0.0;
    c.limiter.lookahead_ms = 2.0;
    let lat = chain(RATE, &c, false).1.latency();
    cases.push(("limiter under its ceiling", c, lat));

    // Program material under the limiter ceiling (−6 dBFS peak).
    let input = signal::noise(RATE as usize / 2, 0.5, 2, 3);
    for (name, cfg, delay) in cases {
        let (_ctl, mut ch) = chain(RATE, &cfg, false);
        let mut buf = input.clone();
        for piece in buf.chunks_mut(256 * 2) {
            ch.process(piece, 2);
        }
        let frames = input.len() / 2;
        let mut worst = 0f32;
        for i in delay..frames {
            for c in 0..2 {
                worst = worst.max((buf[i * 2 + c] - input[(i - delay) * 2 + c]).abs());
            }
        }
        assert!(worst <= LSB24, "{name}: off by {worst:e}");
    }
}

#[test]
fn crossfeed_on_mono_material_is_bit_exact() {
    let mut cfg = DspConfig::default();
    cfg.spatial.crossfeed.enabled = true;
    let input = signal::sine(RATE, 0.3, 440.0, 0.7, 2);
    let (_c, mut ch) = chain(RATE, &cfg, false);
    let mut buf = input.clone();
    ch.process(&mut buf, 2);
    assert_eq!(buf, input);
}

/// High-quality 4× true-peak meter (independent of the limiter's own).
fn true_peak(buf: &[f32], channels: usize) -> f32 {
    const L: usize = 64; // input taps per phase
    let mut peak = 0f32;
    let h: Vec<f64> = (0..4 * L)
        .map(|i| {
            let c = (4 * L) as f64 / 2.0;
            let x = (i as f64 - c) / 4.0;
            let s = if x == 0.0 {
                1.0
            } else {
                (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x)
            };
            let w = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / (4 * L) as f64).cos();
            s * w
        })
        .collect();
    let frames = buf.len() / channels;
    for c in 0..channels {
        let x: Vec<f64> = (0..frames)
            .map(|i| f64::from(buf[i * channels + c]))
            .collect();
        for n in L..frames {
            for k in 0..4 {
                let mut acc = 0.0;
                for j in 0..L {
                    acc += x[n - j] * h[4 * j + k];
                }
                peak = peak.max(acc.abs() as f32);
            }
            peak = peak.max(x[n].abs() as f32);
        }
    }
    peak
}

#[test]
fn limiter_never_exceeds_ceiling_true_peak() {
    let rate = RATE as f64;
    // fs/4 sine at 45° phase: sample peaks 0.707 of the true peak.
    let mut tricky: Vec<f32> = (0..RATE as usize)
        .flat_map(|i| {
            let s =
                1.8 * (std::f64::consts::PI * 0.5 * i as f64 + std::f64::consts::FRAC_PI_4).sin();
            [s as f32, (s * 0.5) as f32]
        })
        .collect();
    // Bursts of loud noise (band-limited to 20 kHz like program material) and a fast sweep.
    let mut noise = signal::noise(RATE as usize / 2, 3.0, 2, 11);
    let lp = Coefs::design(
        FilterKind::LowPass,
        20_000.0,
        0.0,
        Width::Q(std::f64::consts::FRAC_1_SQRT_2),
        rate,
    );
    for _ in 0..4 {
        Biquad::new(lp, 1).process(&mut noise, 2);
    }
    tricky.extend(noise);
    tricky.extend(signal::sweep(RATE, 1.0, 20.0, 20_000.0, 2.5, 2));
    let _ = rate;
    for ceiling_db in [-1.0f32, -3.0, 0.0] {
        let ceiling = 10f32.powf(ceiling_db / 20.0);
        let mut lim = Limiter::new(480, 1);
        lim.configure(
            LimiterParams {
                enabled: true,
                ceiling,
                release: tonearm_dsp::util::time_coef(50.0, RATE),
                lookahead: 240,
            },
            true,
        );
        let mut buf = tricky.clone();
        for piece in buf.chunks_mut(256 * 2) {
            lim.process(piece, 2);
        }
        let tp = true_peak(&buf, 2);
        assert!(
            tp <= ceiling,
            "ceiling {ceiling_db} dBTP: true peak {:.3} dBTP",
            20.0 * tp.log10()
        );
    }
}

/// Max |second difference| relative to the signal amplitude: a pure sine at
/// `f` has at most (2πf/fs)²; a click shows up as a spike far above it.
fn roughness(buf: &[f32], channels: usize, skip: usize) -> f32 {
    let x: Vec<f32> = buf.chunks(channels).map(|c| c[0]).collect();
    let peak = x[skip..].iter().fold(0f32, |a, b| a.max(b.abs()));
    let mut worst = 0f32;
    for i in skip.max(2)..x.len() {
        worst = worst.max((x[i] - 2.0 * x[i - 1] + x[i - 2]).abs());
    }
    worst / peak
}

#[test]
fn sweeping_parameters_does_not_click() {
    let f = 500.0;
    let limit = 1.5 * (2.0 * std::f32::consts::PI * f / RATE as f32).powi(2);
    type Sweep = fn(&mut DspConfig, f32);
    let sweeps: [(&str, Sweep); 6] = [
        ("graphic band gain", |c, t| {
            c.graphic.enabled = true;
            c.graphic.gains_db[5] = -12.0 + 24.0 * t;
        }),
        ("preamp", |c, t| c.preamp.gain_db = -20.0 * t),
        ("peq frequency", |c, t| {
            c.parametric.enabled = true;
            c.parametric.filters = vec![PeqFilter {
                gain_db: 9.0,
                q: 2.0,
                freq_hz: 200.0 * 10f32.powf(t),
                ..PeqFilter::default()
            }];
        }),
        ("balance", |c, t| c.spatial.balance = -1.0 + 2.0 * t),
        ("compressor threshold", |c, t| {
            c.dynamics.compressor.enabled = true;
            c.dynamics.compressor.threshold_db = -40.0 * t;
        }),
        ("profile switch every 0.1 s", |c, t| {
            // Structural changes: stages on and off.
            let step = (t * 10.0) as u32;
            c.graphic.enabled = step.is_multiple_of(2);
            c.graphic.gains_db[2] = 6.0;
            c.spatial.crossfeed.enabled = step.is_multiple_of(3);
            c.dynamics.compressor.enabled = step.is_multiple_of(4);
        }),
    ];
    for (name, apply) in sweeps {
        let mut cfg = DspConfig::default();
        apply(&mut cfg, 0.0);
        let (mut ctl, mut ch) = chain(RATE, &cfg, false);
        let mut buf = signal::sine(RATE, 1.0, f64::from(f), 0.2, 2);
        let blocks = buf.len() / 512;
        for (b, piece) in buf.chunks_mut(512).enumerate() {
            let mut c = DspConfig::default();
            apply(&mut c, b as f32 / blocks as f32);
            ctl.set(&c, false);
            ch.process(piece, 2);
        }
        let r = roughness(&buf, 2, 4800);
        assert!(r < limit, "{name}: roughness {r:.5} > {limit:.5}");
    }
}

#[test]
fn bypass_toggle_is_gapless() {
    let mut cfg = DspConfig::default();
    cfg.graphic.enabled = true;
    cfg.graphic.gains_db[4] = 8.0;
    let (mut ctl, mut ch) = chain(RATE, &cfg, false);
    let mut buf = signal::sine(RATE, 1.0, 500.0, 0.2, 2);
    for (b, piece) in buf.chunks_mut(512).enumerate() {
        ctl.set(&cfg, (b / 10) % 2 == 1);
        ch.process(piece, 2);
    }
    // No dropouts: every 10 ms window keeps signal.
    for w in buf.chunks(960) {
        assert!(w.iter().any(|s| s.abs() > 0.1));
    }
    let limit = 1.5 * (2.0 * std::f32::consts::PI * 500.0 / RATE as f32).powi(2);
    assert!(roughness(&buf, 2, 0) < limit);
}

fn stretch_all(t: &mut Tempo, input: &[f32], channels: usize) -> Vec<f32> {
    let mut out = Vec::new();
    let mut tmp = vec![0f32; 4096 * channels];
    let mut pos = 0;
    while pos < input.len() {
        let end = (pos + 256 * channels).min(input.len());
        let mut piece = &input[pos..end];
        while !piece.is_empty() {
            let n = t.push(piece);
            piece = &piece[n * channels..];
            pos += n * channels;
            let k = t.pull(&mut tmp);
            out.extend_from_slice(&tmp[..k * channels]);
            if n == 0 && k == 0 {
                panic!("stalled");
            }
        }
    }
    loop {
        let k = t.pull(&mut tmp);
        if k == 0 {
            break;
        }
        out.extend_from_slice(&tmp[..k * channels]);
    }
    out
}

/// Frequency by zero crossings over a window (channel 0).
fn zc_freq(x: &[f32], channels: usize, start: usize, len: usize) -> f64 {
    let s: Vec<f32> = x
        .chunks(channels)
        .skip(start)
        .take(len)
        .map(|c| c[0])
        .collect();
    let mut crossings = Vec::new();
    for i in 1..s.len() {
        if s[i - 1] < 0.0 && s[i] >= 0.0 {
            let frac = s[i - 1] / (s[i - 1] - s[i]);
            crossings.push(i as f64 - 1.0 + f64::from(frac));
        }
    }
    let (a, b) = (crossings[0], crossings[crossings.len() - 1]);
    (crossings.len() - 1) as f64 / ((b - a) / f64::from(RATE))
}

#[test]
fn speed_changes_duration_not_pitch() {
    let (secs, f0, f1) = (6.0, 200.0, 2000.0);
    let input = signal::sweep(RATE, secs, f0, f1, 0.5, 2);
    for speed in [0.5f32, 0.8, 1.5, 2.0, 3.0] {
        let mut t = Tempo::new(RATE, 2);
        t.set(speed, 0.0);
        let out = stretch_all(&mut t, &input, 2);
        let expect = input.len() as f64 / f64::from(speed);
        let ratio = out.len() as f64 / expect;
        assert!(
            (ratio - 1.0).abs() < 0.02,
            "speed {speed}: {} frames, expected {expect:.0}",
            out.len() / 2
        );
        // Pitch: at output time τ the sweep is at input time τ·speed.
        for tau in [1.0f64, 2.0] {
            let t_in = tau * f64::from(speed);
            if t_in > secs - 0.5 {
                continue;
            }
            let start = (tau * f64::from(RATE)) as usize;
            let got = zc_freq(&out, 2, start, RATE as usize / 25);
            let want = signal::sweep_freq(secs, f0, f1, t_in + 0.02 * f64::from(speed));
            assert!(
                (got / want - 1.0).abs() < 0.04,
                "speed {speed} at {tau}s: {got:.1} Hz, want {want:.1}"
            );
        }
    }
}

#[test]
fn pitch_shifts_frequency_keeps_duration() {
    let input = signal::sine(RATE, 3.0, 440.0, 0.5, 2);
    for (semis, speed) in [(12.0f32, 1.0f32), (-12.0, 1.0), (7.0, 1.25), (-5.0, 0.75)] {
        let mut t = Tempo::new(RATE, 2);
        t.set(speed, semis);
        let out = stretch_all(&mut t, &input, 2);
        let expect = input.len() as f64 / f64::from(speed);
        assert!(
            (out.len() as f64 / expect - 1.0).abs() < 0.02,
            "{semis} st @ {speed}x: duration {} vs {expect}",
            out.len()
        );
        let got = zc_freq(&out, 2, RATE as usize / 2, RATE as usize / 2);
        let want = 440.0 * 2f64.powf(f64::from(semis) / 12.0);
        assert!(
            (got / want - 1.0).abs() < 0.01,
            "{semis} st: {got:.1} Hz vs {want:.1}"
        );
    }
}

#[test]
fn stage_list_covers_the_chain_order() {
    assert_eq!(
        Stage::ALL,
        [
            Stage::Preamp,
            Stage::Eq,
            Stage::Dynamics,
            Stage::Spatial,
            Stage::Boost,
            Stage::Limiter
        ]
    );
}
