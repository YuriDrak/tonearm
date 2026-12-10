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
}

impl Default for OutputShared {
    fn default() -> Self {
        OutputShared {
            volume_bits: AtomicU32::new(1.0f32.to_bits()),
            underruns: AtomicU64::new(0),
            frames_out: AtomicU64::new(0),
            expecting: AtomicBool::new(false),
            failed: AtomicBool::new(false),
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
}

/// Per-callback state kept by a backend (current smoothed gain).
#[derive(Debug, Clone, Copy)]
pub struct FillState {
    gain: f32,
    step: f32,
}

impl FillState {
    /// `rate`: device rate; the gain glides to its target over ~10 ms.
    pub fn new(rate: u32) -> Self {
        FillState {
            gain: 1.0,
            step: 1.0 / (rate as f32 * 0.010),
        }
    }
}

/// Fills `out` (interleaved stereo) from the ring. Real-time safe: no locks,
/// no allocation. Returns the number of frames that came from the ring.
#[inline]
pub fn fill(
    out: &mut [f32],
    ring: &mut Consumer<f32>,
    shared: &OutputShared,
    st: &mut FillState,
) -> usize {
    let target = shared.volume();
    let frames = out.len() / CHANNELS;
    let mut got = 0;
    for f in 0..frames {
        if st.gain < target {
            st.gain = (st.gain + st.step).min(target);
        } else if st.gain > target {
            st.gain = (st.gain - st.step).max(target);
        }
        if ring.slots() >= CHANNELS {
            for c in 0..CHANNELS {
                out[f * CHANNELS + c] = ring.pop().unwrap_or(0.0) * st.gain;
            }
            got += 1;
        } else {
            out[f * CHANNELS..f * CHANNELS + CHANNELS].fill(0.0);
        }
    }
    shared.frames_out.fetch_add(got as u64, Ordering::Relaxed);
    if got < frames && shared.expecting.load(Ordering::Relaxed) {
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
    use cpal::{FromSample, SampleFormat, SizedSample};

    /// The system's default output device (PipeWire/PulseAudio/ALSA on Linux, AAudio on Android).
    pub struct CpalOutput {
        device: cpal::Device,
        config: cpal::SupportedStreamConfig,
        stream: Option<cpal::Stream>,
    }

    impl std::fmt::Debug for CpalOutput {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("CpalOutput")
                .field("config", &self.config)
                .finish_non_exhaustive()
        }
    }

    impl CpalOutput {
        pub fn open_default() -> Result<Self, OutputError> {
            let host = cpal::default_host();
            let device = host.default_output_device().ok_or(OutputError::NoDevice)?;
            let config = device
                .default_output_config()
                .map_err(|e| OutputError::Device(e.to_string()))?;
            Ok(CpalOutput {
                device,
                config,
                stream: None,
            })
        }

        pub fn device_name(&self) -> String {
            self.device
                .description()
                .map(|d| d.to_string())
                .unwrap_or_else(|_| "unknown".into())
        }

        fn build<T>(
            &self,
            mut ring: Consumer<f32>,
            shared: Arc<OutputShared>,
        ) -> Result<cpal::Stream, OutputError>
        where
            T: SizedSample + FromSample<f32>,
        {
            let channels = usize::from(self.config.channels());
            let rate = self.config.sample_rate();
            let err_shared = shared.clone();
            let mut st = FillState::new(rate);
            let mut scratch = [0f32; 512 * CHANNELS];
            self.device
                .build_output_stream::<T, _, _>(
                    self.config.config(),
                    move |data: &mut [T], _| {
                        // Process in fixed-size pieces through a stack buffer: no allocation.
                        let frames = data.len() / channels.max(1);
                        let mut done = 0;
                        while done < frames {
                            let n = (frames - done).min(512);
                            fill(&mut scratch[..n * CHANNELS], &mut ring, &shared, &mut st);
                            for f in 0..n {
                                let (l, r) = (scratch[f * 2], scratch[f * 2 + 1]);
                                let out =
                                    &mut data[(done + f) * channels..(done + f + 1) * channels];
                                match channels {
                                    1 => out[0] = T::from_sample(0.5 * (l + r)),
                                    _ => {
                                        out[0] = T::from_sample(l);
                                        out[1] = T::from_sample(r);
                                        for o in &mut out[2..] {
                                            *o = T::from_sample(0.0);
                                        }
                                    }
                                }
                            }
                            done += n;
                        }
                    },
                    move |e| {
                        tracing::warn!(error = %e, "output stream error");
                        err_shared.failed.store(true, Ordering::Relaxed);
                    },
                    None,
                )
                .map_err(|e| OutputError::Device(e.to_string()))
        }
    }

    impl Output for CpalOutput {
        fn sample_rate(&self) -> u32 {
            self.config.sample_rate()
        }

        fn start(
            &mut self,
            ring: Consumer<f32>,
            shared: Arc<OutputShared>,
        ) -> Result<(), OutputError> {
            let stream = match self.config.sample_format() {
                SampleFormat::F32 => self.build::<f32>(ring, shared)?,
                SampleFormat::I16 => self.build::<i16>(ring, shared)?,
                SampleFormat::I32 => self.build::<i32>(ring, shared)?,
                SampleFormat::U16 => self.build::<u16>(ring, shared)?,
                other => {
                    return Err(OutputError::Device(format!(
                        "unsupported sample format {other:?}"
                    )));
                }
            };
            stream
                .play()
                .map_err(|e| OutputError::Device(e.to_string()))?;
            self.stream = Some(stream);
            Ok(())
        }

        fn stop(&mut self) {
            self.stream = None;
        }
    }
}
