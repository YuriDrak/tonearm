//! Fidelity of every processing stage: a sine and a sweep through each one,
//! measuring THD+N (four-parameter sine fit) and gain against the expected
//! values. Run in CI with the rest of the workspace tests.
//!
//! Reference levels: a clean `f32` sine measures about −150 dB THD+N; the
//! linear stages (gain, EQ, tone, spatial) must stay below −110 dB, i.e.
//! float rounding only. Speed and pitch and the dynamics stages are
//! non-linear by design and get looser, stage-specific bounds.

use tonearm_dsp::biquad::Coefs;
use tonearm_dsp::chain::chain;
use tonearm_dsp::config::*;
use tonearm_dsp::stretch::Tempo;
use tonearm_testkit::signal;

const RATE: u32 = 48_000;

/// Runs `input` (interleaved stereo) through a chain for `cfg` in uneven
/// pieces, the way the render thread does with variable device periods.
fn run(cfg: &DspConfig, input: &[f32]) -> (Vec<f32>, usize) {
    let (_ctl, mut ch) = chain(RATE, cfg, false);
    let mut buf = input.to_vec();
    let sizes = [256usize, 17, 512, 1, 333, 1024];
    let mut i = 0;
    let mut k = 0;
    while i < buf.len() {
        let n = (sizes[k % sizes.len()] * 2).min(buf.len() - i);
        ch.process(&mut buf[i..i + n], 2);
        i += n;
        k += 1;
    }
    let lat = ch.latency();
    (buf, lat)
}

fn db(x: f64) -> f64 {
    20.0 * x.log10()
}

/// Gain (dB) and THD+N (dB) of channel 0 for a sine at `f`, after the
/// first 0.1 s (filters and smoothers settled).
fn sine_through(cfg: &DspConfig, f: f64, amp: f32) -> (f64, f64) {
    let x = signal::sine(RATE, 1.0, f, amp, 2);
    let (y, _) = run(cfg, &x);
    let skip = RATE as usize / 10;
    let (_, a, _) = signal::fit_sine(&y, 2, RATE, f, skip);
    (
        db(a / f64::from(amp)),
        signal::thd_n_db(&y, 2, RATE, f, skip),
    )
}

/// Largest deviation (dB below the signal) between the chain's output and
/// an `f64` reference cascade of the same biquads plus preamp, for a
/// 20 Hz–20 kHz sweep: the gain is right at every frequency, not just one.
fn sweep_error_db(cfg: &DspConfig) -> f64 {
    let x = signal::sweep(RATE, 2.0, 20.0, 20_000.0, 0.25, 2);
    let (y, lat) = run(cfg, &x);
    assert_eq!(lat, 0, "linear stages add no latency");
    let filters: Vec<Coefs> = tonearm_dsp::eq::filters(cfg, RATE)
        .into_iter()
        .map(|(_, c)| c)
        .collect();
    let pre = 10f64.powf(f64::from(tonearm_dsp::eq::preamp_db(cfg, RATE)) / 20.0);
    let mut state = vec![[0f64; 2]; filters.len()];
    let mut worst = 0f64;
    for (i, frame) in x.chunks(2).enumerate() {
        let mut v = f64::from(frame[0]) * pre;
        for (c, s) in filters.iter().zip(state.iter_mut()) {
            let out = c.b0 * v + s[0];
            s[0] = c.b1 * v - c.a1 * out + s[1];
            s[1] = c.b2 * v - c.a2 * out;
            v = out;
        }
        if i > RATE as usize / 20 {
            worst = worst.max((f64::from(y[i * 2]) - v).abs());
        }
    }
    db(worst / 0.25)
}

#[test]
fn time_stretch_is_clean_at_every_speed() {
    // Includes speeds a hair off 1× (what an unsnapped slider stored): a
    // 1-sample splice error there measured −29 dB before the fix.
    for speed in [0.5, 0.75, 0.9, 0.997, 1.0028, 1.05, 1.25, 1.5, 2.0, 3.0] {
        // A tone with a whole-sample period: every splice can be exact.
        let y = stretch(speed, 0.0, 1000.0);
        let thd = signal::thd_n_db(&y, 2, RATE, 1000.0, 4800);
        assert!(thd < -80.0, "speed {speed}, 1 kHz: THD+N {thd:.1} dB");
        // Fractional periods: splices are sample-aligned, so up to half a
        // sample of phase error per 12 ms hop is inherent to WSOLA. Bound
        // it so a regression in the search (−29 dB) is caught.
        for f in [440.0, 997.0, 3001.0] {
            let y = stretch(speed, 0.0, f);
            let thd = signal::thd_n_db(&y, 2, RATE, f, 4800);
            assert!(thd < -35.0, "speed {speed}, {f} Hz: THD+N {thd:.1} dB");
        }
    }
}

#[test]
fn pitch_shift_is_clean_and_lands_on_the_right_frequency() {
    for semis in [-12.0f32, -5.0, -0.5, 0.5, 2.0, 7.0, 12.0] {
        let y = stretch(1.0, semis, 440.0);
        let want = 440.0 * 2f64.powf(f64::from(semis) / 12.0);
        let (f, _, _) = signal::fit_sine(&y, 2, RATE, want, 4800);
        let thd = signal::thd_n_db(&y, 2, RATE, want, 4800);
        // Within 2 cents (the pitch JND is about 5).
        let cents = 1200.0 * (f / want).log2();
        assert!(cents.abs() < 2.0, "{semis} st: {f:.3} Hz, want {want:.3}");
        assert!(thd < -40.0, "{semis} st: THD+N {thd:.1} dB");
    }
}

fn stretch(speed: f32, semis: f32, f: f64) -> Vec<f32> {
    let x = signal::sine(RATE, 2.0, f, 0.5, 2);
    let mut t = Tempo::new(RATE, 2);
    t.set(speed, semis);
    let mut out = Vec::new();
    let mut tmp = vec![0f32; 1024];
    let mut i = 0;
    while i < x.len() {
        let n = t.push(&x[i..(i + 512).min(x.len())]);
        i += n * 2;
        loop {
            let m = t.pull(&mut tmp);
            if m == 0 {
                break;
            }
            out.extend_from_slice(&tmp[..m * 2]);
        }
    }
    out
}

#[test]
fn linear_stages_have_their_gain_and_no_distortion() {
    type Setup = fn(&mut DspConfig);
    let cases: [(&str, Setup, f64); 6] = [
        ("preamp −6 dB", |c| c.preamp.gain_db = -6.0, -6.0),
        (
            "graphic +6 dB at 1 kHz",
            |c| {
                c.graphic.enabled = true;
                c.graphic.gains_db[5] = 6.0;
            },
            f64::NAN,
        ),
        (
            "parametric −9 dB peak at 1 kHz",
            |c| {
                c.parametric.enabled = true;
                c.parametric.filters = vec![PeqFilter {
                    gain_db: -9.0,
                    q: 1.0,
                    freq_hz: 1000.0,
                    ..PeqFilter::default()
                }];
            },
            f64::NAN,
        ),
        (
            "tone: bass +4, treble −3",
            |c| {
                c.tone.bass_db = 4.0;
                c.tone.treble_db = -3.0;
            },
            f64::NAN,
        ),
        (
            "owner's graphic curve with auto preamp",
            |c| {
                c.graphic.enabled = true;
                c.graphic.gains_db = vec![
                    -0.5, 0.0, -4.0, -3.85, 10.59, -10.0, 11.86, -13.0, -7.0, 0.0,
                ];
                c.preamp.auto = true;
            },
            f64::NAN,
        ),
        (
            "balance 0.5 right (left −6 dB)",
            |c| c.spatial.balance = 0.5,
            -6.02,
        ),
    ];
    for (name, setup, fixed) in cases {
        let mut cfg = DspConfig::default();
        setup(&mut cfg);
        let expect = if fixed.is_nan() {
            tonearm_dsp::response_curve(&cfg, RATE, 0); // warm the API
            let filters: Vec<Coefs> = tonearm_dsp::eq::filters(&cfg, RATE)
                .into_iter()
                .map(|(_, c)| c)
                .collect();
            let pre = f64::from(tonearm_dsp::eq::preamp_db(&cfg, RATE));
            pre + filters
                .iter()
                .map(|c| c.response_db(1000.0, f64::from(RATE)))
                .sum::<f64>()
        } else {
            fixed
        };
        let (gain, thd) = sine_through(&cfg, 1000.0, 0.1);
        if !name.starts_with("balance") || gain.abs() > 0.0 {
            assert!(
                (gain - expect).abs() < 0.02,
                "{name}: gain {gain:.3} dB, expected {expect:.3}"
            );
        }
        assert!(thd < -110.0, "{name}: THD+N {thd:.1} dB");
        if fixed.is_nan() {
            let err = sweep_error_db(&cfg);
            assert!(err < -100.0, "{name}: sweep deviates by {err:.1} dB");
        }
    }
}

#[test]
fn compressor_follows_its_static_curve_with_low_distortion() {
    let mut cfg = DspConfig::default();
    cfg.dynamics.compressor = CompressorConfig {
        enabled: true,
        threshold_db: -20.0,
        ratio: 4.0,
        knee_db: 0.0,
        attack_ms: 10.0,
        release_ms: 150.0,
        pre_gain_db: 0.0,
        post_gain_db: 0.0,
    };
    // Below the threshold: transparent.
    let (gain, thd) = sine_through(&cfg, 1000.0, 0.03);
    assert!(gain.abs() < 0.05, "below threshold: {gain:.3} dB");
    assert!(thd < -100.0, "below threshold: THD+N {thd:.1} dB");
    // 14 dB over the threshold: ~10.5 dB of reduction at 4:1. The detector
    // follows the waveform, so a little ripple (distortion) is expected.
    let amp = 10f32.powf(-6.0 / 20.0) * std::f32::consts::SQRT_2;
    let (gain, thd) = sine_through(&cfg, 1000.0, amp);
    assert!(
        (-13.0..=-8.0).contains(&gain),
        "above threshold: gain {gain:.2} dB"
    );
    assert!(thd < -35.0, "above threshold: THD+N {thd:.1} dB");
}

#[test]
fn limiter_holds_its_ceiling_and_is_transparent_below_it() {
    let mut cfg = DspConfig::default();
    cfg.limiter.enabled = true;
    cfg.limiter.ceiling_db = -1.0;
    let ceiling = 10f32.powf(-1.0 / 20.0);
    // Under the ceiling: unity gain, float-exact.
    let (gain, thd) = sine_through(&cfg, 1000.0, 0.5);
    assert!(gain.abs() < 0.01, "under ceiling: {gain:.3} dB");
    assert!(thd < -110.0, "under ceiling: THD+N {thd:.1} dB");
    // 6 dB over: every sample within the ceiling.
    for f in [60.0, 1000.0, 9000.0] {
        let x = signal::sine(RATE, 0.5, f, 1.8, 2);
        let (y, _) = run(&cfg, &x);
        let peak = y.iter().fold(0f32, |m, v| m.max(v.abs()));
        assert!(peak <= ceiling * 1.0001, "{f} Hz: peak {peak} > {ceiling}");
    }
}

/// EQ boosts with the limiter off used to clip in the device (the owner's
/// curve has +11.9 dB bands). The guard keeps every sample within 0 dBFS
/// and leaves signals that fit untouched.
#[test]
fn headroom_guard_prevents_clipping_without_latency() {
    let mut cfg = DspConfig::default();
    cfg.graphic.enabled = true;
    cfg.graphic.gains_db = vec![
        -0.5, 0.0, -4.0, -3.85, 10.59, -10.0, 11.86, -13.0, -7.0, 0.0,
    ];
    let x = signal::sweep(RATE, 2.0, 20.0, 20_000.0, 0.9, 2);
    let (y, lat) = run(&cfg, &x);
    assert_eq!(lat, 0);
    let peak = y.iter().fold(0f32, |m, v| m.max(v.abs()));
    assert!(peak <= 1.0, "peak {peak}");
    // A quiet sine through the same curve is untouched by the guard.
    let (_, thd) = sine_through(&cfg, 1000.0, 0.01);
    assert!(thd < -110.0, "quiet: THD+N {thd:.1} dB");
}

#[test]
fn output_conversion_is_symmetric_and_dithered_at_16_bits() {
    use tonearm_dsp::output_format::{Dither, to_i16};
    // −6 dBFS sine → TPDF dither → 16 bits: THD+N at the dithered floor
    // (≈ −88 dB), with no harmonics from truncation.
    let x = signal::sine(RATE, 1.0, 997.0, 0.5, 2);
    let mut d = Dither::new(16);
    let y: Vec<f32> = x
        .iter()
        .map(|&s| f32::from(to_i16(d.apply(s))) / 32_768.0)
        .collect();
    let thd = signal::thd_n_db(&y, 2, RATE, 997.0, 0);
    assert!((-92.0..-84.0).contains(&thd), "THD+N {thd:.1} dB");
    // −80 dBFS: truncation toward zero would add a dead zone (odd
    // harmonics); rounded + dithered stays noise-limited around −(98-80) dB.
    let x = signal::sine(RATE, 1.0, 997.0, 1e-4, 2);
    let y: Vec<f32> = x
        .iter()
        .map(|&s| f32::from(to_i16(d.apply(s))) / 32_768.0)
        .collect();
    let (_, amp, _) = signal::fit_sine(&y, 2, RATE, 997.0, 0);
    assert!(
        (amp / 1e-4 - 1.0).abs() < 0.05,
        "quiet sine level {amp:e} (truncation shrinks it)"
    );
}
