//! Decoder checks against generated fixtures with known sample values.

use std::fs::File;
use tonearm_playback::decode::Decoder;
use tonearm_testkit::{Audio, as_f32, write_audio};

fn decode_all(path: &std::path::Path, rate: u32) -> (Decoder, Vec<f32>) {
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_owned);
    let mut d = Decoder::open(Box::new(File::open(path).unwrap()), ext.as_deref(), rate).unwrap();
    let mut out = Vec::new();
    let mut buf = vec![0f32; 4096];
    loop {
        let n = d.read(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n * 2]);
    }
    (d, out)
}

#[test]
fn flac_and_wav_decode_bit_exact_at_native_rate() {
    let dir = tempfile::tempdir().unwrap();
    let a = Audio::secs(1.5);
    let want = as_f32(&a.samples());
    for name in ["x.flac", "x.wav"] {
        let p = dir.path().join(name);
        write_audio(&p, &a).unwrap();
        let (d, got) = decode_all(&p, 44_100);
        assert_eq!(d.total_out_frames(), Some(u64::from(a.frames)), "{name}");
        assert_eq!(d.duration_ms(), Some(1_500));
        assert_eq!(got.len(), want.len(), "{name}");
        assert!(got == want, "{name}: samples differ");
    }
}

#[test]
fn mono_is_duplicated_to_stereo() {
    let dir = tempfile::tempdir().unwrap();
    let a = Audio {
        channels: 1,
        ..Audio::secs(0.2)
    };
    let p = dir.path().join("m.flac");
    write_audio(&p, &a).unwrap();
    let (_, got) = decode_all(&p, 44_100);
    let want = as_f32(&a.samples());
    assert_eq!(got.len(), want.len() * 2);
    for (i, s) in want.iter().enumerate() {
        assert_eq!((got[2 * i], got[2 * i + 1]), (*s, *s));
    }
}

#[test]
fn resampling_keeps_length_and_alignment() {
    let dir = tempfile::tempdir().unwrap();
    let a = Audio::secs(2.0);
    let p = dir.path().join("r.flac");
    write_audio(&p, &a).unwrap();
    let (d, got) = decode_all(&p, 48_000);
    assert_eq!(d.total_out_frames(), Some(96_000));
    assert_eq!(
        got.len() / 2,
        96_000,
        "exact expected length after flushing the filter tail"
    );
    // The 440 Hz sine must still be a 440 Hz sine aligned at t=0: compare with an
    // ideal 48 kHz sine away from the edges.
    let amp = 0.25 * 32_767.0 / 32_768.0;
    let mut max_err = 0f32;
    for n in 2_000..94_000 {
        let ideal = (amp * (2.0 * std::f64::consts::PI * 440.0 * n as f64 / 48_000.0).sin()) as f32;
        max_err = max_err.max((got[2 * n] - ideal).abs());
    }
    // The sinc filter leaves a sub-sample (fractional) delay: a fixed phase error
    // of well under one sample. It must stay constant (no drift) over the file.
    assert!(max_err < 1e-2, "resampled signal deviates by {max_err}");
    let err_at = |range: std::ops::Range<usize>| {
        range
            .map(|n| {
                let ideal =
                    (amp * (2.0 * std::f64::consts::PI * 440.0 * n as f64 / 48_000.0).sin()) as f32;
                (got[2 * n] - ideal).abs()
            })
            .fold(0f32, f32::max)
    };
    let (early, late) = (err_at(2_000..12_000), err_at(84_000..94_000));
    assert!(
        (early - late).abs() < 1e-3,
        "phase drifts: {early} vs {late}"
    );
}

#[test]
fn seeks_are_sample_accurate() {
    let dir = tempfile::tempdir().unwrap();
    let a = Audio::secs(3.0);
    let want = as_f32(&a.samples());
    let p = dir.path().join("s.flac");
    write_audio(&p, &a).unwrap();
    let mut d = Decoder::open(Box::new(File::open(&p).unwrap()), Some("flac"), 44_100).unwrap();
    for ms in [1_234u64, 2_500, 0, 777] {
        assert_eq!(d.seek_ms(ms).unwrap(), ms);
        let mut buf = vec![0f32; 2 * 64];
        assert_eq!(d.read(&mut buf).unwrap(), 64);
        let start = (ms * 44_100 / 1000) as usize * 2;
        assert_eq!(&buf[..], &want[start..start + 128], "seek to {ms} ms");
    }
}

#[test]
fn garbage_is_an_error_not_a_panic() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("bad.flac");
    std::fs::write(&p, b"definitely not audio").unwrap();
    assert!(Decoder::open(Box::new(File::open(&p).unwrap()), Some("flac"), 44_100).is_err());
}
