//! Host calibration store (per device serial, JSON) and the interactive
//! per-eye alignment session logic used by the calibration tool.

use glasses_proto::calib::{sync_decision, SyncAction, OFFSET_LIMIT};
use glasses_proto::{Calibration, EyeOffsets};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub struct CalibStore {
    dir: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("corrupt calibration file {0}: {1}")]
    Corrupt(PathBuf, String),
    #[error("invalid serial")]
    BadSerial,
}

impl CalibStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        CalibStore { dir: dir.into() }
    }

    fn path(&self, serial: &str) -> Result<PathBuf, StoreError> {
        // serials come from hardware: refuse anything that could escape the directory
        if serial.is_empty() || !serial.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(StoreError::BadSerial);
        }
        Ok(self.dir.join(format!("{serial}.json")))
    }

    pub fn load(&self, serial: &str) -> Result<Option<Calibration>, StoreError> {
        let p = self.path(serial)?;
        match std::fs::read_to_string(&p) {
            Ok(s) => {
                let c: Calibration = serde_json::from_str(&s).map_err(|e| StoreError::Corrupt(p.clone(), e.to_string()))?;
                c.validate().map_err(|e| StoreError::Corrupt(p, e.to_string()))?;
                Ok(Some(c))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, serial: &str, c: &Calibration) -> Result<(), StoreError> {
        let p = self.path(serial)?;
        std::fs::create_dir_all(&self.dir)?;
        let tmp = p.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(c).expect("serialisable"))?;
        std::fs::rename(tmp, p)?; // atomic replace
        Ok(())
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

/// Decide the sync direction on connect (spec §4).
pub fn plan_sync(host: Option<&Calibration>, device: &Calibration) -> SyncAction {
    sync_decision(host, device)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Eye {
    Left,
    Right,
}

/// Interactive alignment state. Offsets are applied live; nothing is persisted
/// until `finish`.
#[derive(Debug, Clone)]
pub struct CalibSession {
    pub working: EyeOffsets,
    original: EyeOffsets,
    pub eye: Eye,
    pub vertical_axis: bool,
}

pub const VERTICAL_WARN_PX: i16 = 1;

impl CalibSession {
    pub fn new(start: EyeOffsets) -> Self {
        CalibSession { working: start.clone(), original: start, eye: Eye::Left, vertical_axis: false }
    }

    pub fn nudge(&mut self, eye: Eye, dx: i16, dy: i16) {
        let w = &mut self.working;
        let (x, y) = match eye {
            Eye::Left => (&mut w.left_x, &mut w.left_y),
            Eye::Right => (&mut w.right_x, &mut w.right_y),
        };
        *x = (*x as i32 + dx as i32).clamp(-OFFSET_LIMIT as i32, OFFSET_LIMIT as i32) as i16;
        *y = (*y as i32 + dy as i32).clamp(-OFFSET_LIMIT as i32, OFFSET_LIMIT as i32) as i16;
    }

    /// Ring-driven nudge on the currently selected eye/axis (one pixel steps).
    pub fn ring_nudge(&mut self, step: i16) {
        let (dx, dy) = if self.vertical_axis { (0, step) } else { (step, 0) };
        self.nudge(self.eye, dx, dy);
    }

    pub fn toggle_axis(&mut self) {
        self.vertical_axis = !self.vertical_axis;
    }

    pub fn switch_eye(&mut self) {
        self.eye = match self.eye {
            Eye::Left => Eye::Right,
            Eye::Right => Eye::Left,
        };
    }

    pub fn cancel(self) -> EyeOffsets {
        self.original
    }

    /// Vertical misalignment verdict for the on-screen check.
    pub fn vertical_ok(&self) -> bool {
        self.working.vertical_error().abs() <= VERTICAL_WARN_PX
    }

    /// Produce the calibration to store: the newer generation on both sides.
    pub fn finish(self, base: &Calibration, device_generation: u32) -> Calibration {
        let mut c = base.clone();
        c.offsets = self.working;
        c.valid = true;
        c.generation = base.generation.max(device_generation) + 1;
        c
    }
}

/// Where a point lands for each eye after calibration (`x,y` in eye-pixel space).
pub fn apply_offsets(o: &EyeOffsets, x: f32, y: f32) -> ((f32, f32), (f32, f32)) {
    ((x + o.left_x as f32, y + o.left_y as f32), (x + o.right_x as f32, y + o.right_y as f32))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("glasses-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn store_roundtrip_and_missing() {
        let s = CalibStore::new(tmpdir("store"));
        assert!(s.load("GL-1").unwrap().is_none());
        let c = Calibration { valid: true, generation: 3, ..Default::default() };
        s.save("GL-1", &c).unwrap();
        assert_eq!(s.load("GL-1").unwrap().unwrap(), c);
        let _ = std::fs::remove_dir_all(s.dir());
    }

    #[test]
    fn store_rejects_path_traversal_and_corrupt_files() {
        let s = CalibStore::new(tmpdir("evil"));
        assert!(matches!(s.save("../x", &Calibration::default()), Err(StoreError::BadSerial)));
        assert!(matches!(s.load(""), Err(StoreError::BadSerial)));
        std::fs::create_dir_all(s.dir()).unwrap();
        std::fs::write(s.dir().join("GL-2.json"), "{nope").unwrap();
        assert!(matches!(s.load("GL-2"), Err(StoreError::Corrupt(..))));
        // structurally valid JSON but out-of-range content is also refused
        let mut bad = Calibration::default();
        bad.offsets.left_x = 999;
        std::fs::write(s.dir().join("GL-3.json"), serde_json::to_string(&bad).unwrap()).unwrap();
        assert!(matches!(s.load("GL-3"), Err(StoreError::Corrupt(..))));
        let _ = std::fs::remove_dir_all(s.dir());
    }

    #[test]
    fn session_nudges_clamp_and_track_vertical() {
        let mut s = CalibSession::new(EyeOffsets::ZERO);
        s.nudge(Eye::Left, 2, 3);
        s.nudge(Eye::Right, -1, 0);
        assert_eq!(s.working, EyeOffsets { left_x: 2, left_y: 3, right_x: -1, right_y: 0 });
        assert!(!s.vertical_ok());
        s.nudge(Eye::Right, 0, 2);
        assert!(s.vertical_ok());
        s.nudge(Eye::Left, 500, -500);
        assert_eq!((s.working.left_x, s.working.left_y), (200, -200));
    }

    #[test]
    fn ring_nudge_follows_eye_and_axis() {
        let mut s = CalibSession::new(EyeOffsets::ZERO);
        s.ring_nudge(1);
        s.toggle_axis();
        s.ring_nudge(-2);
        s.switch_eye();
        s.ring_nudge(3);
        s.toggle_axis();
        s.ring_nudge(4);
        assert_eq!(s.working, EyeOffsets { left_x: 1, left_y: -2, right_x: 4, right_y: 3 });
    }

    #[test]
    fn cancel_restores_and_finish_bumps_generation_past_both_sides() {
        let start = EyeOffsets { left_x: 1, left_y: 1, right_x: 1, right_y: 1 };
        let mut s = CalibSession::new(start.clone());
        s.nudge(Eye::Left, 5, 5);
        assert_eq!(s.clone().cancel(), start);
        let base = Calibration { generation: 4, ..Default::default() };
        let c = s.finish(&base, 9);
        assert_eq!(c.generation, 10);
        assert!(c.valid);
        assert_eq!(c.offsets.left_x, 6);
    }

    #[test]
    fn offsets_apply_per_eye() {
        let o = EyeOffsets { left_x: 2, left_y: -1, right_x: -3, right_y: 4 };
        assert_eq!(apply_offsets(&o, 10.0, 10.0), ((12.0, 9.0), (7.0, 14.0)));
    }
}
