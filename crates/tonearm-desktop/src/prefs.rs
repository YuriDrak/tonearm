//! Appearance and view preferences of the desktop app, kept in
//! `<data>/desktop-ui.json` (scheme, reduced motion, text size, album order).

use crate::{AppWindow, Theme};
use slint::ComponentHandle;
use std::path::Path;

const FILE: &str = "desktop-ui.json";

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Prefs {
    pub scheme: i32,
    pub reduce_motion: bool,
    pub text_scale: f32,
    pub album_sort: i32,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            scheme: 0,
            reduce_motion: false,
            text_scale: 1.0,
            album_sort: 0,
        }
    }
}

pub fn load(dir: &Path) -> Prefs {
    let d = Prefs::default();
    let Some(v) = std::fs::read(dir.join(FILE))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
    else {
        return d;
    };
    let int = |k: &str, lo: i64, hi: i64, def: i32| {
        v.get(k)
            .and_then(|x| x.as_i64())
            .filter(|x| (lo..=hi).contains(x))
            .map_or(def, |x| x as i32)
    };
    Prefs {
        scheme: int("scheme", 0, 2, d.scheme),
        reduce_motion: v
            .get("reduce_motion")
            .and_then(|x| x.as_bool())
            .unwrap_or(d.reduce_motion),
        text_scale: v
            .get("text_scale")
            .and_then(|x| x.as_f64())
            .filter(|x| (1.0..=2.0).contains(x))
            .map_or(d.text_scale, |x| x as f32),
        album_sort: int("album_sort", 0, 3, d.album_sort),
    }
}

impl Prefs {
    pub fn from_window(w: &AppWindow, album_sort: i32) -> Prefs {
        let t = w.global::<Theme>();
        Prefs {
            scheme: t.get_scheme(),
            reduce_motion: t.get_reduce_motion(),
            text_scale: t.get_text_scale(),
            album_sort,
        }
    }

    pub fn apply(&self, w: &AppWindow) {
        let t = w.global::<Theme>();
        t.set_scheme(self.scheme);
        t.set_reduce_motion(self.reduce_motion);
        t.set_text_scale(self.text_scale);
        w.set_album_sort(self.album_sort);
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        let v = serde_json::json!({
            "scheme": self.scheme,
            "reduce_motion": self.reduce_motion,
            "text_scale": self.text_scale,
            "album_sort": self.album_sort,
        });
        let tmp = dir.join(format!("{FILE}.tmp"));
        std::fs::write(&tmp, serde_json::to_vec_pretty(&v)?)?;
        std::fs::rename(tmp, dir.join(FILE))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_rejects_bad_values() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(dir.path()), Prefs::default());
        let p = Prefs {
            scheme: 2,
            reduce_motion: true,
            text_scale: 1.5,
            album_sort: 3,
        };
        p.save(dir.path()).unwrap();
        assert_eq!(load(dir.path()), p);
        std::fs::write(
            dir.path().join(FILE),
            br#"{"scheme": 9, "text_scale": 7, "album_sort": -1}"#,
        )
        .unwrap();
        assert_eq!(load(dir.path()), Prefs::default());
    }
}
