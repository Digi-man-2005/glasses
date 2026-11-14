//! Optical-correction hook: a per-eye distortion mesh plus per-channel (R/G/B) scaling for
//! chromatic aberration, loaded from a file. The default is the identity (no change).
//! No lens values are invented here: real numbers come from the optical designer.
//!
//! Mesh semantics: a regular `cols x rows` grid of vertices spans the eye's output rectangle;
//! each vertex stores the *source* UV (0..1, into the eye's rendered image) to sample there.
//! Per-channel scale `s` samples channel c at `centre + (uv - centre) / s_c` (s > 1 magnifies).
//!
//! File format (TOML):
//! ```toml
//! version = 1
//! [left]
//! channel_scale = [1.0, 1.0, 1.0]
//! [left.mesh]
//! cols = 2
//! rows = 2
//! uv = [[0,0],[1,0],[0,1],[1,1]]     # row-major, cols*rows entries
//! ```

use serde::Deserialize;
use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub struct EyeOptics {
    pub cols: u32,
    pub rows: u32,
    /// Source UV per vertex, row-major (row 0 = top).
    pub uv: Vec<[f32; 2]>,
    pub channel_scale: [f32; 3],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Optics {
    pub left: EyeOptics,
    pub right: EyeOptics,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum OpticsError {
    #[error("optics file: {0}")]
    Parse(String),
    #[error("unsupported optics file version {0} (expected 1)")]
    Version(u32),
    #[error("{eye}: mesh needs at least 2x2 vertices and at most 129x129 (got {cols}x{rows})")]
    Size { eye: &'static str, cols: u32, rows: u32 },
    #[error("{eye}: mesh has {got} uv entries, expected {want}")]
    Count { eye: &'static str, got: usize, want: usize },
    #[error("{eye}: mesh uv values must be finite and within -0.5..1.5")]
    Range { eye: &'static str },
    #[error("{eye}: channel_scale values must be within 0.5..2.0")]
    Scale { eye: &'static str },
    #[error("cannot read {0}: {1}")]
    Io(String, String),
}

impl EyeOptics {
    pub fn identity() -> EyeOptics {
        EyeOptics { cols: 2, rows: 2, uv: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]], channel_scale: [1.0; 3] }
    }

    pub fn is_identity(&self) -> bool {
        self.channel_scale == [1.0; 3] && self.cols == 2 && self.rows == 2 && self.uv == EyeOptics::identity().uv
    }

    fn validate(&self, eye: &'static str) -> Result<(), OpticsError> {
        if !(2..=129).contains(&self.cols) || !(2..=129).contains(&self.rows) {
            return Err(OpticsError::Size { eye, cols: self.cols, rows: self.rows });
        }
        let want = (self.cols * self.rows) as usize;
        if self.uv.len() != want {
            return Err(OpticsError::Count { eye, got: self.uv.len(), want });
        }
        if self.uv.iter().flatten().any(|v| !v.is_finite() || *v < -0.5 || *v > 1.5) {
            return Err(OpticsError::Range { eye });
        }
        if self.channel_scale.iter().any(|s| !s.is_finite() || *s < 0.5 || *s > 2.0) {
            return Err(OpticsError::Scale { eye });
        }
        Ok(())
    }

    /// Source UV at output position (u, v) in 0..1, interpolating the mesh with the same
    /// triangle split the GPU uses (each cell is two triangles along the v10-v01 diagonal).
    pub fn source_uv(&self, u: f32, v: f32) -> [f32; 2] {
        let fx = u.clamp(0.0, 1.0) * (self.cols - 1) as f32;
        let fy = v.clamp(0.0, 1.0) * (self.rows - 1) as f32;
        let i = (fx.floor() as u32).min(self.cols - 2);
        let j = (fy.floor() as u32).min(self.rows - 2);
        let (s, t) = (fx - i as f32, fy - j as f32);
        let at = |ii: u32, jj: u32| self.uv[(jj * self.cols + ii) as usize];
        let (v00, v10, v01, v11) = (at(i, j), at(i + 1, j), at(i, j + 1), at(i + 1, j + 1));
        let mix = |a: [f32; 2], b: [f32; 2], c: [f32; 2], wa: f32, wb: f32, wc: f32| [a[0] * wa + b[0] * wb + c[0] * wc, a[1] * wa + b[1] * wb + c[1] * wc];
        if s + t <= 1.0 {
            mix(v00, v10, v01, 1.0 - s - t, s, t)
        } else {
            mix(v11, v01, v10, s + t - 1.0, 1.0 - s, 1.0 - t)
        }
    }

    /// UV to sample for colour channel `c` (0=R, 1=G, 2=B).
    pub fn channel_uv(&self, uv: [f32; 2], c: usize) -> [f32; 2] {
        let s = self.channel_scale[c];
        if s == 1.0 {
            return uv; // exact: identity must not perturb a single sample position
        }
        [0.5 + (uv[0] - 0.5) / s, 0.5 + (uv[1] - 0.5) / s]
    }
}

impl Default for Optics {
    fn default() -> Self {
        Optics { left: EyeOptics::identity(), right: EyeOptics::identity() }
    }
}

#[derive(Deserialize)]
struct MeshF {
    cols: u32,
    rows: u32,
    uv: Vec<[f32; 2]>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct EyeF {
    channel_scale: Option<[f32; 3]>,
    mesh: Option<MeshF>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileF {
    version: u32,
    left: Option<EyeF>,
    right: Option<EyeF>,
}

impl Optics {
    pub fn is_identity(&self) -> bool {
        self.left.is_identity() && self.right.is_identity()
    }

    pub fn from_toml(s: &str) -> Result<Optics, OpticsError> {
        let f: FileF = toml::from_str(s).map_err(|e| OpticsError::Parse(e.to_string()))?;
        if f.version != 1 {
            return Err(OpticsError::Version(f.version));
        }
        let conv = |e: Option<EyeF>, name: &'static str| -> Result<EyeOptics, OpticsError> {
            let e = e.unwrap_or_default();
            let mut o = EyeOptics::identity();
            if let Some(m) = e.mesh {
                o.cols = m.cols;
                o.rows = m.rows;
                o.uv = m.uv;
            }
            if let Some(s) = e.channel_scale {
                o.channel_scale = s;
            }
            o.validate(name)?;
            Ok(o)
        };
        Ok(Optics { left: conv(f.left, "left")?, right: conv(f.right, "right")? })
    }

    pub fn load(path: &Path) -> Result<Optics, OpticsError> {
        let s = std::fs::read_to_string(path).map_err(|e| OpticsError::Io(path.display().to_string(), e.to_string()))?;
        Optics::from_toml(&s)
    }

    pub fn to_toml(&self) -> String {
        let eye = |name: &str, e: &EyeOptics| {
            let uv: Vec<String> = e.uv.iter().map(|p| format!("[{:.6},{:.6}]", p[0], p[1])).collect();
            format!("[{name}]\nchannel_scale = [{:.6}, {:.6}, {:.6}]\n[{name}.mesh]\ncols = {}\nrows = {}\nuv = [{}]\n", e.channel_scale[0], e.channel_scale[1], e.channel_scale[2], e.cols, e.rows, uv.join(", "))
        };
        format!("version = 1\n{}{}", eye("left", &self.left), eye("right", &self.right))
    }

    /// A deliberately strong barrel/pincushion warp plus colour fringing, for checking that
    /// the correction pass works. TEST DATA ONLY: these are not lens values.
    pub fn test_warp(strength: f32) -> Optics {
        let n = 17u32;
        let mut uv = Vec::new();
        for j in 0..n {
            for i in 0..n {
                let (x, y) = (i as f32 / (n - 1) as f32 * 2.0 - 1.0, j as f32 / (n - 1) as f32 * 2.0 - 1.0);
                let r2 = x * x + y * y;
                let k = 1.0 + strength * r2;
                uv.push([(x * k) * 0.5 + 0.5, (y * k) * 0.5 + 0.5]);
            }
        }
        let eye = EyeOptics { cols: n, rows: n, uv, channel_scale: [1.01, 1.0, 0.99] };
        Optics { left: eye.clone(), right: eye }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_identity_and_maps_every_point_to_itself() {
        let o = Optics::default();
        assert!(o.is_identity());
        for (u, v) in [(0.0, 0.0), (0.3, 0.7), (1.0, 1.0), (0.5, 0.5), (0.99, 0.01)] {
            let uv = o.left.source_uv(u, v);
            assert!((uv[0] - u).abs() < 1e-6 && (uv[1] - v).abs() < 1e-6);
            for c in 0..3 {
                assert_eq!(o.left.channel_uv(uv, c), uv);
            }
        }
    }

    #[test]
    fn toml_roundtrip_of_test_warp() {
        let o = Optics::test_warp(0.2);
        let back = Optics::from_toml(&o.to_toml()).unwrap();
        assert_eq!(back.left.cols, 17);
        assert!(!back.is_identity());
        for (a, b) in o.left.uv.iter().zip(&back.left.uv) {
            assert!((a[0] - b[0]).abs() < 1e-5 && (a[1] - b[1]).abs() < 1e-5);
        }
        assert_eq!(back.right.channel_scale, [1.01, 1.0, 0.99]);
    }

    #[test]
    fn minimal_file_means_identity() {
        let o = Optics::from_toml("version = 1\n").unwrap();
        assert!(o.is_identity());
    }

    #[test]
    fn rejects_bad_files_with_clear_errors() {
        assert!(matches!(Optics::from_toml("version = 2"), Err(OpticsError::Version(2))));
        assert!(matches!(Optics::from_toml("version = 1\n[left.mesh]\ncols=3\nrows=2\nuv=[[0,0]]"), Err(OpticsError::Count { .. })));
        assert!(matches!(Optics::from_toml("version = 1\n[left.mesh]\ncols=1\nrows=2\nuv=[[0,0],[1,1]]"), Err(OpticsError::Size { .. })));
        assert!(matches!(Optics::from_toml("version = 1\n[right]\nchannel_scale=[3.0,1.0,1.0]"), Err(OpticsError::Scale { eye: "right" })));
        assert!(matches!(Optics::from_toml("version = 1\n[left.mesh]\ncols=2\nrows=2\nuv=[[0,0],[1,0],[0,1],[9,9]]"), Err(OpticsError::Range { .. })));
        assert!(matches!(Optics::from_toml("version = 1\nbogus = 1"), Err(OpticsError::Parse(_))));
        assert!(matches!(Optics::load(Path::new("/nonexistent/optics.toml")), Err(OpticsError::Io(..))));
    }

    #[test]
    fn warp_is_symmetric_and_pushes_edges_outward() {
        let o = Optics::test_warp(0.2);
        let c = o.left.source_uv(0.5, 0.5);
        assert!((c[0] - 0.5).abs() < 1e-5 && (c[1] - 0.5).abs() < 1e-5, "centre is fixed");
        let corner = o.left.source_uv(0.0, 0.0);
        assert!(corner[0] < -0.1, "corner samples beyond the image (barrel): {corner:?}");
        let a = o.left.source_uv(0.25, 0.5);
        let b = o.left.source_uv(0.75, 0.5);
        assert!((a[0] - 0.5 + (b[0] - 0.5)).abs() < 1e-4, "left/right mirror");
    }

    #[test]
    fn channel_scale_magnifies_about_the_centre() {
        let mut e = EyeOptics::identity();
        e.channel_scale = [2.0, 1.0, 0.5];
        let uv = [0.75, 0.5];
        assert_eq!(e.channel_uv(uv, 0), [0.625, 0.5]);
        assert_eq!(e.channel_uv(uv, 1), uv);
        assert_eq!(e.channel_uv(uv, 2), [1.0, 0.5]);
    }
}
