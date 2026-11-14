//! Calibration blob (spec §4) and the pure maths that uses it.

use crate::wire::{Rd, Wr, WireError};
use serde::{Deserialize, Serialize};

pub const CALIB_VERSION: u8 = 1;
pub const OFFSET_LIMIT: i16 = 200;
pub const MAX_CURVE_POINTS: usize = 16;
pub const MAX_NOTE: usize = 48;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EyeOffsets {
    pub left_x: i16,
    pub left_y: i16,
    pub right_x: i16,
    pub right_y: i16,
}

impl EyeOffsets {
    pub const ZERO: EyeOffsets = EyeOffsets { left_x: 0, left_y: 0, right_x: 0, right_y: 0 };

    /// Vertical disparity in pixels; non-zero values cause headaches fastest.
    pub fn vertical_error(&self) -> i16 {
        self.left_y - self.right_y
    }

    pub fn clamped(&self) -> EyeOffsets {
        let c = |v: i16| v.clamp(-OFFSET_LIMIT, OFFSET_LIMIT);
        EyeOffsets { left_x: c(self.left_x), left_y: c(self.left_y), right_x: c(self.right_x), right_y: c(self.right_y) }
    }

    pub fn in_range(&self) -> bool {
        *self == self.clamped()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Calibration {
    pub valid: bool,
    pub generation: u32,
    pub offsets: EyeOffsets,
    pub ipd_mm_x10: u16,
    /// (requested permille, driver permille), strictly increasing inputs.
    pub dim_curve: Vec<(u16, u16)>,
    pub note: String,
}

impl Default for Calibration {
    fn default() -> Self {
        Calibration {
            valid: false,
            generation: 0,
            offsets: EyeOffsets::ZERO,
            ipd_mm_x10: 0,
            dim_curve: vec![(0, 0), (1000, 1000)],
            note: String::new(),
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CalibError {
    #[error("offset out of range (±{OFFSET_LIMIT})")]
    OffsetRange,
    #[error("dimming curve invalid: {0}")]
    Curve(&'static str),
    #[error("note too long")]
    Note,
}

impl Calibration {
    pub fn validate(&self) -> Result<(), CalibError> {
        if !self.offsets.in_range() {
            return Err(CalibError::OffsetRange);
        }
        let c = &self.dim_curve;
        if c.len() < 2 || c.len() > MAX_CURVE_POINTS {
            return Err(CalibError::Curve("need 2..=16 points"));
        }
        if c.windows(2).any(|w| w[0].0 >= w[1].0) {
            return Err(CalibError::Curve("inputs must be strictly increasing"));
        }
        if c.iter().any(|&(i, o)| i > 1000 || o > 1000) {
            return Err(CalibError::Curve("values must be <= 1000"));
        }
        if self.note.len() > MAX_NOTE {
            return Err(CalibError::Note);
        }
        Ok(())
    }

    /// Map a requested dimming permille to the driver level (piecewise linear,
    /// clamped at both ends).
    pub fn dim_output(&self, requested: u16) -> u16 {
        let c = &self.dim_curve;
        let x = requested.min(1000);
        if x <= c[0].0 {
            return c[0].1;
        }
        for w in c.windows(2) {
            let (x0, y0) = (w[0].0 as i32, w[0].1 as i32);
            let (x1, y1) = (w[1].0 as i32, w[1].1 as i32);
            if (x as i32) <= x1 {
                // round to nearest
                let num = (y1 - y0) * (x as i32 - x0);
                let den = x1 - x0;
                return (y0 + (num + den / 2 * num.signum()) / den) as u16;
            }
        }
        c[c.len() - 1].1
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = Wr::new();
        w.u8(CALIB_VERSION);
        w.u8(self.valid as u8);
        w.u32(self.generation);
        w.i16(self.offsets.left_x);
        w.i16(self.offsets.left_y);
        w.i16(self.offsets.right_x);
        w.i16(self.offsets.right_y);
        w.u16(self.ipd_mm_x10);
        w.u8(self.dim_curve.len() as u8);
        for &(i, o) in &self.dim_curve {
            w.u16(i);
            w.u16(o);
        }
        w.str(&self.note);
        w.into_vec()
    }

    pub fn decode(buf: &[u8]) -> Result<Calibration, WireError> {
        let mut r = Rd::new(buf);
        let ver = r.u8()?;
        if ver != CALIB_VERSION {
            return Err(WireError::Invalid("calibration version"));
        }
        let flags = r.u8()?;
        let generation = r.u32()?;
        let offsets = EyeOffsets { left_x: r.i16()?, left_y: r.i16()?, right_x: r.i16()?, right_y: r.i16()? };
        let ipd_mm_x10 = r.u16()?;
        let n = r.u8()? as usize;
        if n > MAX_CURVE_POINTS {
            return Err(WireError::Invalid("curve points"));
        }
        let mut dim_curve = Vec::with_capacity(n);
        for _ in 0..n {
            dim_curve.push((r.u16()?, r.u16()?));
        }
        let note = r.str()?;
        let c = Calibration { valid: flags & 1 != 0, generation, offsets, ipd_mm_x10, dim_curve, note };
        c.validate().map_err(|_| WireError::Invalid("calibration content"))?;
        Ok(c)
    }
}

/// Which side holds the newer calibration (spec §4 sync rule).
#[derive(Debug, PartialEq, Eq)]
pub enum SyncAction {
    InSync,
    PushToDevice,
    PullFromDevice,
}

pub fn sync_decision(host: Option<&Calibration>, device: &Calibration) -> SyncAction {
    match host {
        None if device.valid => SyncAction::PullFromDevice,
        None => SyncAction::InSync,
        Some(h) if !device.valid && h.valid => SyncAction::PushToDevice,
        Some(h) if h.generation > device.generation => SyncAction::PushToDevice,
        Some(h) if h.generation < device.generation && device.valid => SyncAction::PullFromDevice,
        Some(_) => SyncAction::InSync,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Calibration {
        Calibration {
            valid: true,
            generation: 7,
            offsets: EyeOffsets { left_x: -3, left_y: 2, right_x: 4, right_y: -1 },
            ipd_mm_x10: 630,
            dim_curve: vec![(0, 0), (500, 420), (1000, 1000)],
            note: "fitted".into(),
        }
    }

    #[test]
    fn blob_roundtrip() {
        let c = sample();
        assert_eq!(Calibration::decode(&c.encode()).unwrap(), c);
        assert!(c.encode().len() <= crate::frame::MAX_PAYLOAD);
    }

    #[test]
    fn max_blob_fits_payload() {
        let mut c = sample();
        c.dim_curve = (0..16).map(|i| (i * 60, i * 60)).collect();
        c.note = "x".repeat(MAX_NOTE);
        assert!(c.encode().len() <= crate::frame::MAX_PAYLOAD);
    }

    #[test]
    fn rejects_bad_blobs() {
        let mut c = sample();
        c.offsets.left_x = 201;
        assert_eq!(c.validate(), Err(CalibError::OffsetRange));
        let mut c = sample();
        c.dim_curve = vec![(0, 0), (0, 5)];
        assert!(c.validate().is_err());
        let mut buf = sample().encode();
        buf[0] = 2;
        assert!(Calibration::decode(&buf).is_err());
        assert!(Calibration::decode(&buf[..5]).is_err());
    }

    #[test]
    fn dim_curve_interpolates_and_clamps() {
        let c = sample();
        assert_eq!(c.dim_output(0), 0);
        assert_eq!(c.dim_output(250), 210);
        assert_eq!(c.dim_output(500), 420);
        assert_eq!(c.dim_output(750), 710);
        assert_eq!(c.dim_output(1000), 1000);
        assert_eq!(c.dim_output(5000), 1000);
        assert_eq!(Calibration::default().dim_output(333), 333);
    }

    #[test]
    fn vertical_error_and_clamp() {
        let o = EyeOffsets { left_x: 0, left_y: 5, right_x: 0, right_y: -2 };
        assert_eq!(o.vertical_error(), 7);
        let big = EyeOffsets { left_x: 999, left_y: -999, right_x: 0, right_y: 0 };
        assert_eq!(big.clamped().left_x, 200);
        assert_eq!(big.clamped().left_y, -200);
    }

    #[test]
    fn sync_rules() {
        let mut dev = sample();
        let mut host = sample();
        assert_eq!(sync_decision(Some(&host), &dev), SyncAction::InSync);
        host.generation = 9;
        assert_eq!(sync_decision(Some(&host), &dev), SyncAction::PushToDevice);
        host.generation = 3;
        assert_eq!(sync_decision(Some(&host), &dev), SyncAction::PullFromDevice);
        assert_eq!(sync_decision(None, &dev), SyncAction::PullFromDevice);
        dev = Calibration::default();
        assert_eq!(sync_decision(None, &dev), SyncAction::InSync);
        assert_eq!(sync_decision(Some(&sample()), &dev), SyncAction::PushToDevice);
    }
}
