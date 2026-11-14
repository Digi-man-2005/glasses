//! Panel field of view. These are DERIVED TARGETS, not measured lens values: replace them
//! with the optical designer's measured numbers when available.
//!
//! Config (`[display]` in glassesd.toml), in precedence order:
//!   fov_h_deg    horizontal FOV per eye in degrees
//!   fov_diag_deg diagonal FOV per eye (converted with the panel aspect ratio)
//!   preset       "production" (38.7 deg horizontal, derived from the 45 deg diagonal target at
//!                1920x1200 16:10) | "seeya_prototype" (36 deg horizontal, from the 41 deg
//!                diagonal prototype optic at 1920x1080 16:9)
//! Default: production. Setting both fov_h_deg and fov_diag_deg is an error.

use serde::{Deserialize, Serialize};

pub const PRODUCTION_H_DEG: f32 = 38.7;
pub const SEEYA_PROTOTYPE_H_DEG: f32 = 36.0;
pub const FOV_MIN_DEG: f32 = 10.0;
pub const FOV_MAX_DEG: f32 = 120.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FovPreset {
    Production,
    SeeyaPrototype,
}

impl FovPreset {
    pub fn name(self) -> &'static str {
        match self {
            FovPreset::Production => "production",
            FovPreset::SeeyaPrototype => "seeya_prototype",
        }
    }

    pub fn horizontal_deg(self) -> f32 {
        match self {
            FovPreset::Production => PRODUCTION_H_DEG,
            FovPreset::SeeyaPrototype => SEEYA_PROTOTYPE_H_DEG,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DisplayCfg {
    pub preset: Option<FovPreset>,
    pub fov_h_deg: Option<f32>,
    pub fov_diag_deg: Option<f32>,
    /// Which display backend controls modes: "os" (default), "sim" (in-memory simulated display),
    /// "sim:<file>" (file-backed simulated display), or "none". With "os" nothing is ever changed
    /// unless a display matching `[device] edid_name` exists (and it is never a built-in display).
    pub backend: Option<String>,
    /// `false`: never change any display mode.
    pub control: Option<bool>,
    /// Display ids that may be changed even though they are not the glasses. Only for supervised tests.
    pub allow_display_ids: Vec<String>,
    /// Path of the `glassesd-guard` binary (default: next to the daemon).
    pub guard_path: Option<std::path::PathBuf>,
}

/// Rectilinear conversion: tan(h/2) = tan(d/2) * w / sqrt(w^2 + h^2).
pub fn horizontal_from_diagonal(diag_deg: f32, w: u32, h: u32) -> f32 {
    let (w, h) = (w as f64, h as f64);
    let t = (diag_deg as f64 / 2.0).to_radians().tan() * w / (w * w + h * h).sqrt();
    (2.0 * t.atan()).to_degrees() as f32
}

pub fn diagonal_from_horizontal(h_deg: f32, w: u32, h: u32) -> f32 {
    let (w, h) = (w as f64, h as f64);
    let t = (h_deg as f64 / 2.0).to_radians().tan() * (w * w + h * h).sqrt() / w;
    (2.0 * t.atan()).to_degrees() as f32
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Fov {
    pub h_deg: f32,
    /// Where the number came from (shown in status so nobody mistakes it for a measurement).
    pub source: String,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum FovError {
    #[error("set only one of display.fov_h_deg and display.fov_diag_deg")]
    Ambiguous,
    #[error("field of view must be within {FOV_MIN_DEG}..{FOV_MAX_DEG} degrees (got {0})")]
    Range(f32),
}

impl DisplayCfg {
    /// Effective horizontal FOV for a panel of `w` x `h` pixels per eye.
    pub fn resolve(&self, w: u32, h: u32) -> Result<Fov, FovError> {
        let (deg, source) = match (self.fov_h_deg, self.fov_diag_deg) {
            (Some(_), Some(_)) => return Err(FovError::Ambiguous),
            (Some(hd), None) => (hd, "config fov_h_deg".to_string()),
            (None, Some(dd)) => {
                if !(FOV_MIN_DEG..=FOV_MAX_DEG).contains(&dd) {
                    return Err(FovError::Range(dd));
                }
                (horizontal_from_diagonal(dd, w.max(1), h.max(1)), format!("config fov_diag_deg {dd} deg at {w}x{h}"))
            }
            (None, None) => {
                let p = self.preset.unwrap_or(FovPreset::Production);
                (p.horizontal_deg(), format!("preset {} (derived target, not measured)", p.name()))
            }
        };
        if !(FOV_MIN_DEG..=FOV_MAX_DEG).contains(&deg) {
            return Err(FovError::Range(deg));
        }
        Ok(Fov { h_deg: deg, source })
    }
}

/// Map view angles to eye-panel pixels (flat, rectilinear panel, square pixels).
#[derive(Debug, Clone, Copy)]
pub struct Projection {
    /// Pixels per unit of tan(angle), i.e. the focal length in pixels.
    pub focal_px: f32,
    pub w: u32,
    pub h: u32,
}

impl Projection {
    pub fn new(h_fov_deg: f32, w: u32, h: u32) -> Projection {
        Projection { focal_px: (w as f32 / 2.0) / (h_fov_deg.to_radians() / 2.0).tan(), w, h }
    }
    pub fn x(&self, yaw_deg: f32) -> f32 {
        self.w as f32 / 2.0 + self.focal_px * yaw_deg.to_radians().tan()
    }
    pub fn y(&self, pitch_deg: f32) -> f32 {
        self.h as f32 / 2.0 + self.focal_px * pitch_deg.to_radians().tan()
    }
    pub fn yaw_at(&self, x: f32) -> f32 {
        ((x - self.w as f32 / 2.0) / self.focal_px).atan().to_degrees()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reproduces_the_two_documented_targets() {
        // 45 deg diagonal at 1920x1200 -> 38.7 deg horizontal
        let h = horizontal_from_diagonal(45.0, 1920, 1200);
        assert!((h - 38.7).abs() < 0.05, "{h}");
        // 41 deg diagonal at 1920x1080 -> ~36 deg horizontal
        let h = horizontal_from_diagonal(41.0, 1920, 1080);
        assert!((h - 36.0).abs() < 0.2, "{h}");
    }

    #[test]
    fn diagonal_and_horizontal_roundtrip() {
        for (d, w, h) in [(45.0, 1920, 1200), (41.0, 1920, 1080), (30.0, 1280, 720)] {
            let hz = horizontal_from_diagonal(d, w, h);
            assert!((diagonal_from_horizontal(hz, w, h) - d).abs() < 0.01);
            assert!(hz < d, "horizontal is always narrower than diagonal");
        }
    }

    #[test]
    fn default_is_production_and_says_it_is_derived() {
        let f = DisplayCfg::default().resolve(1920, 1200).unwrap();
        assert_eq!(f.h_deg, 38.7);
        assert!(f.source.contains("derived") && f.source.contains("production"));
    }

    #[test]
    fn seeya_prototype_preset() {
        let c: DisplayCfg = toml::from_str("preset = \"seeya_prototype\"").unwrap();
        let f = c.resolve(1920, 1080).unwrap();
        assert_eq!(f.h_deg, 36.0);
        assert!(f.source.contains("seeya_prototype"));
    }

    #[test]
    fn accepts_horizontal_or_diagonal_and_converts_with_the_panel_aspect() {
        let c: DisplayCfg = toml::from_str("fov_h_deg = 40.0").unwrap();
        assert_eq!(c.resolve(1920, 1080).unwrap().h_deg, 40.0);
        let c: DisplayCfg = toml::from_str("fov_diag_deg = 45.0").unwrap();
        let wide = c.resolve(1920, 1200).unwrap().h_deg;
        let wider = c.resolve(1920, 1080).unwrap().h_deg;
        assert!((wide - 38.7).abs() < 0.05);
        assert!(wider > wide, "a 16:9 panel has a wider horizontal share of the same diagonal");
    }

    #[test]
    fn explicit_values_override_the_preset_and_bad_input_is_refused() {
        let c: DisplayCfg = toml::from_str("preset = \"seeya_prototype\"\nfov_h_deg = 42.0").unwrap();
        assert_eq!(c.resolve(1920, 1080).unwrap().h_deg, 42.0);
        let both: DisplayCfg = toml::from_str("fov_h_deg = 40.0\nfov_diag_deg = 45.0").unwrap();
        assert_eq!(both.resolve(1920, 1080), Err(FovError::Ambiguous));
        let bad: DisplayCfg = toml::from_str("fov_h_deg = 200.0").unwrap();
        assert!(matches!(bad.resolve(1920, 1080), Err(FovError::Range(_))));
        assert!(toml::from_str::<DisplayCfg>("fov = 40").is_err(), "typos are errors");
        assert!(toml::from_str::<DisplayCfg>("preset = \"nope\"").is_err());
    }

    #[test]
    fn projection_maps_angles_to_pixels() {
        let p = Projection::new(36.0, 1920, 1080);
        assert!((p.x(0.0) - 960.0).abs() < 1e-3);
        // the FOV edge lands on the panel edge
        assert!((p.x(18.0) - 1920.0).abs() < 0.5 && p.x(-18.0).abs() < 0.5);
        // symmetric, and pixels per degree is larger away from the centre (rectilinear)
        assert!((p.x(10.0) - 960.0 + (p.x(-10.0) - 960.0)).abs() < 1e-3);
        assert!(p.x(18.0) - p.x(17.0) > p.x(1.0) - p.x(0.0));
        assert!((p.yaw_at(p.x(7.3)) - 7.3).abs() < 1e-3);
    }
}
