//! Test fixtures generated at test time, so no binary media is committed.
//!
//! * [`write_wav`] — 16-bit PCM RIFF/WAVE.
//! * [`write_flac`] — valid FLAC using VERBATIM subframes (lossless, uncompressed,
//!   but standard-conforming: STREAMINFO, frame header CRC-8, frame CRC-16).
//! * [`tag_file`] — writes tags with lofty in the format's native tag type.
//!
//! The audio is a quiet sine so later slices can decode and check it.

pub mod servers;

use lofty::config::WriteOptions;
use lofty::file::TaggedFileExt;
use lofty::tag::{ItemKey, ItemValue, Tag, TagExt, TagItem};
use std::f64::consts::PI;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Shape of generated audio.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Audio {
    pub sample_rate: u32,
    pub channels: u16,
    pub frames: u32,
    pub freq_hz: f64,
    /// First frame index of the sine, so a second file can continue the first seamlessly.
    pub start_frame: u32,
}

impl Audio {
    pub fn secs(seconds: f64) -> Self {
        Audio {
            sample_rate: 44_100,
            channels: 2,
            frames: (44_100.0 * seconds) as u32,
            freq_hz: 440.0,
            start_frame: 0,
        }
    }

    /// Same signal with an exact length in frames.
    pub fn with_frames(self, frames: u32) -> Self {
        Audio { frames, ..self }
    }

    /// Interleaved 16-bit samples of a sine at −12 dBFS.
    pub fn samples(&self) -> Vec<i16> {
        let amp = 0.25 * f64::from(i16::MAX);
        let mut v = Vec::with_capacity(self.frames as usize * self.channels as usize);
        for n in self.start_frame..self.start_frame + self.frames {
            let s = (amp
                * (2.0 * PI * self.freq_hz * f64::from(n) / f64::from(self.sample_rate)).sin())
                as i16;
            for _ in 0..self.channels {
                v.push(s);
            }
        }
        v
    }
}

pub fn write_wav(path: &Path, a: &Audio) -> io::Result<()> {
    write_wav_samples(path, a.sample_rate, a.channels, &a.samples())
}

/// 16-bit PCM WAV from interleaved samples (for hand-built test signals).
pub fn write_wav_samples(path: &Path, rate: u32, channels: u16, samples: &[i16]) -> io::Result<()> {
    struct Shape {
        sample_rate: u32,
        channels: u16,
    }
    let a = Shape {
        sample_rate: rate,
        channels,
    };
    let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    let block_align = a.channels * 2;
    let mut f = io::BufWriter::new(File::create(path)?);
    f.write_all(b"RIFF")?;
    f.write_all(&(36 + data.len() as u32).to_le_bytes())?;
    f.write_all(b"WAVEfmt ")?;
    f.write_all(&16u32.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?; // PCM
    f.write_all(&a.channels.to_le_bytes())?;
    f.write_all(&a.sample_rate.to_le_bytes())?;
    f.write_all(&(a.sample_rate * u32::from(block_align)).to_le_bytes())?;
    f.write_all(&block_align.to_le_bytes())?;
    f.write_all(&16u16.to_le_bytes())?;
    f.write_all(b"data")?;
    f.write_all(&(data.len() as u32).to_le_bytes())?;
    f.write_all(&data)?;
    f.flush()
}

fn crc8(data: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &b in data {
        crc ^= b;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ 0x07
            } else {
                crc << 1
            };
        }
    }
    crc
}

fn crc16(data: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &b in data {
        crc ^= u16::from(b) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x8005
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// UTF-8-style coding of the frame number (FLAC format, frame header).
fn utf8_number(n: u64, out: &mut Vec<u8>) {
    if n < 0x80 {
        out.push(n as u8);
        return;
    }
    let len: u32 = match n {
        0..0x800 => 2,
        0x800..0x1_0000 => 3,
        0x1_0000..0x20_0000 => 4,
        0x20_0000..0x400_0000 => 5,
        0x400_0000..0x8000_0000 => 6,
        _ => 7,
    };
    let lead_prefix = (0xFF00u16 >> len) as u8; // `len` leading one bits
    out.push(lead_prefix | (n >> (6 * (len - 1))) as u8);
    for i in (0..len - 1).rev() {
        out.push(0x80 | ((n >> (6 * i)) & 0x3F) as u8);
    }
}

pub fn write_flac(path: &Path, a: &Audio) -> io::Result<()> {
    const BLOCK: u32 = 4096;
    assert!((1..=8).contains(&a.channels) && a.sample_rate < (1 << 20));
    let samples = a.samples();
    let mut f = io::BufWriter::new(File::create(path)?);
    f.write_all(b"fLaC")?;
    // STREAMINFO, marked last: lofty adds VORBIS_COMMENT when tagging.
    let mut si = Vec::with_capacity(34);
    si.extend_from_slice(&(BLOCK as u16).to_be_bytes());
    si.extend_from_slice(&(BLOCK as u16).to_be_bytes());
    si.extend_from_slice(&[0, 0, 0, 0, 0, 0]); // min/max frame size unknown
    let packed: u64 = (u64::from(a.sample_rate) << 44)
        | (u64::from(a.channels - 1) << 41)
        | (15u64 << 36) // bits per sample − 1
        | u64::from(a.frames);
    si.extend_from_slice(&packed.to_be_bytes());
    si.extend_from_slice(&[0u8; 16]); // MD5 unknown
    f.write_all(&[0x80, 0, 0, 34])?;
    f.write_all(&si)?;

    let ch = usize::from(a.channels);
    for (i, block) in samples.chunks(BLOCK as usize * ch).enumerate() {
        let frames = block.len() / ch;
        let mut frame = vec![0xFF, 0xF8];
        frame.push(0x70); // block size: 16-bit (n−1) at end of header; sample rate from STREAMINFO
        frame.push(((a.channels as u8 - 1) << 4) | 0b1000); // independent channels, 16 bits/sample
        utf8_number(i as u64, &mut frame);
        frame.extend_from_slice(&((frames - 1) as u16).to_be_bytes());
        frame.push(crc8(&frame));
        for c in 0..ch {
            frame.push(0x02); // VERBATIM subframe, no wasted bits
            for s in block.iter().skip(c).step_by(ch) {
                frame.extend_from_slice(&s.to_be_bytes());
            }
        }
        let crc = crc16(&frame);
        frame.extend_from_slice(&crc.to_be_bytes());
        f.write_all(&frame)?;
    }
    f.flush()
}

/// Tags to write. Multi-valued fields become repeated items.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tags {
    pub title: Option<String>,
    pub artists: Vec<String>,
    pub album: Option<String>,
    pub album_artists: Vec<String>,
    pub composers: Vec<String>,
    pub genres: Vec<String>,
    pub track: Option<u32>,
    pub disc: Option<u32>,
    pub year: Option<u32>,
    pub date: Option<String>,
    pub compilation: bool,
    pub explicit: bool,
    pub bpm: Option<String>,
    pub isrc: Option<String>,
    pub comment: Option<String>,
    pub recording_mbid: Option<String>,
    pub release_mbid: Option<String>,
    pub rg_track_gain: Option<String>,
    pub rg_track_peak: Option<String>,
    pub rg_album_gain: Option<String>,
    pub r128_track_gain: Option<String>,
}

impl Tags {
    pub fn basic(title: &str, artist: &str, album: &str) -> Self {
        Tags {
            title: Some(title.into()),
            artists: vec![artist.into()],
            album: Some(album.into()),
            ..Default::default()
        }
    }
}

fn text(tag: &mut Tag, key: ItemKey, v: &str) {
    tag.push(TagItem::new(key, ItemValue::Text(v.to_owned())));
}

/// Writes `tags` into the file's primary tag type (Vorbis comments for FLAC, ID3v2 for WAV).
pub fn tag_file(path: &Path, tags: &Tags) -> Result<(), Box<dyn std::error::Error>> {
    let file = lofty::read_from_path(path)?;
    let mut tag = Tag::new(file.primary_tag_type());
    let mut t = |k, v: &Option<String>| {
        if let Some(v) = v {
            text(&mut tag, k, v);
        }
    };
    t(ItemKey::TrackTitle, &tags.title);
    t(ItemKey::AlbumTitle, &tags.album);
    t(ItemKey::RecordingDate, &tags.date);
    t(ItemKey::Bpm, &tags.bpm);
    t(ItemKey::Isrc, &tags.isrc);
    t(ItemKey::Comment, &tags.comment);
    t(ItemKey::MusicBrainzRecordingId, &tags.recording_mbid);
    t(ItemKey::MusicBrainzReleaseId, &tags.release_mbid);
    t(ItemKey::ReplayGainTrackGain, &tags.rg_track_gain);
    t(ItemKey::ReplayGainTrackPeak, &tags.rg_track_peak);
    t(ItemKey::ReplayGainAlbumGain, &tags.rg_album_gain);
    t(ItemKey::R128TrackGain, &tags.r128_track_gain);
    t(ItemKey::TrackNumber, &tags.track.map(|n| n.to_string()));
    t(ItemKey::DiscNumber, &tags.disc.map(|n| n.to_string()));
    t(ItemKey::Year, &tags.year.map(|n| n.to_string()));
    for (k, vs) in [
        (ItemKey::TrackArtist, &tags.artists),
        (ItemKey::AlbumArtist, &tags.album_artists),
        (ItemKey::Composer, &tags.composers),
        (ItemKey::Genre, &tags.genres),
    ] {
        for v in vs {
            text(&mut tag, k, v);
        }
    }
    if tags.compilation {
        text(&mut tag, ItemKey::FlagCompilation, "1");
    }
    if tags.explicit {
        text(&mut tag, ItemKey::ParentalAdvisory, "1");
    }
    tag.save_to_path(path, WriteOptions::default())?;
    Ok(())
}

/// Sets a file's modification time (to simulate edits deterministically).
pub fn set_mtime(path: &Path, t: SystemTime) -> io::Result<()> {
    File::options().write(true).open(path)?.set_modified(t)
}

/// Bumps the mtime by `secs` seconds.
pub fn touch_later(path: &Path, secs: u64) -> io::Result<()> {
    let m = std::fs::metadata(path)?.modified()?;
    set_mtime(path, m + Duration::from_secs(secs))
}

/// Writes `a` as FLAC or WAV (by extension) at `path`, creating directories.
pub fn write_audio(path: &Path, a: &Audio) -> io::Result<()> {
    std::fs::create_dir_all(path.parent().expect("has parent"))?;
    if path.extension().is_some_and(|e| e == "wav") {
        write_wav(path, a)
    } else {
        write_flac(path, a)
    }
}

/// Converts the generated 16-bit samples to the engine's `f32` scale.
pub fn as_f32(samples: &[i16]) -> Vec<f32> {
    samples.iter().map(|s| f32::from(*s) / 32_768.0).collect()
}

/// Writes a tagged FLAC (default) or WAV at `root/rel`, creating directories.
pub fn track(root: &Path, rel: &str, seconds: f64, tags: &Tags) -> PathBuf {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().expect("has parent")).expect("mkdir");
    let a = Audio::secs(seconds);
    if rel.ends_with(".wav") {
        write_wav(&path, &a).expect("write wav");
    } else {
        write_flac(&path, &a).expect("write flac");
    }
    if *tags != Tags::default() {
        tag_file(&path, tags).expect("tag file");
    }
    path
}

/// A small valid PNG (solid colour), for artwork tests.
pub fn png_image(w: u32, h: u32) -> Vec<u8> {
    // Uncompressed PNG: zlib "stored" blocks, filter byte 0 per row.
    fn crc32(data: &[u8]) -> u32 {
        let mut c = 0xFFFF_FFFFu32;
        for b in data {
            c ^= u32::from(*b);
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
        }
        !c
    }
    fn adler32(data: &[u8]) -> u32 {
        let (mut a, mut b) = (1u32, 0u32);
        for x in data {
            a = (a + u32::from(*x)) % 65_521;
            b = (b + a) % 65_521;
        }
        (b << 16) | a
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        let mut c = kind.to_vec();
        c.extend_from_slice(data);
        out.extend_from_slice(&c);
        out.extend(crc32(&c).to_be_bytes());
    }
    // Each row: filter byte 0, then RGB pixels.
    let mut row = vec![0u8];
    row.extend([180u8, 40, 40].repeat(w as usize));
    let raw = row.repeat(h as usize);
    let mut z = vec![0x78, 0x01];
    for (i, block) in raw.chunks(65_535).enumerate() {
        let last = i == raw.len().div_ceil(65_535) - 1;
        z.push(u8::from(last));
        z.extend((block.len() as u16).to_le_bytes());
        z.extend((!(block.len() as u16)).to_le_bytes());
        z.extend_from_slice(block);
    }
    z.extend(adler32(&raw).to_be_bytes());
    let mut ihdr = Vec::new();
    ihdr.extend(w.to_be_bytes());
    ihdr.extend(h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

/// Embeds `png` as the front cover of an audio file.
pub fn embed_cover(path: &Path, png: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    use lofty::picture::{MimeType, Picture, PictureType};
    let mut file = lofty::read_from_path(path)?;
    let tt = file.primary_tag_type();
    if file.tag(tt).is_none() {
        file.insert_tag(Tag::new(tt));
    }
    let tag = file.tag_mut(tt).expect("tag exists");
    tag.push_picture(
        Picture::unchecked(png.to_vec())
            .pic_type(PictureType::CoverFront)
            .mime_type(MimeType::Png)
            .build(),
    );
    let tag = tag.clone();
    tag.save_to_path(path, WriteOptions::default())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lofty::file::AudioFile;
    use lofty::prelude::Accessor;

    #[test]
    fn generated_flac_and_wav_parse_with_expected_properties() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a.flac", "b.wav"] {
            let p = track(dir.path(), name, 2.5, &Tags::basic("T", "A", "Al"));
            let f = lofty::read_from_path(&p).unwrap();
            let props = f.properties();
            assert_eq!(props.sample_rate(), Some(44_100), "{name}");
            assert_eq!(props.channels(), Some(2), "{name}");
            assert_eq!(props.bit_depth(), Some(16), "{name}");
            let ms = props.duration().as_millis();
            assert!((2_490..=2_510).contains(&ms), "{name}: {ms} ms");
            let tag = f.primary_tag().unwrap();
            assert_eq!(tag.title().as_deref(), Some("T"));
        }
    }

    #[test]
    fn flac_frame_numbers_use_utf8_coding() {
        let mut v = Vec::new();
        utf8_number(5, &mut v);
        assert_eq!(v, [5]);
        v.clear();
        utf8_number(0x80, &mut v);
        assert_eq!(v, [0xC2, 0x80]);
        v.clear();
        utf8_number(0x800, &mut v);
        assert_eq!(v, [0xE0, 0xA0, 0x80]);
    }

    #[test]
    fn crcs_match_known_vectors() {
        assert_eq!(crc8(b"123456789"), 0xF4); // CRC-8/SMBUS (poly 0x07)
        assert_eq!(crc16(b"123456789"), 0xFEE8); // CRC-16/UMTS (poly 0x8005, FLAC)
    }
}

/// Float test signals for DSP tests (interleaved, every channel identical).
pub mod signal {
    use std::f64::consts::PI;

    /// Sine at `freq` Hz, amplitude `amp`.
    pub fn sine(rate: u32, secs: f64, freq: f64, amp: f32, channels: usize) -> Vec<f32> {
        let n = (f64::from(rate) * secs) as usize;
        let mut v = Vec::with_capacity(n * channels);
        for i in 0..n {
            let s = amp * (2.0 * PI * freq * i as f64 / f64::from(rate)).sin() as f32;
            v.extend(std::iter::repeat_n(s, channels));
        }
        v
    }

    /// Exponential (log) sweep from `f0` to `f1` Hz over `secs`.
    pub fn sweep(rate: u32, secs: f64, f0: f64, f1: f64, amp: f32, channels: usize) -> Vec<f32> {
        let n = (f64::from(rate) * secs) as usize;
        let k = (f1 / f0).ln();
        let mut v = Vec::with_capacity(n * channels);
        for i in 0..n {
            let t = i as f64 / f64::from(rate);
            let phase = 2.0 * PI * f0 * secs / k * ((t / secs * k).exp() - 1.0);
            let s = amp * phase.sin() as f32;
            v.extend(std::iter::repeat_n(s, channels));
        }
        v
    }

    /// Instantaneous frequency of [`sweep`] at time `t`.
    pub fn sweep_freq(secs: f64, f0: f64, f1: f64, t: f64) -> f64 {
        f0 * ((f1 / f0).ln() * t / secs).exp()
    }

    /// Fitted sine of channel 0 over `x[skip..]`: `(freq, amplitude, residual rms)`.
    ///
    /// Four-parameter sine fit (IEEE 1057): the zero-crossing rate (or
    /// `freq_hint` when it is more than 5 % away) seeds Gauss-Newton on
    /// `a·sin + b·cos + c` and the frequency converge on the exact tone, so a
    /// stage that shifts pitch slightly is still measured correctly.
    pub fn fit_sine(
        x: &[f32],
        channels: usize,
        rate: u32,
        freq_hint: f64,
        skip: usize,
    ) -> (f64, f64, f64) {
        let ys: Vec<f64> = x
            .chunks_exact(channels)
            .skip(skip)
            .map(|f| f64::from(f[0]))
            .collect();
        let n = ys.len().max(1);
        // Start from the zero-crossing rate (interpolated crossing times),
        // which lands well within Gauss-Newton's capture range for a tone.
        let mean = ys.iter().sum::<f64>() / n as f64;
        let mut first = None;
        let mut last = 0f64;
        let mut count = 0usize;
        for k in 1..ys.len() {
            let (a, b) = (ys[k - 1] - mean, ys[k] - mean);
            if a < 0.0 && b >= 0.0 {
                let t = (k - 1) as f64 + a / (a - b);
                first.get_or_insert(t);
                last = t;
                count += 1;
            }
        }
        let mut w = match first {
            Some(t0) if count >= 3 && last > t0 => 2.0 * PI * (count - 1) as f64 / (last - t0),
            _ => 2.0 * PI * freq_hint / f64::from(rate),
        };
        let hint_w = 2.0 * PI * freq_hint / f64::from(rate);
        if (w / hint_w - 1.0).abs() > 0.05 {
            w = hint_w;
        }
        // Three-parameter fit at that frequency, then Gauss-Newton.
        let mut sol = lsq(
            &ys,
            |k| {
                let (s, c) = (w * k as f64).sin_cos();
                [s, c, 1.0, 0.0]
            },
            3,
        );
        for _ in 0..8 {
            let (a, b) = (sol[0], sol[1]);
            let d = lsq(
                &ys,
                |k| {
                    let t = k as f64;
                    let (s, c) = (w * t).sin_cos();
                    [s, c, 1.0, t * (a * c - b * s)]
                },
                4,
            );
            sol = d;
            w += d[3];
            if d[3].abs() < 1e-15 {
                break;
            }
        }
        let sol = lsq(
            &ys,
            |k| {
                let (s, c) = (w * k as f64).sin_cos();
                [s, c, 1.0, 0.0]
            },
            3,
        );
        let mut res = 0f64;
        for (k, &y) in ys.iter().enumerate() {
            let (s, c) = (w * k as f64).sin_cos();
            let e = y - (sol[0] * s + sol[1] * c + sol[2]);
            res += e * e;
        }
        let amp = (sol[0] * sol[0] + sol[1] * sol[1]).sqrt();
        (
            w * f64::from(rate) / (2.0 * PI),
            amp,
            (res / n as f64).sqrt(),
        )
    }

    /// THD+N in dB (residual rms relative to the fundamental's rms) of
    /// channel 0 after `skip` frames. A clean 16-bit sine at −6 dBFS
    /// measures about −92 dB, a 24-bit one about −140 dB.
    pub fn thd_n_db(x: &[f32], channels: usize, rate: u32, freq_hint: f64, skip: usize) -> f64 {
        let (_, amp, res) = fit_sine(x, channels, rate, freq_hint, skip);
        20.0 * (res / (amp / 2f64.sqrt())).log10()
    }

    /// Least squares on the first `m` of four basis functions.
    fn lsq(ys: &[f64], basis: impl Fn(usize) -> [f64; 4], m: usize) -> [f64; 4] {
        let mut a = [[0f64; 4]; 4];
        let mut v = [0f64; 4];
        for (k, &y) in ys.iter().enumerate() {
            let b = basis(k);
            for r in 0..m {
                v[r] += b[r] * y;
                for c in 0..m {
                    a[r][c] += b[r] * b[c];
                }
            }
        }
        for col in 0..m {
            let piv = (col..m)
                .max_by(|&p, &q| a[p][col].abs().total_cmp(&a[q][col].abs()))
                .unwrap_or(col);
            a.swap(col, piv);
            v.swap(col, piv);
            let d = a[col][col];
            if d.abs() < 1e-300 {
                continue;
            }
            for r in 0..m {
                if r != col {
                    let k = a[r][col] / d;
                    for c in 0..m {
                        a[r][c] -= k * a[col][c];
                    }
                    v[r] -= k * v[col];
                }
            }
        }
        let mut out = [0f64; 4];
        for r in 0..m {
            out[r] = v[r] / a[r][r];
        }
        out
    }

    /// Deterministic white noise in [−amp, amp].
    pub fn noise(frames: usize, amp: f32, channels: usize, seed: u32) -> Vec<f32> {
        let mut x = seed.max(1);
        (0..frames * channels)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                amp * ((x as f32 / u32::MAX as f32) * 2.0 - 1.0)
            })
            .collect()
    }
}
