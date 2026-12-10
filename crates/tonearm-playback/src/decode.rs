//! Decoding to the engine format: interleaved stereo `f32` at the engine rate.
//!
//! * symphonia decoders apply encoder delay/padding trimming per packet, so
//!   MP3 (LAME/iTunSMPB), AAC and similar decode gaplessly; FLAC/WAV/ALAC are
//!   gapless by nature.
//! * Seeks are sample-accurate: after an accurate container seek, frames
//!   before the requested position are dropped.
//! * Channel mapping: mono is duplicated; for more than two channels the
//!   front pair is kept and the centre is mixed in at −3 dB (v1 downmix).
//! * Resampling (rubato sinc) runs only when the source rate differs from the
//!   engine rate; its filter delay is trimmed so starts and seeks stay aligned.

use crate::CHANNELS;
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Async, FixedAsync, Indexing, Resampler, SincInterpolationParameters, WindowFunction};
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Time, TimeBase};
use tonearm_dsp::output_format::ResamplerQuality;

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("unsupported format or codec: {0}")]
    Unsupported(String),
    #[error("no audio track")]
    NoAudioTrack,
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),
    #[error("decode failed: {0}")]
    Failed(String),
    #[error("seek failed: {0}")]
    Seek(String),
}

fn map_err(e: SymError) -> DecodeError {
    match e {
        SymError::IoError(io) => DecodeError::Io(io),
        SymError::Unsupported(m) => DecodeError::Unsupported(m.to_owned()),
        other => DecodeError::Failed(other.to_string()),
    }
}

/// Resampler wrapper with delay trimming and end-of-stream flushing.
struct Resamp {
    inner: Async<f32>,
    ratio: f64,
    pending: Vec<f32>,
    out: Vec<f32>,
    delay_left: usize,
    in_total: u64,
    out_total: u64,
}

impl Resamp {
    fn new(src: u32, dst: u32, sinc_len: usize) -> Result<Self, DecodeError> {
        let ratio = f64::from(dst) / f64::from(src);
        let params = SincInterpolationParameters::new(sinc_len, WindowFunction::Blackman2);
        let inner = Async::<f32>::new_sinc(ratio, 1.0, &params, 1024, CHANNELS, FixedAsync::Input)
            .map_err(|e| DecodeError::Failed(format!("resampler: {e}")))?;
        let delay = inner.output_delay();
        let max_out = inner.output_frames_max();
        Ok(Resamp {
            inner,
            ratio,
            pending: Vec::new(),
            out: vec![0.0; max_out * CHANNELS],
            delay_left: delay,
            in_total: 0,
            out_total: 0,
        })
    }

    fn reset(&mut self) {
        self.inner.reset();
        self.pending.clear();
        self.delay_left = self.inner.output_delay();
        self.in_total = 0;
        self.out_total = 0;
    }

    fn emit(&mut self, frames: usize, dst: &mut Vec<f32>, limit: Option<u64>) {
        let mut start = 0;
        if self.delay_left > 0 {
            let skip = self.delay_left.min(frames);
            self.delay_left -= skip;
            start = skip;
        }
        let mut n = frames - start;
        if let Some(limit) = limit {
            n = n.min(limit.saturating_sub(self.out_total) as usize);
        }
        dst.extend_from_slice(&self.out[start * CHANNELS..(start + n) * CHANNELS]);
        self.out_total += n as u64;
    }

    fn push(&mut self, input: &[f32], dst: &mut Vec<f32>) -> Result<(), DecodeError> {
        self.pending.extend_from_slice(input);
        self.in_total += (input.len() / CHANNELS) as u64;
        loop {
            let need = self.inner.input_frames_next();
            if self.pending.len() / CHANNELS < need {
                return Ok(());
            }
            let (used, made) = self.run(need, None)?;
            self.pending.drain(..used * CHANNELS);
            self.emit(made, dst, None);
        }
    }

    /// Processes the remainder and the filter tail, stopping at the exact expected length.
    fn finish(&mut self, dst: &mut Vec<f32>) -> Result<(), DecodeError> {
        let expected = (self.in_total as f64 * self.ratio).round() as u64;
        let left = self.pending.len() / CHANNELS;
        let (_, made) = self.run(self.inner.input_frames_next(), Some(left))?;
        self.pending.clear();
        self.emit(made, dst, Some(expected));
        let mut guard = 0;
        while self.out_total < expected && guard < 16 {
            let (_, made) = self.run(self.inner.input_frames_next(), Some(0))?;
            self.emit(made, dst, Some(expected));
            guard += 1;
        }
        Ok(())
    }

    fn run(
        &mut self,
        frames: usize,
        partial: Option<usize>,
    ) -> Result<(usize, usize), DecodeError> {
        let zeros;
        let input: &[f32] = if partial.is_some() {
            zeros = {
                let mut z = vec![0.0f32; frames * CHANNELS];
                let have = self.pending.len().min(z.len());
                z[..have].copy_from_slice(&self.pending[..have]);
                z
            };
            &zeros
        } else {
            &self.pending[..frames * CHANNELS]
        };
        let input = InterleavedSlice::new(input, CHANNELS, frames)
            .map_err(|e| DecodeError::Failed(e.to_string()))?;
        let cap = self.out.len() / CHANNELS;
        let mut output = InterleavedSlice::new_mut(&mut self.out, CHANNELS, cap)
            .map_err(|e| DecodeError::Failed(e.to_string()))?;
        let mut idx = Indexing::new();
        idx.partial_len = partial;
        self.inner
            .process_into_buffer(&input, &mut output, Some(&idx))
            .map_err(|e| DecodeError::Failed(format!("resample: {e}")))
    }
}

/// A file opened for playback.
pub struct Decoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    time_base: Option<TimeBase>,
    src_rate: u32,
    out_rate: u32,
    num_frames: Option<u64>,
    resampler: Option<Resamp>,
    native: Vec<f32>,
    stereo: Vec<f32>,
    out: Vec<f32>,
    out_pos: usize,
    skip_src_frames: u64,
    eof: bool,
}

impl std::fmt::Debug for Decoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Decoder")
            .field("src_rate", &self.src_rate)
            .field("out_rate", &self.out_rate)
            .finish()
    }
}

impl Decoder {
    /// Probes `source` and prepares a decoder producing stereo `f32` at `out_rate`.
    pub fn open(
        source: Box<dyn MediaSource>,
        extension: Option<&str>,
        out_rate: u32,
    ) -> Result<Self, DecodeError> {
        Self::open_with_quality(source, extension, out_rate, ResamplerQuality::default())
    }

    /// [`Decoder::open`] with a resampler quality (A16.8).
    pub fn open_with_quality(
        source: Box<dyn MediaSource>,
        extension: Option<&str>,
        out_rate: u32,
        quality: ResamplerQuality,
    ) -> Result<Self, DecodeError> {
        let mss = MediaSourceStream::new(source, Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = extension {
            hint.with_extension(ext);
        }
        let format = symphonia::default::get_probe()
            .probe(
                &hint,
                mss,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(map_err)?;
        let track = format
            .default_track(TrackType::Audio)
            .ok_or(DecodeError::NoAudioTrack)?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or(DecodeError::NoAudioTrack)?
            .clone();
        let track_id = track.id;
        let time_base = track.time_base;
        let num_frames = track.num_frames;
        let src_rate = params
            .sample_rate
            .ok_or_else(|| DecodeError::Unsupported("unknown sample rate".into()))?;
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(&params, &AudioDecoderOptions::default())
            .map_err(map_err)?;
        let resampler = if src_rate == out_rate {
            None
        } else {
            Some(Resamp::new(src_rate, out_rate, quality.sinc_len())?)
        };
        Ok(Decoder {
            format,
            decoder,
            track_id,
            time_base,
            src_rate,
            out_rate,
            num_frames,
            resampler,
            native: Vec::new(),
            stereo: Vec::new(),
            out: Vec::new(),
            out_pos: 0,
            skip_src_frames: 0,
            eof: false,
        })
    }

    pub fn source_rate(&self) -> u32 {
        self.src_rate
    }

    /// Duration from the container, if it declares one.
    pub fn duration_ms(&self) -> Option<u64> {
        self.num_frames.map(|n| n * 1000 / u64::from(self.src_rate))
    }

    /// Expected number of output frames (engine rate), if known.
    pub fn total_out_frames(&self) -> Option<u64> {
        self.num_frames.map(|n| {
            (n as f64 * f64::from(self.out_rate) / f64::from(self.src_rate)).round() as u64
        })
    }

    /// Sample-accurate seek. Returns the position reached in ms.
    pub fn seek_ms(&mut self, ms: u64) -> Result<u64, DecodeError> {
        self.out.clear();
        self.out_pos = 0;
        self.eof = false;
        if let Some(r) = &mut self.resampler {
            r.reset();
        }
        if ms == 0 {
            // Rewind cheaply and exactly.
            self.format
                .seek(
                    SeekMode::Accurate,
                    SeekTo::Time {
                        time: Time::from_millis_u64(0),
                        track_id: Some(self.track_id),
                    },
                )
                .map_err(|e| DecodeError::Seek(e.to_string()))?;
            self.decoder.reset();
            self.skip_src_frames = 0;
            return Ok(0);
        }
        let seeked = self
            .format
            .seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time: Time::from_millis_u64(ms),
                    track_id: Some(self.track_id),
                },
            )
            .map_err(|e| DecodeError::Seek(e.to_string()))?;
        self.decoder.reset();
        // First output frame is floor(ms × rate / 1000). When the time base is
        // 1/rate (the usual case for audio), timestamps are frame numbers and the
        // skip is exact; otherwise convert through time with rounding.
        let target = ms * u64::from(self.src_rate) / 1000;
        self.skip_src_frames = match self.time_base {
            Some(tb) if tb.numer.get() == 1 && tb.denom.get() == self.src_rate => {
                target.saturating_sub(seeked.actual_ts.get().max(0) as u64)
            }
            Some(tb) => {
                let actual = tb.calc_time_saturating(seeked.actual_ts).as_nanos().max(0) as u128;
                let actual_frames =
                    (actual * u128::from(self.src_rate) + 500_000_000) / 1_000_000_000;
                target.saturating_sub(actual_frames as u64)
            }
            None => 0,
        };
        Ok(ms)
    }

    /// Decodes until at least one output frame is available or the stream ends.
    fn refill(&mut self) -> Result<(), DecodeError> {
        while self.out_pos >= self.out.len() && !self.eof {
            self.out.clear();
            self.out_pos = 0;
            let packet = match self.format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => {
                    self.eof = true;
                    if let Some(r) = &mut self.resampler {
                        r.finish(&mut self.out)?;
                    }
                    break;
                }
                Err(SymError::ResetRequired) => {
                    self.decoder.reset();
                    continue;
                }
                Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                    self.eof = true;
                    if let Some(r) = &mut self.resampler {
                        r.finish(&mut self.out)?;
                    }
                    break;
                }
                Err(e) => return Err(map_err(e)),
            };
            if packet.track_id != self.track_id {
                continue;
            }
            let buf = match self.decoder.decode(&packet) {
                Ok(b) => b,
                // A corrupt packet is skipped, as players conventionally do.
                Err(SymError::DecodeError(msg)) => {
                    tracing::debug!(msg, "skipping undecodable packet");
                    continue;
                }
                Err(e) => return Err(map_err(e)),
            };
            let ch = buf.spec().channels().count().max(1);
            let n = buf.samples_interleaved();
            self.native.resize(n, 0.0);
            buf.copy_to_slice_interleaved(&mut self.native[..]);
            let mut frames = n / ch;
            let mut start = 0usize;
            if self.skip_src_frames > 0 {
                let skip = (self.skip_src_frames as usize).min(frames);
                self.skip_src_frames -= skip as u64;
                start = skip;
                frames -= skip;
            }
            self.stereo.clear();
            self.stereo.reserve(frames * CHANNELS);
            for f in start..start + frames {
                let s = &self.native[f * ch..f * ch + ch];
                let (l, r) = match ch {
                    1 => (s[0], s[0]),
                    2 => (s[0], s[1]),
                    _ => {
                        let c = s[2] * std::f32::consts::FRAC_1_SQRT_2;
                        (s[0] + c, s[1] + c)
                    }
                };
                self.stereo.push(l);
                self.stereo.push(r);
            }
            match &mut self.resampler {
                Some(r) => r.push(&self.stereo, &mut self.out)?,
                None => self.out.extend_from_slice(&self.stereo),
            }
        }
        Ok(())
    }

    /// Writes up to `dst.len() / 2` frames. Returns frames written; 0 means end of stream.
    pub fn read(&mut self, dst: &mut [f32]) -> Result<usize, DecodeError> {
        let want = dst.len() / CHANNELS;
        let mut written = 0;
        while written < want {
            if self.out_pos >= self.out.len() {
                self.refill()?;
                if self.out_pos >= self.out.len() {
                    break;
                }
            }
            let avail = (self.out.len() - self.out_pos) / CHANNELS;
            let n = avail.min(want - written);
            dst[written * CHANNELS..(written + n) * CHANNELS]
                .copy_from_slice(&self.out[self.out_pos..self.out_pos + n * CHANNELS]);
            self.out_pos += n * CHANNELS;
            written += n;
        }
        Ok(written)
    }
}
