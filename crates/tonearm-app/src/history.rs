//! Play/skip decisions for the history (A09 §F9.1).

use tonearm_core::model::PlayOutcome;
use tonearm_playback::EndReason;

/// Without a known duration, this much listening counts as a play.
pub const UNKNOWN_DURATION_PLAY_MS: u64 = 240_000;

/// History thresholds, read from settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Thresholds {
    /// Percentage of the track that must be heard to count as played.
    pub played_pct: u8,
    /// A manual skip after this many seconds is not counted as a skip.
    pub skip_s: u32,
}

impl Default for Thresholds {
    fn default() -> Self {
        Thresholds {
            played_pct: tonearm_core::settings::PLAYED_THRESHOLD_PCT.default_value(),
            skip_s: tonearm_core::settings::SKIP_THRESHOLD_S.default_value(),
        }
    }
}

/// Decides what (if anything) to record when an item stops playing.
///
/// * **Played** once `played_pct` of the duration was heard (seeked-over audio
///   does not count), whatever ended the item.
/// * **Skipped** when the user moved on (manual skip) before `skip_s` seconds.
/// * Nothing otherwise: stops, errors and late skips leave no history entry.
pub fn outcome(
    t: Thresholds,
    listened_ms: u64,
    duration_ms: Option<u64>,
    reason: EndReason,
) -> Option<PlayOutcome> {
    let played = match duration_ms {
        Some(d) if d > 0 => listened_ms * 100 >= d * u64::from(t.played_pct),
        _ => listened_ms >= UNKNOWN_DURATION_PLAY_MS,
    };
    if played && reason != EndReason::Error {
        Some(PlayOutcome::Played)
    } else if reason == EndReason::Skipped && listened_ms < u64::from(t.skip_s) * 1000 {
        Some(PlayOutcome::Skipped)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thresholds() {
        let t = Thresholds {
            played_pct: 50,
            skip_s: 10,
        };
        let d = Some(200_000);
        assert_eq!(
            outcome(t, 100_000, d, EndReason::Finished),
            Some(PlayOutcome::Played)
        );
        assert_eq!(
            outcome(t, 100_000, d, EndReason::Skipped),
            Some(PlayOutcome::Played)
        );
        assert_eq!(outcome(t, 99_999, d, EndReason::Finished), None);
        assert_eq!(
            outcome(t, 9_999, d, EndReason::Skipped),
            Some(PlayOutcome::Skipped)
        );
        assert_eq!(outcome(t, 10_000, d, EndReason::Skipped), None);
        assert_eq!(outcome(t, 0, d, EndReason::Stopped), None);
        assert_eq!(outcome(t, 0, d, EndReason::Error), None);
        assert_eq!(outcome(t, 150_000, d, EndReason::Error), None);
        assert_eq!(
            outcome(t, 240_000, None, EndReason::Finished),
            Some(PlayOutcome::Played)
        );
        assert_eq!(outcome(t, 239_999, None, EndReason::Stopped), None);
    }
}
