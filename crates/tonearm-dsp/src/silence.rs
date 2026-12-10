//! Skip silence (A16.6): shortens long silences, never touches sound.
//!
//! A frame counts as silent once every channel has stayed under the
//! threshold for [`HOLD_MS`]. Silent frames beyond the first
//! [`KEEP_MS`] of a silence are dropped. No look-ahead: the stage adds no
//! latency, onsets are never cut, and since it works on the mixed stream
//! after the gapless splice, track boundaries stay sample-exact (only the
//! silence around them gets shorter). Defaults are ours (UNKNOWNS DSP-09).

/// Level under which audio counts as silence (−55 dBFS).
pub const THRESHOLD: f32 = 0.001_778;
/// Quiet time before a frame counts as silent.
pub const HOLD_MS: f32 = 20.0;
/// Silence kept at the start of each silent stretch.
pub const KEEP_MS: f32 = 400.0;

#[derive(Debug, Clone)]
pub struct SilenceSkipper {
    enabled: bool,
    hold: u64,
    keep: u64,
    since_sound: u64,
    dropped: u64,
}

impl SilenceSkipper {
    pub fn new(rate: u32) -> Self {
        SilenceSkipper {
            enabled: false,
            hold: (HOLD_MS * 0.001 * rate as f32) as u64,
            keep: (KEEP_MS * 0.001 * rate as f32) as u64,
            since_sound: 0,
            dropped: 0,
        }
    }

    pub fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Frames dropped so far.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    pub fn reset(&mut self) {
        self.since_sound = 0;
    }

    /// Compacts `buf` in place; returns the frames kept.
    pub fn process(&mut self, buf: &mut [f32], channels: usize) -> usize {
        let frames = buf.len() / channels;
        if !self.enabled {
            return frames;
        }
        let mut w = 0;
        for r in 0..frames {
            let f = &buf[r * channels..(r + 1) * channels];
            if f.iter().any(|s| s.abs() > THRESHOLD) {
                self.since_sound = 0;
            } else {
                self.since_sound += 1;
            }
            if self.since_sound > self.hold + self.keep {
                self.dropped += 1;
                continue;
            }
            if w != r {
                buf.copy_within(r * channels..(r + 1) * channels, w * channels);
            }
            w += 1;
        }
        w
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_silence_is_shortened_sound_kept() {
        let rate = 1000;
        let mut s = SilenceSkipper::new(rate);
        s.set_enabled(true);
        // 1 s tone, 3 s silence, 1 s tone (mono).
        let mut buf: Vec<f32> = (0..1000).map(|i| 0.5 * (i as f32).sin()).collect();
        buf.extend(std::iter::repeat_n(0.0, 3000));
        buf.extend((0..1000).map(|i| 0.5 * (i as f32).sin() + 0.01));
        let kept = s.process(&mut buf, 1);
        assert_eq!(kept, 2000 + 20 + 400);
        // The second tone is intact.
        let tail = &buf[kept - 1000..kept];
        let expect: Vec<f32> = (0..1000).map(|i| 0.5 * (i as f32).sin() + 0.01).collect();
        assert_eq!(tail, &expect[..]);
    }

    #[test]
    fn short_silence_untouched() {
        let mut s = SilenceSkipper::new(1000);
        s.set_enabled(true);
        let mut buf = vec![0.5f32; 100];
        buf.extend(std::iter::repeat_n(0.0, 300));
        buf.extend(vec![0.5f32; 100]);
        assert_eq!(s.process(&mut buf, 1), 500);
    }
}
