//! Output format stage (A16.8): which rate and sample format to open the
//! device with, the resampler quality, and TPDF dither for integer outputs.

/// Resampler quality: sinc length of the decoder's resampler.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum ResamplerQuality {
    Low,
    #[default]
    Medium,
    High,
}

impl ResamplerQuality {
    pub fn sinc_len(self) -> usize {
        match self {
            ResamplerQuality::Low => 32,
            ResamplerQuality::Medium => 128,
            ResamplerQuality::High => 256,
        }
    }
}

/// Integer or float transport format requested from the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum SampleFormat {
    /// Whatever the device prefers.
    #[default]
    Auto,
    F32,
    I16,
    I24,
    I32,
}

#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct OutputFormat {
    /// Highest rate to open the device at (None = no cap).
    pub max_rate: Option<u32>,
    /// Fixed rate (overrides the device default when supported).
    pub fixed_rate: Option<u32>,
    pub sample_format: SampleFormat,
    pub resampler: ResamplerQuality,
}

/// Picks the device rate. `supported` lists inclusive (min, max) ranges.
pub fn choose_rate(f: &OutputFormat, default_rate: u32, supported: &[(u32, u32)]) -> u32 {
    let ok = |r: u32| supported.is_empty() || supported.iter().any(|&(a, b)| r >= a && r <= b);
    let cap = f.max_rate.unwrap_or(u32::MAX);
    if let Some(r) = f.fixed_rate.filter(|&r| ok(r) && r <= cap) {
        return r;
    }
    if default_rate <= cap {
        return default_rate;
    }
    // Highest standard rate under the cap, preferring the default's family.
    const FAMILY_44: [u32; 4] = [176_400, 88_200, 44_100, 22_050];
    const FAMILY_48: [u32; 5] = [192_000, 96_000, 48_000, 32_000, 24_000];
    let (first, second): (&[u32], &[u32]) = if default_rate.is_multiple_of(44_100) {
        (&FAMILY_44, &FAMILY_48)
    } else {
        (&FAMILY_48, &FAMILY_44)
    };
    first
        .iter()
        .chain(second)
        .copied()
        .find(|&r| r <= cap && ok(r))
        .unwrap_or(default_rate)
}

/// Triangular-PDF dither at ±1 LSB of a `bits`-bit integer format.
#[derive(Debug, Clone)]
pub struct Dither {
    state: u32,
    lsb: f32,
}

impl Dither {
    pub fn new(bits: u32) -> Self {
        Dither {
            state: 0x1234_5678,
            lsb: 1.0 / (1u64 << (bits.clamp(8, 32) - 1)) as f32,
        }
    }

    #[inline]
    fn rand(&mut self) -> f32 {
        // xorshift32
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.state = x;
        (x as f32 / u32::MAX as f32) - 0.5
    }

    #[inline]
    pub fn apply(&mut self, s: f32) -> f32 {
        s + (self.rand() + self.rand()) * self.lsb
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_choice() {
        let f = OutputFormat::default();
        assert_eq!(choose_rate(&f, 48_000, &[]), 48_000);
        let capped = OutputFormat {
            max_rate: Some(48_000),
            ..OutputFormat::default()
        };
        assert_eq!(choose_rate(&capped, 96_000, &[(8_000, 192_000)]), 48_000);
        assert_eq!(choose_rate(&capped, 88_200, &[(8_000, 192_000)]), 44_100);
        let fixed = OutputFormat {
            fixed_rate: Some(44_100),
            ..OutputFormat::default()
        };
        assert_eq!(choose_rate(&fixed, 48_000, &[(44_100, 48_000)]), 44_100);
        assert_eq!(choose_rate(&fixed, 48_000, &[(48_000, 48_000)]), 48_000);
    }

    #[test]
    fn dither_is_small() {
        let mut d = Dither::new(16);
        for _ in 0..10_000 {
            assert!(d.apply(0.0).abs() <= 1.0 / 32768.0);
        }
    }
}
