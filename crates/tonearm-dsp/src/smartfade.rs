//! Smart fades (A16.7): an RMS envelope computed while a track is decoded
//! (ahead of playback) finds where its sound starts and where its trailing
//! quiet tail begins. The engine then crossfades at those points instead of
//! the file edges, falling back to fixed fades when the analysis is not
//! available. The algorithm is ours (UNKNOWNS DSP-04).

/// Analysis window.
pub const WINDOW_MS: f32 = 50.0;
/// Tail analysed (the last seconds of the track).
pub const TAIL_S: f32 = 12.0;
/// A window is audible above this RMS (dBFS) at the start.
pub const LEAD_DB: f32 = -50.0;
/// The tail is quiet below `max(TAIL_FLOOR_DB, loudest − TAIL_DROP_DB)`.
pub const TAIL_DROP_DB: f32 = 30.0;
pub const TAIL_FLOOR_DB: f32 = -50.0;
/// Leading silence longer than this is not trimmed (intentional intros).
pub const MAX_LEAD_S: f32 = 5.0;

const RING: usize = 256;

#[derive(Debug, Clone)]
pub struct Envelope {
    window: u64,
    frames: u64,
    acc: f64,
    acc_n: u64,
    lead: Option<u64>,
    loudest_db: f32,
    /// (start frame, RMS dB) of the last windows.
    ring: [(u64, f32); RING],
    ring_len: usize,
    ring_head: usize,
    max_lead: u64,
    tail_windows: usize,
    track_lead: bool,
}

impl Envelope {
    /// `from_start`: the analysis starts at the beginning of the track (not
    /// after a seek), so the lead-in can be measured.
    pub fn new(rate: u32, from_start: bool) -> Self {
        let window = ((WINDOW_MS * 0.001 * rate as f32) as u64).max(1);
        Envelope {
            window,
            frames: 0,
            acc: 0.0,
            acc_n: 0,
            lead: None,
            loudest_db: -200.0,
            ring: [(0, -200.0); RING],
            ring_len: 0,
            ring_head: 0,
            max_lead: (MAX_LEAD_S * rate as f32) as u64,
            tail_windows: ((TAIL_S * 1000.0 / WINDOW_MS) as usize).min(RING),
            track_lead: from_start,
        }
    }

    pub fn push(&mut self, interleaved: &[f32], channels: usize) {
        for f in interleaved.chunks_exact(channels.max(1)) {
            let e: f32 = f.iter().map(|s| s * s).sum::<f32>() / channels as f32;
            self.acc += f64::from(e);
            self.acc_n += 1;
            self.frames += 1;
            if self.acc_n == self.window {
                self.close_window();
            }
        }
    }

    fn close_window(&mut self) {
        let rms = (self.acc / self.acc_n as f64).sqrt() as f32;
        let db = crate::util::lin_to_db(rms);
        let start = self.frames - self.acc_n;
        self.acc = 0.0;
        self.acc_n = 0;
        if self.track_lead && self.lead.is_none() && db > LEAD_DB && start <= self.max_lead {
            self.lead = Some(start);
        }
        self.loudest_db = self.loudest_db.max(db);
        let i = (self.ring_head + self.ring_len) % RING;
        self.ring[i] = (start, db);
        if self.ring_len < RING {
            self.ring_len += 1;
        } else {
            self.ring_head = (self.ring_head + 1) % RING;
        }
    }

    /// First audible frame, when the track starts with silence.
    pub fn lead(&self) -> Option<u64> {
        self.lead.filter(|&l| l > 0)
    }

    /// Frame where the trailing quiet part begins, once the whole track was
    /// pushed. `None` when the track ends loud (no quiet tail).
    pub fn tail_start(&self) -> Option<u64> {
        let thr = TAIL_FLOOR_DB.max(self.loudest_db - TAIL_DROP_DB);
        let n = self.ring_len.min(self.tail_windows);
        let mut start = None;
        for k in 0..n {
            let i = (self.ring_head + self.ring_len - 1 - k) % RING;
            let (s, db) = self.ring[i];
            if db < thr {
                start = Some(s);
            } else {
                break;
            }
        }
        start.filter(|&s| s < self.frames)
    }

    /// Whether the first audible window has been seen (lead may be 0).
    pub fn lead_known(&self) -> bool {
        self.lead.is_some()
    }

    pub fn frames(&self) -> u64 {
        self.frames
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_lead_and_tail() {
        let rate = 1000; // 50-frame windows
        let mut e = Envelope::new(rate, true);
        let mut v = vec![0.0f32; 500];
        v.extend((0..3000).map(|i| 0.5 * (i as f32 * 0.7).sin()));
        v.extend((0..1000).map(|i| 0.0005 * (i as f32 * 0.7).sin()));
        e.push(&v, 1);
        assert_eq!(e.lead(), Some(500));
        assert_eq!(e.tail_start(), Some(3500));
    }

    #[test]
    fn loud_ending_has_no_tail() {
        let mut e = Envelope::new(1000, false);
        let v: Vec<f32> = (0..3000).map(|i| 0.5 * (i as f32 * 0.7).sin()).collect();
        e.push(&v, 1);
        assert_eq!(e.tail_start(), None);
        assert_eq!(e.lead(), None);
    }
}
