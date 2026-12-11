//! The now-playing colour (docs/desktop-ui.md §2): the most populous vivid
//! hue of the cover, as one accent per scheme. Lightness is fixed per scheme
//! (OKLab L 0.42 for light, 0.80 for dark) so text on and around the accent
//! keeps 4.5:1, whatever the art.

use crate::{AppWindow, Theme};
use slint::{ComponentHandle, Image};

/// OKLab (L, a, b) from sRGB in 0..=1.
fn oklab(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let lin = |c: f32| {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let (r, g, b) = (lin(r), lin(g), lin(b));
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    (
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    )
}

/// sRGB bytes from OKLab, clamped to the gamut.
fn srgb(l: f32, a: f32, b: f32) -> (u8, u8, u8) {
    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;
    let (l3, m3, s3) = (l_.powi(3), m_.powi(3), s_.powi(3));
    let r = 4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_94 * s3;
    let g = -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_38 * s3;
    let bl = -0.004_196_086_3 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3;
    let enc = |c: f32| {
        let c = c.clamp(0.0, 1.0);
        let v = if c <= 0.003_130_8 {
            12.92 * c
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        };
        (v * 255.0).round() as u8
    };
    (enc(r), enc(g), enc(bl))
}

/// The dominant vivid colour of RGBA pixels as OKLab, if the image has one.
pub fn dominant(pixels: &[[u8; 4]]) -> Option<(f32, f32, f32)> {
    const BINS: usize = 24;
    let mut weight = [0f32; BINS];
    let mut sum = [(0f32, 0f32, 0f32); BINS];
    for p in pixels {
        if p[3] < 128 {
            continue;
        }
        let (l, a, b) = oklab(
            p[0] as f32 / 255.0,
            p[1] as f32 / 255.0,
            p[2] as f32 / 255.0,
        );
        let chroma = (a * a + b * b).sqrt();
        // Greys, near-black and near-white say nothing about the cover's hue.
        if chroma < 0.04 || !(0.2..=0.95).contains(&l) {
            continue;
        }
        let hue = b.atan2(a).rem_euclid(std::f32::consts::TAU);
        let bin = ((hue / std::f32::consts::TAU) * BINS as f32) as usize % BINS;
        let w = chroma;
        weight[bin] += w;
        sum[bin].0 += l * w;
        sum[bin].1 += a * w;
        sum[bin].2 += b * w;
    }
    let (best, &w) = weight
        .iter()
        .enumerate()
        .max_by(|x, y| x.1.total_cmp(y.1))?;
    // A few stray coloured pixels on a grey cover: keep the brand colour.
    let total = pixels.len().max(1) as f32;
    if w / total < 0.004 {
        return None;
    }
    let (l, a, b) = sum[best];
    Some((l / w, a / w, b / w))
}

/// The accent for one scheme: the hue at a fixed lightness, chroma capped.
pub fn accent(lab: (f32, f32, f32), dark: bool) -> (u8, u8, u8) {
    let (_, a, b) = lab;
    let chroma = (a * a + b * b).sqrt();
    let target = if dark { 0.13 } else { 0.12 };
    let k = if chroma > target {
        target / chroma
    } else {
        1.0
    };
    srgb(if dark { 0.80 } else { 0.42 }, a * k, b * k)
}

/// Sets `Theme.art-*` from the cover (or back to the brand colour).
pub fn apply(w: &AppWindow, img: &Image) {
    let theme = w.global::<Theme>();
    let lab = img.to_rgba8().and_then(|buf| {
        let (wd, ht) = (buf.width() as usize, buf.height() as usize);
        let px = buf.as_slice();
        // About 48×48 samples are plenty for a hue histogram.
        let step = (wd.max(ht) / 48).max(1);
        let samples: Vec<[u8; 4]> = (0..ht)
            .step_by(step)
            .flat_map(|y| (0..wd).step_by(step).map(move |x| y * wd + x))
            .filter_map(|i| px.get(i).map(|p| [p.r, p.g, p.b, p.a]))
            .collect();
        dominant(&samples)
    });
    match lab {
        Some(lab) => {
            let (r, g, b) = accent(lab, false);
            theme.set_art_light(slint::Color::from_rgb_u8(r, g, b));
            let (r, g, b) = accent(lab, true);
            theme.set_art_dark(slint::Color::from_rgb_u8(r, g, b));
            theme.set_has_art(true);
        }
        None => theme.set_has_art(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance((r, g, b): (u8, u8, u8)) -> f32 {
        let lin = |c: u8| {
            let c = c as f32 / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
    }

    fn contrast(a: f32, b: f32) -> f32 {
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn picks_the_vivid_hue_not_the_greys() {
        let mut px = vec![[128, 128, 128, 255]; 900];
        px.extend(vec![[200, 30, 40, 255]; 100]);
        let lab = dominant(&px).unwrap();
        let (r, g, b) = accent(lab, false);
        assert!(r > g && r > b, "red cover gives a red accent: {r} {g} {b}");
        assert!(
            dominant(&vec![[90, 90, 90, 255]; 1000]).is_none(),
            "grey cover"
        );
    }

    #[test]
    fn accents_keep_text_contrast_for_any_hue() {
        for hue in 0..36 {
            let t = hue as f32 * 10f32.to_radians();
            let lab = (0.6, 0.2 * t.cos(), 0.2 * t.sin());
            let light = luminance(accent(lab, false));
            let dark = luminance(accent(lab, true));
            // White text on the light accent; dark surface text on the dark one.
            assert!(
                contrast(light, 1.0) >= 4.5,
                "hue {hue}: {}",
                contrast(light, 1.0)
            );
            assert!(
                contrast(dark, luminance((0x16, 0x13, 0x0f))) >= 4.5,
                "hue {hue}"
            );
        }
    }
}
