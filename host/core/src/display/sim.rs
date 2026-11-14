//! A simulated display backend: several modes including 120 Hz and VRR, a built-in display that
//! must never be touched, and switches that take time or misbehave on demand. It can live in
//! memory or in a JSON file, so separate processes (the daemon, the restore guard, a test
//! harness that gets kill -9'd) see the same display. It models the WORST case for restore
//! tests: mode changes are permanent (the "OS" never reverts them on its own).

use super::{DisplayBackend, DisplayError, DisplayInfo, DisplayMode};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimDisp {
    pub id: String,
    pub name: String,
    pub builtin: bool,
    pub modes: Vec<DisplayMode>,
    pub current: DisplayMode,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Knobs {
    /// Every `set_mode` takes this long.
    pub set_latency_ms: u64,
    /// The next N `set_mode` calls fail with an OS error.
    pub fail_next_sets: u32,
    /// The next N `set_mode` calls report success but change nothing (a driver that ignores us).
    pub ignore_next_sets: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimState {
    pub displays: Vec<SimDisp>,
    /// Every call that changed (or tried to change) something, oldest first.
    pub ops: Vec<String>,
    pub knobs: Knobs,
}

#[derive(Debug, Clone)]
pub struct SimConfig {
    /// Also simulate the user's built-in display (id `sim:0`), which must never be touched.
    pub with_builtin: bool,
    pub set_latency: Duration,
}

impl Default for SimConfig {
    fn default() -> Self {
        SimConfig { with_builtin: true, set_latency: Duration::ZERO }
    }
}

/// The glasses' modes: per-eye 1920x1080 and 1920x1200, plus their side-by-side doubles, at
/// 60/90/120 Hz, and VRR variants of the 1080p ones.
pub fn glasses_modes() -> Vec<DisplayMode> {
    let mut v = Vec::new();
    for (w, h) in [(1920, 1080), (3840, 1080), (1920, 1200), (3840, 1200)] {
        for hz in [60, 90, 120] {
            v.push(DisplayMode::fixed(w, h, hz));
        }
    }
    v.push(DisplayMode::vrr(1920, 1080, 48, 120));
    v.push(DisplayMode::vrr(3840, 1080, 48, 120));
    v
}

pub fn builtin_modes() -> Vec<DisplayMode> {
    vec![DisplayMode::fixed(2940, 1912, 60), DisplayMode::fixed(1470, 956, 60), DisplayMode::fixed(2056, 1329, 60)]
}

impl SimState {
    pub fn new(cfg: &SimConfig) -> SimState {
        let mut displays = Vec::new();
        if cfg.with_builtin {
            displays.push(SimDisp { id: "sim:0".into(), name: "Sim Built-in Retina Display".into(), builtin: true, modes: builtin_modes(), current: DisplayMode::fixed(2940, 1912, 60) });
        }
        displays.push(SimDisp { id: "sim:1".into(), name: "GLASSES".into(), builtin: false, modes: glasses_modes(), current: DisplayMode::fixed(1920, 1080, 60) });
        SimState { displays, ops: vec![], knobs: Knobs { set_latency_ms: cfg.set_latency.as_millis() as u64, ..Default::default() } }
    }
}

enum Store {
    Memory(Mutex<SimState>),
    File(PathBuf),
}

pub struct SimDisplay {
    store: Store,
}

struct FileLock(PathBuf);

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn lock_file(path: &Path) -> Result<FileLock, DisplayError> {
    let lock = path.with_extension("lock");
    let start = Instant::now();
    loop {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&lock) {
            Ok(_) => return Ok(FileLock(lock)),
            Err(_) => {
                // a lock older than 5 s belongs to a process that died holding it
                if std::fs::metadata(&lock).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).map(|e| e > Duration::from_secs(5)).unwrap_or(false) {
                    let _ = std::fs::remove_file(&lock);
                }
                if start.elapsed() > Duration::from_secs(8) {
                    return Err(DisplayError::Os("simulated display state is locked".into()));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

impl SimDisplay {
    pub fn memory(cfg: SimConfig) -> SimDisplay {
        SimDisplay { store: Store::Memory(Mutex::new(SimState::new(&cfg))) }
    }

    /// Create (or overwrite) a file-backed simulated display.
    pub fn create_file(path: impl Into<PathBuf>, cfg: SimConfig) -> SimDisplay {
        let path = path.into();
        let s = SimState::new(&cfg);
        std::fs::write(&path, serde_json::to_vec_pretty(&s).unwrap()).expect("write sim display state");
        SimDisplay { store: Store::File(path) }
    }

    /// Open an existing file-backed simulated display (does not create it).
    pub fn file(path: impl Into<PathBuf>) -> SimDisplay {
        SimDisplay { store: Store::File(path.into()) }
    }

    fn with<R>(&self, f: impl FnOnce(&mut SimState) -> R) -> Result<R, DisplayError> {
        match &self.store {
            Store::Memory(m) => Ok(f(&mut m.lock().unwrap())),
            Store::File(p) => {
                let _g = lock_file(p)?;
                let raw = std::fs::read(p).map_err(|e| DisplayError::Os(format!("simulated display state {}: {e}", p.display())))?;
                let mut s: SimState = serde_json::from_slice(&raw).map_err(|e| DisplayError::Os(format!("simulated display state is corrupt: {e}")))?;
                let r = f(&mut s);
                let tmp = p.with_extension("tmp");
                std::fs::write(&tmp, serde_json::to_vec_pretty(&s).unwrap()).map_err(|e| DisplayError::Os(e.to_string()))?;
                std::fs::rename(&tmp, p).map_err(|e| DisplayError::Os(e.to_string()))?;
                Ok(r)
            }
        }
    }

    pub fn state(&self) -> SimState {
        self.with(|s| s.clone()).expect("sim display state readable")
    }

    pub fn ops(&self) -> Vec<String> {
        self.state().ops
    }

    pub fn set_knobs(&self, k: Knobs) {
        self.with(|s| s.knobs = k).expect("sim display state writable");
    }

    /// The current mode of the display with this name (tests).
    pub fn current_of(&self, name: &str) -> DisplayMode {
        self.state().displays.iter().find(|d| d.name == name).expect("no such simulated display").current.clone()
    }
}

impl DisplayBackend for SimDisplay {
    fn name(&self) -> &'static str {
        "sim"
    }

    fn spec(&self) -> String {
        match &self.store {
            Store::File(p) => format!("sim:{}", p.display()),
            Store::Memory(_) => "sim-memory".into(),
        }
    }

    fn list(&self) -> Result<Vec<DisplayInfo>, DisplayError> {
        self.with(|s| s.displays.iter().map(|d| DisplayInfo { id: d.id.clone(), name: d.name.clone(), builtin: d.builtin, current: d.current.clone() }).collect())
    }

    fn modes(&self, id: &str) -> Result<Vec<DisplayMode>, DisplayError> {
        self.with(|s| s.displays.iter().find(|d| d.id == id).map(|d| d.modes.clone()))?.ok_or_else(|| DisplayError::NotFound(id.into()))
    }

    fn current(&self, id: &str) -> Result<DisplayMode, DisplayError> {
        self.with(|s| s.displays.iter().find(|d| d.id == id).map(|d| d.current.clone()))?.ok_or_else(|| DisplayError::NotFound(id.into()))
    }

    fn set_mode(&self, id: &str, mode: &DisplayMode) -> Result<(), DisplayError> {
        let latency = self.with(|s| s.knobs.set_latency_ms)?;
        if latency > 0 {
            std::thread::sleep(Duration::from_millis(latency));
        }
        self.with(|s| {
            let d = s.displays.iter().position(|d| d.id == id).ok_or_else(|| DisplayError::NotFound(id.into()))?;
            if !s.displays[d].modes.contains(mode) {
                return Err(DisplayError::Refused(format!("{} is not a mode of {}", mode.label(), s.displays[d].name)));
            }
            s.ops.push(format!("set {id} {}", mode.label()));
            if s.knobs.fail_next_sets > 0 {
                s.knobs.fail_next_sets -= 1;
                return Err(DisplayError::Os("simulated driver failure".into()));
            }
            if s.knobs.ignore_next_sets > 0 {
                s.knobs.ignore_next_sets -= 1;
                return Ok(()); // success reported, nothing changed
            }
            s.displays[d].current = mode.clone();
            Ok(())
        })?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_displays_advertise_120hz_and_vrr_and_a_builtin() {
        let s = SimDisplay::memory(SimConfig::default());
        let list = s.list().unwrap();
        assert_eq!(list.len(), 2);
        assert!(list[0].builtin && !list[1].builtin);
        let modes = s.modes("sim:1").unwrap();
        assert!(modes.contains(&DisplayMode::fixed(3840, 1080, 120)));
        assert!(modes.iter().any(|m| m.vrr == Some((48, 120))));
        assert_eq!(s.current("sim:1").unwrap(), DisplayMode::fixed(1920, 1080, 60));
        assert_eq!(s.modes("sim:0").unwrap().len(), 3);
    }

    #[test]
    fn set_mode_changes_current_logs_and_refuses_unadvertised_modes() {
        let s = SimDisplay::memory(SimConfig::default());
        s.set_mode("sim:1", &DisplayMode::fixed(3840, 1080, 90)).unwrap();
        assert_eq!(s.current("sim:1").unwrap(), DisplayMode::fixed(3840, 1080, 90));
        assert_eq!(s.ops(), vec!["set sim:1 3840x1080@90".to_string()]);
        let e = s.set_mode("sim:1", &DisplayMode::fixed(2560, 1440, 60)).unwrap_err();
        assert!(matches!(e, DisplayError::Refused(_)));
        assert_eq!(s.current("sim:1").unwrap(), DisplayMode::fixed(3840, 1080, 90), "a refused mode changes nothing");
        assert!(matches!(s.set_mode("sim:9", &DisplayMode::fixed(1, 1, 1)), Err(DisplayError::NotFound(_))));
    }

    #[test]
    fn misbehaving_drivers_can_be_simulated() {
        let s = SimDisplay::memory(SimConfig::default());
        s.set_knobs(Knobs { fail_next_sets: 1, ignore_next_sets: 1, set_latency_ms: 0 });
        assert!(matches!(s.set_mode("sim:1", &DisplayMode::fixed(1920, 1080, 90)), Err(DisplayError::Os(_))));
        s.set_mode("sim:1", &DisplayMode::fixed(1920, 1080, 90)).unwrap(); // "succeeds"...
        assert_eq!(s.current("sim:1").unwrap().hz, 60, "...but the driver ignored it");
        s.set_mode("sim:1", &DisplayMode::fixed(1920, 1080, 90)).unwrap();
        assert_eq!(s.current("sim:1").unwrap().hz, 90);
    }

    #[test]
    fn switches_can_be_slow() {
        let s = SimDisplay::memory(SimConfig { with_builtin: false, set_latency: Duration::from_millis(120) });
        let t = Instant::now();
        s.set_mode("sim:1", &DisplayMode::fixed(1920, 1080, 120)).unwrap();
        assert!(t.elapsed() >= Duration::from_millis(120));
    }

    #[test]
    fn file_backed_state_is_shared_between_instances() {
        let dir = std::env::temp_dir().join(format!("glasses-sim-display-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("display.json");
        let a = SimDisplay::create_file(&path, SimConfig::default());
        let b = SimDisplay::file(&path); // what another process would open
        a.set_mode("sim:1", &DisplayMode::fixed(3840, 1200, 120)).unwrap();
        assert_eq!(b.current("sim:1").unwrap(), DisplayMode::fixed(3840, 1200, 120));
        assert_eq!(b.spec(), format!("sim:{}", path.display()));
        let reopened = super::super::open_backend(&b.spec()).unwrap();
        assert_eq!(reopened.current("sim:1").unwrap().hz, 120);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_or_corrupt_file_is_an_error_not_a_panic() {
        let missing = SimDisplay::file("/nonexistent/glasses/display.json");
        assert!(matches!(missing.list(), Err(DisplayError::Os(_))));
        let dir = std::env::temp_dir().join(format!("glasses-sim-display-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("d.json"), "{oops").unwrap();
        assert!(SimDisplay::file(dir.join("d.json")).list().unwrap_err().to_string().contains("corrupt"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
