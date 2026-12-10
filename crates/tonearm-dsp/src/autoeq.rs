//! AutoEQ import: `ParametricEQ.txt` (public AutoEQ / Equalizer APO format)
//! and `GraphicEQ.txt` (`GraphicEQ: f g; f g; …`).
//!
//! ```text
//! Preamp: -6.2 dB
//! Filter 1: ON LSC Fc 105 Hz Gain 5.5 dB Q 0.70
//! Filter 2: ON PK Fc 2000 Hz Gain -2.1 dB Q 1.41
//! ```
//!
//! Parsing never fails as a whole: bad lines are reported as [`Issue`]s and
//! skipped, so a partly damaged file still imports what it can.

use crate::biquad::FilterKind;
use crate::config::{
    BandLayout, DspConfig, GraphicEqConfig, MAX_PEQ_FILTERS, ParametricEqConfig, PeqFilter, ranges,
};

/// A skipped or adjusted line.
#[derive(Debug, Clone, PartialEq)]
pub struct Issue {
    /// 1-based line number.
    pub line: usize,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Imported {
    pub preamp_db: f32,
    pub filters: Vec<PeqFilter>,
    /// Set when the file was in GraphicEQ format: target points (Hz, dB).
    pub graphic_points: Vec<(f32, f32)>,
    pub issues: Vec<Issue>,
}

impl Imported {
    /// Writes the import into a profile: parametric filters (or, for
    /// GraphicEQ files, a 31-band graphic EQ sampled from the points) and the
    /// preamp. Other stages are left as they are.
    pub fn apply_to(&self, cfg: &mut DspConfig) {
        if !self.graphic_points.is_empty() {
            let mut g = GraphicEqConfig {
                enabled: true,
                ..GraphicEqConfig::default()
            };
            g.set_layout(BandLayout::ThirtyOne, Vec::new());
            g.gains_db = g
                .bands()
                .iter()
                .map(|&f| ranges::BAND_GAIN_DB.clamp(interpolate(&self.graphic_points, f)))
                .collect();
            cfg.graphic = g;
            cfg.preamp.auto = true;
        } else {
            cfg.parametric = ParametricEqConfig {
                enabled: true,
                filters: self.filters.clone(),
            };
        }
        cfg.preamp.gain_db = ranges::PREAMP_DB.clamp(self.preamp_db);
    }
}

/// Linear interpolation on a log-frequency axis.
fn interpolate(points: &[(f32, f32)], f: f32) -> f32 {
    let Some(first) = points.first() else {
        return 0.0;
    };
    if f <= first.0 {
        return first.1;
    }
    for w in points.windows(2) {
        let ((f0, g0), (f1, g1)) = (w[0], w[1]);
        if f <= f1 {
            let t = (f.ln() - f0.ln()) / (f1.ln() - f0.ln()).max(1e-9);
            return g0 + (g1 - g0) * t;
        }
    }
    points.last().map_or(0.0, |p| p.1)
}

fn kind(code: &str) -> Option<FilterKind> {
    Some(match code.to_ascii_uppercase().as_str() {
        "PK" | "PEQ" | "MODAL" => FilterKind::Peaking,
        "LS" | "LSC" | "LSQ" | "LS 6DB" | "LS 12DB" => FilterKind::LowShelf,
        "HS" | "HSC" | "HSQ" | "HS 6DB" | "HS 12DB" => FilterKind::HighShelf,
        "LP" | "LPQ" => FilterKind::LowPass,
        "HP" | "HPQ" => FilterKind::HighPass,
        "BP" => FilterKind::BandPass,
        "NO" => FilterKind::Notch,
        "AP" => FilterKind::AllPass,
        _ => return None,
    })
}

fn number(tok: Option<&str>) -> Option<f32> {
    tok.and_then(|t| t.replace(',', ".").parse::<f32>().ok())
        .filter(|v| v.is_finite())
}

/// Parses either AutoEQ format.
pub fn parse(text: &str) -> Imported {
    let mut out = Imported::default();
    for (i, raw) in text.lines().enumerate() {
        let line_no = i + 1;
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        let issue = |m: String| Issue {
            line: line_no,
            message: m,
        };
        let lower = line.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("preamp:") {
            match number(rest.split_whitespace().next()) {
                Some(v) if ranges::PREAMP_DB.contains(v) => out.preamp_db = v,
                Some(v) => {
                    out.preamp_db = ranges::PREAMP_DB.clamp(v);
                    out.issues
                        .push(issue(format!("preamp {v} dB clamped to {}", out.preamp_db)));
                }
                None => out.issues.push(issue("unreadable preamp".into())),
            }
        } else if let Some(rest) = lower.strip_prefix("graphiceq:") {
            parse_graphic(rest, line_no, &mut out);
        } else if lower.starts_with("filter") {
            match parse_filter(line) {
                Ok(Some(f)) if out.filters.len() < MAX_PEQ_FILTERS => out.filters.push(f),
                Ok(Some(_)) => out.issues.push(issue(format!(
                    "more than {MAX_PEQ_FILTERS} filters; ignored"
                ))),
                Ok(None) => {}
                Err(m) => out.issues.push(issue(m)),
            }
        } else {
            out.issues.push(issue(format!("unrecognised line: {line}")));
        }
    }
    out
}

fn parse_graphic(rest: &str, line: usize, out: &mut Imported) {
    for pair in rest.split(';') {
        if pair.trim().is_empty() {
            continue;
        }
        let mut it = pair.split_whitespace();
        match (number(it.next()), number(it.next())) {
            (Some(f), Some(g)) if f > 0.0 => {
                if !(-30.0..=30.0).contains(&g) {
                    out.issues.push(Issue {
                        line,
                        message: format!("gain {g} dB at {f} Hz out of range; clamped"),
                    });
                }
                out.graphic_points.push((f, g.clamp(-30.0, 30.0)));
            }
            _ => out.issues.push(Issue {
                line,
                message: format!("bad GraphicEQ point: {}", pair.trim()),
            }),
        }
    }
    out.graphic_points.sort_by(|a, b| a.0.total_cmp(&b.0));
    out.graphic_points.dedup_by(|a, b| a.0 == b.0);
}

/// `Filter N: ON PK Fc 105 Hz Gain 5.5 dB Q 0.70`. `Ok(None)` for OFF filters.
fn parse_filter(line: &str) -> Result<Option<PeqFilter>, String> {
    let body = line
        .split_once(':')
        .map(|(_, b)| b.trim())
        .ok_or("missing ':'")?;
    let toks: Vec<&str> = body.split_whitespace().collect();
    let state = toks.first().ok_or("empty filter")?;
    match state.to_ascii_uppercase().as_str() {
        "ON" => {}
        "OFF" => return Ok(None),
        s => return Err(format!("expected ON/OFF, found {s}")),
    }
    let code = toks.get(1).ok_or("missing filter type")?;
    let kind = kind(code).ok_or_else(|| format!("unknown filter type {code}"))?;
    let mut f = PeqFilter {
        kind,
        ..PeqFilter::default()
    };
    let mut fc = None;
    let mut i = 2;
    while i < toks.len() {
        let key = toks[i].to_ascii_lowercase();
        let val = number(toks.get(i + 1).copied());
        match key.as_str() {
            "fc" => fc = val,
            "gain" => f.gain_db = val.ok_or("bad gain")?,
            "q" => f.q = val.ok_or("bad Q")?,
            "bw" | "bw/oct" => {
                // Bandwidth in octaves → Q.
                let n = 2f32.powf(val.ok_or("bad bandwidth")?);
                f.q = n.sqrt() / (n - 1.0);
            }
            _ => {
                i += 1;
                continue;
            }
        }
        i += 2;
    }
    f.freq_hz = fc.ok_or("missing Fc")?;
    if !ranges::PEQ_FREQ_HZ.contains(f.freq_hz) {
        return Err(format!("Fc {} Hz out of range", f.freq_hz));
    }
    if !ranges::PEQ_GAIN_DB.contains(f.gain_db) {
        return Err(format!("gain {} dB out of range", f.gain_db));
    }
    if !ranges::PEQ_Q.contains(f.q) {
        return Err(format!("Q {} out of range", f.q));
    }
    Ok(Some(f))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "Preamp: -6.4 dB
Filter 1: ON LSC Fc 105 Hz Gain 6.0 dB Q 0.70
Filter 2: ON PK Fc 180 Hz Gain -2.3 dB Q 0.86
Filter 3: ON PK Fc 1250 Hz Gain 1.9 dB Q 1.39
Filter 4: OFF PK Fc 3000 Hz Gain 1.0 dB Q 2.0
Filter 5: ON HSC Fc 10000 Hz Gain -3.4 dB Q 0.70
";

    #[test]
    fn valid_file() {
        let r = parse(SAMPLE);
        assert!(r.issues.is_empty(), "{:?}", r.issues);
        assert_eq!(r.preamp_db, -6.4);
        assert_eq!(r.filters.len(), 4);
        assert_eq!(r.filters[0].kind, FilterKind::LowShelf);
        assert_eq!(r.filters[3].kind, FilterKind::HighShelf);
        assert_eq!(r.filters[1].freq_hz, 180.0);
        assert_eq!(r.filters[2].q, 1.39);
        let mut cfg = DspConfig::default();
        r.apply_to(&mut cfg);
        assert!(cfg.parametric.enabled);
        assert_eq!(cfg.preamp.gain_db, -6.4);
        assert!(!cfg.is_neutral());
    }

    #[test]
    fn malformed_lines_are_reported_and_skipped() {
        let r = parse(
            "Preamp: loud\nFilter 1: ON XX Fc 100 Hz Gain 1 dB Q 1\nFilter 2 ON PK\nhello\n\
             Filter 3: ON PK Gain 1 dB Q 1\nFilter 4: ON PK Fc 1000 Hz Gain 2 dB Q 1\n",
        );
        assert_eq!(r.filters.len(), 1);
        assert_eq!(r.issues.len(), 5, "{:?}", r.issues);
        assert_eq!(r.issues[0].line, 1);
        assert_eq!(r.issues[3].line, 4);
    }

    #[test]
    fn out_of_range_values() {
        let r = parse(
            "Preamp: -80 dB\nFilter 1: ON PK Fc 50000 Hz Gain 1 dB Q 1\n\
             Filter 2: ON PK Fc 100 Hz Gain 45 dB Q 1\nFilter 3: ON PK Fc 100 Hz Gain 1 dB Q 0\n",
        );
        assert!(r.filters.is_empty());
        assert_eq!(r.preamp_db, ranges::PREAMP_DB.min);
        assert_eq!(r.issues.len(), 4);
    }

    #[test]
    fn graphic_format() {
        let r = parse("GraphicEQ: 20 -1.5; 1000 0.0; 10000 4.0; 20000 2; junk\n");
        assert_eq!(r.graphic_points.len(), 4);
        assert_eq!(r.issues.len(), 1);
        let mut cfg = DspConfig::default();
        r.apply_to(&mut cfg);
        assert!(cfg.graphic.enabled);
        assert_eq!(cfg.graphic.gains_db.len(), 31);
        assert_eq!(cfg.graphic.gains_db[0], -1.5);
        assert!((cfg.graphic.gains_db[27] - 4.0).abs() < 1e-4); // 10 kHz
    }
}
