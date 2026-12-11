//! Output backends. The render thread writes interleaved stereo `f32` into a
//! small ring; a backend's callback drains it via [`fill`], which applies the
//! smoothed master volume and counts underruns.

use crate::CHANNELS;
use rtrb::Consumer;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum OutputError {
    #[error("no output device available")]
    NoDevice,
    #[error("output device error: {0}")]
    Device(String),
}

/// State shared between the engine and the output callback (atomics only).
#[derive(Debug)]
pub struct OutputShared {
    volume_bits: AtomicU32,
    pub(crate) underruns: AtomicU64,
    pub(crate) frames_out: AtomicU64,
    /// True while the render thread is expected to be producing audio; silence
    /// is only counted as an underrun when this is set.
    pub(crate) expecting: AtomicBool,
    pub(crate) failed: AtomicBool,
    /// Times the output reopened its device after a failure.
    pub(crate) reconnects: AtomicU64,
    /// Frames the backend has taken from the ring but not yet played (its
    /// own buffer plus the device latency), so the published position is
    /// what is audible, not what was handed over.
    pub(crate) latency_frames: AtomicU64,
    /// Silent frames the device pulled since the last real one: they push
    /// the last real frames through the device's latency.
    pub(crate) silence_run: AtomicU64,
    /// Underruns reported by the device itself (cpal `Xrun`).
    pub(crate) device_xruns: AtomicU64,
    /// Times the device clock was caught running faster than real time.
    pub(crate) clock_faults: AtomicU64,
    /// Ring frames before this index are stale (a seek): the callback fades
    /// out over [`FLUSH_FADE_MS`] and drops the rest instead of playing it.
    pub(crate) flush_to: AtomicU64,
}

/// Fade applied to the audible stale audio when the ring is flushed.
pub const FLUSH_FADE_MS: f32 = 5.0;

impl Default for OutputShared {
    fn default() -> Self {
        OutputShared {
            volume_bits: AtomicU32::new(1.0f32.to_bits()),
            underruns: AtomicU64::new(0),
            frames_out: AtomicU64::new(0),
            expecting: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            reconnects: AtomicU64::new(0),
            latency_frames: AtomicU64::new(0),
            silence_run: AtomicU64::new(0),
            device_xruns: AtomicU64::new(0),
            clock_faults: AtomicU64::new(0),
            flush_to: AtomicU64::new(0),
        }
    }
}

impl OutputShared {
    pub fn set_volume(&self, v: f32) {
        self.volume_bits
            .store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }
    pub fn volume(&self) -> f32 {
        f32::from_bits(self.volume_bits.load(Ordering::Relaxed))
    }
    /// Reported by a backend: frames handed over but not yet audible.
    pub fn set_latency_frames(&self, frames: u64) {
        self.latency_frames.store(frames, Ordering::Relaxed);
    }
    /// Real frames handed over but not yet audible: the device latency,
    /// less the silence pulled after them (which pushes them out).
    pub fn unheard_frames(&self) -> u64 {
        self.latency_frames
            .load(Ordering::Relaxed)
            .saturating_sub(self.silence_run.load(Ordering::Relaxed))
    }
    /// Frames the device has actually played.
    pub fn heard_frames(&self) -> u64 {
        self.frames_out
            .load(Ordering::Relaxed)
            .saturating_sub(self.unheard_frames())
    }
}

/// Checks that a device consumes frames no faster than its nominal rate.
///
/// A working device pulls at most `rate` frames per second; one that pulls
/// faster is not playing (a free-running or mis-rated stream: the position
/// races ahead and nothing is heard). Fed from a non-real-time thread.
#[derive(Debug, Clone)]
pub struct ClockWatch {
    rate: f64,
    window: Duration,
    start: Option<(std::time::Instant, u64)>,
    /// Consumption ratio of the last complete window (1.0 = real time).
    pub last_ratio: Option<f64>,
}

impl ClockWatch {
    /// Ratio above which the clock counts as broken: a window may hold one
    /// device period more than its share, so allow generous jitter.
    pub const LIMIT: f64 = 1.25;

    pub fn new(rate: u32, window: Duration) -> Self {
        ClockWatch {
            rate: f64::from(rate),
            window,
            start: None,
            last_ratio: None,
        }
    }

    /// Feeds the frame counter at `now`. Returns true when a full window
    /// was consumed faster than [`ClockWatch::LIMIT`] × real time.
    pub fn check(&mut self, now: std::time::Instant, frames: u64) -> bool {
        let Some((t0, f0)) = self.start else {
            self.start = Some((now, frames));
            return false;
        };
        let dt = now.duration_since(t0);
        if dt < self.window {
            return false;
        }
        self.start = Some((now, frames));
        let ratio = frames.saturating_sub(f0) as f64 / (dt.as_secs_f64() * self.rate);
        self.last_ratio = Some(ratio);
        ratio > Self::LIMIT
    }

    /// Starts a new window (after a reconnect).
    pub fn restart(&mut self) {
        self.start = None;
    }
}

/// Per-callback state kept by a backend (current smoothed gain, flush fade).
#[derive(Debug, Clone, Copy)]
pub struct FillState {
    gain: f32,
    step: f32,
    fade_len: u32,
    fade_left: u32,
    seen_flush: u64,
}

impl FillState {
    /// `rate`: device rate; the gain glides to its target over ~10 ms.
    pub fn new(rate: u32) -> Self {
        FillState {
            gain: 1.0,
            step: 1.0 / (rate as f32 * 0.010),
            fade_len: ((rate as f32 * FLUSH_FADE_MS * 0.001) as u32).max(1),
            fade_left: 0,
            seen_flush: 0,
        }
    }
}

/// Fills `out` (interleaved stereo) from the ring. Real-time safe: no locks,
/// no allocation. Returns the number of frames that came from the ring.
///
/// After a flush request ([`OutputShared::flush_to`]) the stale frames still
/// in the ring are faded out over [`FLUSH_FADE_MS`] and the rest dropped
/// (counted as taken, so frame counters stay in the ring's domain).
#[inline]
pub fn fill(
    out: &mut [f32],
    ring: &mut Consumer<f32>,
    shared: &OutputShared,
    st: &mut FillState,
) -> usize {
    let target = shared.volume();
    let frames = out.len() / CHANNELS;
    let mut taken = shared.frames_out.load(Ordering::Relaxed);
    let flush = shared.flush_to.load(Ordering::Relaxed);
    if flush > st.seen_flush {
        st.seen_flush = flush;
        st.fade_left = st.fade_len;
    }
    let start = taken;
    let mut audible = 0;
    for f in 0..frames {
        if st.gain < target {
            st.gain = (st.gain + st.step).min(target);
        } else if st.gain > target {
            st.gain = (st.gain - st.step).max(target);
        }
        let o = &mut out[f * CHANNELS..f * CHANNELS + CHANNELS];
        if taken < flush && st.fade_left == 0 {
            // Drop the stale remainder in one go.
            while taken < flush && ring.slots() >= CHANNELS {
                for _ in 0..CHANNELS {
                    let _ = ring.pop();
                }
                taken += 1;
            }
        }
        if ring.slots() >= CHANNELS {
            let g = if taken < flush {
                st.fade_left -= 1;
                st.gain * (st.fade_left as f32 / st.fade_len as f32)
            } else {
                audible += 1;
                st.gain
            };
            for x in o.iter_mut() {
                *x = ring.pop().unwrap_or(0.0) * g;
            }
            taken += 1;
        } else {
            o.fill(0.0);
        }
    }
    let got = (taken - start) as usize;
    shared.frames_out.store(taken, Ordering::Relaxed);
    if audible == frames {
        shared.silence_run.store(0, Ordering::Relaxed);
    } else if audible > 0 {
        // Real frames first, then padding: the run restarts after them.
        shared
            .silence_run
            .store((frames - audible) as u64, Ordering::Relaxed);
    } else {
        shared
            .silence_run
            .fetch_add(frames as u64, Ordering::Relaxed);
    }
    if audible < frames && shared.expecting.load(Ordering::Relaxed) {
        shared.underruns.fetch_add(1, Ordering::Relaxed);
    }
    got
}

/// An audio output the engine can render into.
pub trait Output: Send {
    /// Device sample rate; the engine renders at this rate.
    fn sample_rate(&self) -> u32;
    /// Starts pulling from `ring`.
    fn start(&mut self, ring: Consumer<f32>, shared: Arc<OutputShared>) -> Result<(), OutputError>;
    /// Stops pulling. Idempotent.
    fn stop(&mut self);
}

/// How the capture output pulls audio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureMode {
    /// Record exactly what the engine produced, never padding: for sample-exact tests.
    Exact,
    /// Behave like a device: pull `period` frames on a real-time clock, padding with silence.
    Realtime { period: usize },
}

/// Test/headless output that records everything into memory.
#[derive(Debug)]
pub struct CaptureOutput {
    rate: u32,
    mode: CaptureMode,
    recorded: Arc<Mutex<Vec<f32>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl CaptureOutput {
    pub fn new(rate: u32, mode: CaptureMode) -> Self {
        CaptureOutput {
            rate,
            mode,
            recorded: Arc::default(),
            stop: Arc::default(),
            thread: None,
        }
    }

    /// Handle to the recording (interleaved stereo).
    pub fn recording(&self) -> Arc<Mutex<Vec<f32>>> {
        self.recorded.clone()
    }
}

impl Output for CaptureOutput {
    fn sample_rate(&self) -> u32 {
        self.rate
    }

    fn start(
        &mut self,
        mut ring: Consumer<f32>,
        shared: Arc<OutputShared>,
    ) -> Result<(), OutputError> {
        let rec = self.recorded.clone();
        let stop = self.stop.clone();
        let mode = self.mode;
        let rate = self.rate;
        self.thread = Some(
            std::thread::Builder::new()
                .name("tonearm-capture".into())
                .spawn(move || {
                    let mut st = FillState::new(rate);
                    let period = match mode {
                        CaptureMode::Exact => 1024,
                        CaptureMode::Realtime { period } => period,
                    };
                    let mut buf = vec![0f32; period * CHANNELS];
                    if let CaptureMode::Realtime { .. } = mode {
                        // Like a device: a pulled period plays out over the next tick.
                        shared.set_latency_frames(period as u64 / 2);
                    }
                    let tick = Duration::from_secs_f64(period as f64 / f64::from(rate));
                    let mut next = std::time::Instant::now();
                    while !stop.load(Ordering::Relaxed) {
                        match mode {
                            CaptureMode::Exact => {
                                let avail = (ring.slots() / CHANNELS).min(period);
                                if avail == 0 {
                                    std::thread::sleep(Duration::from_micros(500));
                                    continue;
                                }
                                let got =
                                    fill(&mut buf[..avail * CHANNELS], &mut ring, &shared, &mut st);
                                rec.lock()
                                    .unwrap()
                                    .extend_from_slice(&buf[..got * CHANNELS]);
                            }
                            CaptureMode::Realtime { .. } => {
                                next += tick;
                                fill(&mut buf, &mut ring, &shared, &mut st);
                                rec.lock().unwrap().extend_from_slice(&buf);
                                let now = std::time::Instant::now();
                                if next > now {
                                    std::thread::sleep(next - now);
                                }
                            }
                        }
                    }
                })
                .map_err(|e| OutputError::Device(e.to_string()))?,
        );
        Ok(())
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Plays in real time into nothing: for machines without an audio device
/// (a headless hub, CI) so the engine's timing still behaves like a device.
#[derive(Debug)]
pub struct NullOutput {
    rate: u32,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl NullOutput {
    pub fn new(rate: u32) -> Self {
        NullOutput {
            rate,
            stop: Arc::default(),
            thread: None,
        }
    }
}

impl Output for NullOutput {
    fn sample_rate(&self) -> u32 {
        self.rate
    }

    fn start(
        &mut self,
        mut ring: Consumer<f32>,
        shared: Arc<OutputShared>,
    ) -> Result<(), OutputError> {
        let stop = self.stop.clone();
        let rate = self.rate;
        self.thread = Some(
            std::thread::Builder::new()
                .name("tonearm-null-out".into())
                .spawn(move || {
                    const PERIOD: usize = 1024;
                    let mut st = FillState::new(rate);
                    let mut buf = vec![0f32; PERIOD * CHANNELS];
                    shared.set_latency_frames(PERIOD as u64 / 2);
                    let tick = Duration::from_secs_f64(PERIOD as f64 / f64::from(rate));
                    let mut next = std::time::Instant::now();
                    while !stop.load(Ordering::Relaxed) {
                        next += tick;
                        fill(&mut buf, &mut ring, &shared, &mut st);
                        let now = std::time::Instant::now();
                        if next > now {
                            std::thread::sleep(next - now);
                        } else {
                            next = now;
                        }
                    }
                })
                .map_err(|e| OutputError::Device(e.to_string()))?,
        );
        Ok(())
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(feature = "cpal-output")]
pub use self::device::CpalOutput;

#[cfg(feature = "cpal-output")]
mod device {
    use super::*;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{SampleFormat, SizedSample};
    use std::sync::mpsc;
    use tonearm_dsp::output_format::{self, Dither, OutputFormat};

    /// The system's default output device (PipeWire/PulseAudio/ALSA on Linux,
    /// AAudio on Android).
    ///
    /// A dedicated thread owns the stream. When the stream fails — the device
    /// went away, Bluetooth headphones connected or disconnected and Android
    /// disconnected the stream — the thread reopens the *current* default
    /// device and resumes from the same ring buffer, so playback continues.
    pub struct CpalOutput {
        name: String,
        rate: u32,
        format: OutputFormat,
        stop: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl std::fmt::Debug for CpalOutput {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("CpalOutput")
                .field("name", &self.name)
                .field("rate", &self.rate)
                .finish_non_exhaustive()
        }
    }

    fn default_device() -> Result<(cpal::Device, cpal::SupportedStreamConfig), OutputError> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or(OutputError::NoDevice)?;
        let config = device
            .default_output_config()
            .map_err(|e| OutputError::Device(e.to_string()))?;
        Ok((device, config))
    }

    /// Rate for the output-format settings (A16.8) on `device`.
    fn pick_rate(device: &cpal::Device, default: u32, f: &OutputFormat) -> u32 {
        let ranges: Vec<(u32, u32)> = device
            .supported_output_configs()
            .map(|it| {
                it.map(|c| (c.min_sample_rate(), c.max_sample_rate()))
                    .collect()
            })
            .unwrap_or_default();
        output_format::choose_rate(f, default, &ranges)
    }

    fn pick_format(default: SampleFormat, f: &OutputFormat) -> SampleFormat {
        match f.sample_format {
            output_format::SampleFormat::Auto => default,
            output_format::SampleFormat::F32 => SampleFormat::F32,
            output_format::SampleFormat::I16 => SampleFormat::I16,
            output_format::SampleFormat::I24 | output_format::SampleFormat::I32 => {
                SampleFormat::I32
            }
        }
    }

    type SharedRing = Arc<Mutex<Consumer<f32>>>;

    /// Device sample types, converted with rounding and clamping
    /// (`output_format::to_i16` and friends) rather than cpal's truncating casts.
    trait DeviceSample: SizedSample + Send + 'static {
        fn from_f32(s: f32) -> Self;
    }
    impl DeviceSample for f32 {
        #[inline]
        fn from_f32(s: f32) -> Self {
            // The limiter holds the ceiling; this only guards against NaN/overs.
            if s.is_finite() {
                s.clamp(-1.0, 1.0)
            } else {
                0.0
            }
        }
    }
    impl DeviceSample for i16 {
        #[inline]
        fn from_f32(s: f32) -> Self {
            output_format::to_i16(s)
        }
    }
    impl DeviceSample for u16 {
        #[inline]
        fn from_f32(s: f32) -> Self {
            output_format::to_u16(s)
        }
    }
    impl DeviceSample for i32 {
        #[inline]
        fn from_f32(s: f32) -> Self {
            output_format::to_i32(s)
        }
    }

    fn build<T>(
        device: &cpal::Device,
        channels: usize,
        rate: u32,
        ring: SharedRing,
        shared: Arc<OutputShared>,
        dither_bits: Option<u32>,
    ) -> Result<cpal::Stream, OutputError>
    where
        T: DeviceSample,
    {
        let err_shared = shared.clone();
        let mut st = FillState::new(rate);
        // TPDF dither for 16-bit outputs; `None` passes samples unchanged.
        let mut dither = dither_bits.map(Dither::new);
        let mut scratch = [0f32; 512 * CHANNELS];
        let config = cpal::StreamConfig {
            channels: channels as u16,
            sample_rate: rate,
            buffer_size: cpal::BufferSize::Default,
        };
        device
            .build_output_stream::<T, _, _>(
                config,
                move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
                    // Unheard after this callback: the device latency up to
                    // the first frame of this buffer, plus on average half
                    // the buffer (two atomics; no allocation or locking).
                    let ts = info.timestamp();
                    let lat = ts.playback.duration_since(ts.callback);
                    let frames_here = (data.len() / channels.max(1)) as u64;
                    let lat_frames = (lat.as_secs_f64() * f64::from(rate)) as u64 + frames_here / 2;
                    shared.latency_frames.store(lat_frames, Ordering::Relaxed);
                    // The ring is only contended while the output reconnects.
                    let Ok(mut ring) = ring.try_lock() else {
                        data.iter_mut().for_each(|s| *s = T::from_f32(0.0));
                        return;
                    };
                    // Fixed-size pieces through a stack buffer: no allocation.
                    let frames = data.len() / channels.max(1);
                    let mut done = 0;
                    while done < frames {
                        let n = (frames - done).min(512);
                        fill(&mut scratch[..n * CHANNELS], &mut ring, &shared, &mut st);
                        if let Some(d) = &mut dither {
                            for s in &mut scratch[..n * CHANNELS] {
                                *s = d.apply(*s);
                            }
                        }
                        for f in 0..n {
                            let (l, r) = (scratch[f * 2], scratch[f * 2 + 1]);
                            let out = &mut data[(done + f) * channels..(done + f + 1) * channels];
                            match channels {
                                1 => out[0] = T::from_f32(0.5 * (l + r)),
                                _ => {
                                    out[0] = T::from_f32(l);
                                    out[1] = T::from_f32(r);
                                    for o in &mut out[2..] {
                                        *o = T::from_f32(0.0);
                                    }
                                }
                            }
                        }
                        done += n;
                    }
                },
                // Called from the audio thread: atomics only, the output
                // thread logs. An xrun is a glitch the backend recovers from
                // and a reroute keeps the stream running: neither is a reason
                // to rebuild the stream (which costs a ~300 ms gap).
                move |e: cpal::Error| match e.kind() {
                    cpal::ErrorKind::Xrun => {
                        err_shared.device_xruns.fetch_add(1, Ordering::Relaxed);
                    }
                    cpal::ErrorKind::DeviceChanged => {}
                    _ => err_shared.failed.store(true, Ordering::Relaxed),
                },
                None,
            )
            .map_err(|e| OutputError::Device(e.to_string()))
    }

    /// Opens the current default device at `rate` and starts it.
    fn open_stream(
        rate: u32,
        format: &OutputFormat,
        ring: &SharedRing,
        shared: &Arc<OutputShared>,
    ) -> Result<(cpal::Stream, String), OutputError> {
        let (device, config) = default_device()?;
        let channels = usize::from(config.channels()).max(1);
        let (r, s) = (ring.clone(), shared.clone());
        let sample_format = pick_format(config.sample_format(), format);
        tracing::info!(
            rate,
            device_default_rate = config.sample_rate(),
            channels,
            format = ?sample_format,
            "opening audio output"
        );
        let stream = match sample_format {
            SampleFormat::F32 => build::<f32>(&device, channels, rate, r, s, None)?,
            SampleFormat::I16 => build::<i16>(&device, channels, rate, r, s, Some(16))?,
            SampleFormat::I32 => build::<i32>(&device, channels, rate, r, s, None)?,
            SampleFormat::U16 => build::<u16>(&device, channels, rate, r, s, Some(16))?,
            other => {
                return Err(OutputError::Device(format!(
                    "unsupported sample format {other:?}"
                )));
            }
        };
        stream
            .play()
            .map_err(|e| OutputError::Device(e.to_string()))?;
        let name = device
            .description()
            .map(|d| d.to_string())
            .unwrap_or_else(|_| "unknown".into());
        Ok((stream, name))
    }

    impl CpalOutput {
        pub fn open_default() -> Result<Self, OutputError> {
            Self::open_with(&OutputFormat::default())
        }

        /// The default device with output-format settings (A16.8): maximum or
        /// fixed rate and sample format, applied when the device supports them.
        pub fn open_with(format: &OutputFormat) -> Result<Self, OutputError> {
            let (device, config) = default_device()?;
            Ok(CpalOutput {
                name: device
                    .description()
                    .map(|d| d.to_string())
                    .unwrap_or_else(|_| "unknown".into()),
                rate: pick_rate(&device, config.sample_rate(), format),
                format: format.clone(),
                stop: Arc::default(),
                thread: None,
            })
        }

        pub fn device_name(&self) -> String {
            self.name.clone()
        }
    }

    impl Output for CpalOutput {
        fn sample_rate(&self) -> u32 {
            self.rate
        }

        fn start(
            &mut self,
            ring: Consumer<f32>,
            shared: Arc<OutputShared>,
        ) -> Result<(), OutputError> {
            let ring: SharedRing = Arc::new(Mutex::new(ring));
            let rate = self.rate;
            let format = self.format.clone();
            let stop = self.stop.clone();
            let (ready_tx, ready_rx) = mpsc::channel();
            let thread = std::thread::Builder::new()
                .name("tonearm-output".into())
                .spawn(move || {
                    // The stream lives on this thread (cpal streams are not Send everywhere).
                    let mut stream = match open_stream(rate, &format, &ring, &shared) {
                        Ok((s, _)) => {
                            let _ = ready_tx.send(Ok(()));
                            Some(s)
                        }
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                            return;
                        }
                    };
                    let mut retry = Duration::from_millis(100);
                    let mut watch = ClockWatch::new(rate, Duration::from_secs(3));
                    let mut xruns = 0u64;
                    let mut last_xrun_log = std::time::Instant::now();
                    while !stop.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(100));
                        let now = std::time::Instant::now();
                        let x = shared.device_xruns.load(Ordering::Relaxed);
                        if x != xruns && now.duration_since(last_xrun_log) >= Duration::from_secs(5)
                        {
                            tracing::warn!(total = x, "audio device underruns");
                            xruns = x;
                            last_xrun_log = now;
                        }
                        if watch.check(now, shared.frames_out.load(Ordering::Relaxed)) {
                            // Faster than real time: nothing is being played.
                            tracing::warn!(
                                ratio = watch.last_ratio,
                                rate,
                                "audio device consumes faster than real time; reopening"
                            );
                            shared.clock_faults.fetch_add(1, Ordering::Relaxed);
                            shared.failed.store(true, Ordering::Relaxed);
                        }
                        if !shared.failed.load(Ordering::Relaxed) {
                            continue;
                        }
                        tracing::warn!("audio output failed; reconnecting");
                        // Reconnect to whatever the default output is now.
                        drop(stream.take());
                        std::thread::sleep(retry);
                        match open_stream(rate, &format, &ring, &shared) {
                            Ok((s, name)) => {
                                tracing::info!(device = %name, "audio output reconnected");
                                shared.failed.store(false, Ordering::Relaxed);
                                shared.reconnects.fetch_add(1, Ordering::Relaxed);
                                watch.restart();
                                stream = Some(s);
                                retry = Duration::from_millis(100);
                            }
                            Err(e) => {
                                tracing::warn!(error = %e, "audio output still unavailable");
                                retry = (retry * 2).min(Duration::from_secs(2));
                            }
                        }
                    }
                    drop(stream);
                })
                .map_err(|e| OutputError::Device(e.to_string()))?;
            match ready_rx.recv() {
                Ok(Ok(())) => {
                    self.thread = Some(thread);
                    Ok(())
                }
                Ok(Err(e)) => {
                    let _ = thread.join();
                    Err(e)
                }
                Err(_) => Err(OutputError::Device("output thread exited".into())),
            }
        }

        fn stop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn clock_watch_flags_a_device_running_faster_than_real_time() {
        let t0 = Instant::now();
        let s = |ms: u64| t0 + Duration::from_millis(ms);
        // Real time with period jitter: never flagged.
        let mut w = ClockWatch::new(48_000, Duration::from_secs(3));
        let mut frames = 0u64;
        for step in 0..=100u64 {
            assert!(!w.check(s(step * 100), frames), "real time flagged");
            frames += 4_800 + if step % 2 == 0 { 1_024 } else { 0 } - 512;
        }
        // Paused (no frames): not flagged either.
        assert!(!w.check(s(20_000), frames));
        assert!(!w.check(s(24_000), frames));
        // Twice real time: flagged at the end of a window.
        let mut w = ClockWatch::new(48_000, Duration::from_secs(3));
        let mut frames = 0u64;
        let mut flagged = false;
        for step in 0..=40u64 {
            flagged |= w.check(s(step * 100), frames);
            frames += 9_600;
        }
        assert!(flagged);
        assert!(w.last_ratio.unwrap() > 1.9);
    }

    #[test]
    fn heard_frames_subtract_the_device_latency() {
        let sh = OutputShared::default();
        sh.frames_out.store(10_000, Ordering::Relaxed);
        sh.set_latency_frames(1_500);
        assert_eq!(sh.heard_frames(), 8_500);
        // Silence pulled after the last real frame pushes it out.
        sh.silence_run.store(1_000, Ordering::Relaxed);
        assert_eq!(sh.heard_frames(), 9_500);
        sh.silence_run.store(4_000, Ordering::Relaxed);
        assert_eq!(sh.heard_frames(), 10_000);
        sh.silence_run.store(0, Ordering::Relaxed);
        sh.set_latency_frames(20_000);
        assert_eq!(sh.heard_frames(), 0);
    }
}
