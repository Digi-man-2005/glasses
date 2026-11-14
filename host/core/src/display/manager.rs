//! Applies display modes safely and always puts the original back.
//!
//! 1. **Target**: only a display identified as the glasses' (EDID name match, never a built-in
//!    display) or explicitly allowed by id is ever touched. No match means no change at all.
//! 2. **Before the first change**: the original mode is recorded in a journal file and a guard
//!    process is started and confirmed armed. Only then is the display changed.
//! 3. **Restore** runs on normal shutdown, on panic (hook), when the process dies by any cause
//!    (the guard sees its pipe close: abort, SIGKILL, power-cut of the parent) and, if even the
//!    guard died, at the next start from the journal (or `glassesd --restore-display`).

use super::{choose_mode, open_backend, DisplayBackend, DisplayError, DisplayInfo, DisplayMode, Wanted};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};

#[derive(Debug, Clone)]
pub enum GuardMode {
    /// No guard process (tests of the in-process paths; fine for a simulated display).
    Off,
    /// Use the guard binary if it exists, else warn and carry on.
    Auto(PathBuf),
    /// Refuse to change anything unless the guard is running. The default for a real display.
    Required(PathBuf),
}

#[derive(Debug, Clone)]
pub struct DisplayPolicy {
    /// Case-insensitive substring of the display name that identifies the glasses.
    pub edid_name: String,
    /// Display ids that may be touched even though they are not the glasses (supervised tests).
    pub allow_ids: Vec<String>,
    pub journal: Option<PathBuf>,
    pub guard: GuardMode,
    /// `false`: never change any display.
    pub control: bool,
}

impl Default for DisplayPolicy {
    fn default() -> Self {
        DisplayPolicy { edid_name: "GLASSES".into(), allow_ids: vec![], journal: None, guard: GuardMode::Off, control: true }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Journal {
    pub backend: String,
    pub display_id: String,
    pub original: DisplayMode,
    pub pid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Applied {
    /// No glasses display was found: nothing was touched.
    NoTarget,
    Unchanged(DisplayMode),
    Changed { from: DisplayMode, to: DisplayMode, took: Duration },
}

struct GuardProc {
    child: Child,
    stdin: Option<ChildStdin>,
}

#[derive(Default)]
struct State {
    target: Option<DisplayInfo>,
    original: Option<DisplayMode>,
    applied: Option<DisplayMode>,
    guard: Option<GuardProc>,
    last_error: Option<String>,
}

pub struct DisplayManager {
    backend: Arc<dyn DisplayBackend>,
    policy: DisplayPolicy,
    st: Mutex<State>,
}

pub fn pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // SAFETY: signal 0 only checks that the process exists.
        let r = unsafe { libc::kill(pid as libc::pid_t, 0) };
        r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        const STILL_ACTIVE: u32 = 259;
        // SAFETY: plain handle query on a process id; the handle is closed before returning.
        unsafe {
            match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                Ok(h) => {
                    let mut code = 0u32;
                    let ok = GetExitCodeProcess(h, &mut code).is_ok();
                    let _ = CloseHandle(h);
                    ok && code == STILL_ACTIVE
                }
                Err(_) => false, // no such process (or no access, which only happens for other users' processes)
            }
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        false
    }
}

impl DisplayManager {
    pub fn new(backend: Arc<dyn DisplayBackend>, policy: DisplayPolicy) -> DisplayManager {
        DisplayManager { backend, policy, st: Mutex::new(State::default()) }
    }

    pub fn backend(&self) -> &Arc<dyn DisplayBackend> {
        &self.backend
    }

    /// The display this manager is allowed to change, or None. Never a built-in display unless its
    /// id was explicitly allowed.
    pub fn resolve_target(&self) -> Result<Option<DisplayInfo>, DisplayError> {
        if !self.policy.control {
            return Ok(None);
        }
        let list = self.backend.list()?;
        let needle = self.policy.edid_name.to_lowercase();
        Ok(list.into_iter().find(|d| self.policy.allow_ids.contains(&d.id) || (!d.builtin && !needle.is_empty() && d.name.to_lowercase().contains(&needle))))
    }

    /// Every display and whether this manager would touch it (for `glassesctl display`).
    pub fn inventory(&self) -> Value {
        let target = self.resolve_target().ok().flatten().map(|t| t.id);
        match self.backend.list() {
            Ok(l) => json!(l.iter().map(|d| json!({"id": d.id, "name": d.name, "builtin": d.builtin, "current": d.current.label(), "controllable": Some(&d.id) == target.as_ref()})).collect::<Vec<_>>()),
            Err(e) => json!({"error": e.to_string()}),
        }
    }

    pub fn status(&self) -> Value {
        let st = self.st.lock().unwrap_or_else(|e| e.into_inner());
        json!({
            "backend": self.backend.name(),
            "control": self.policy.control,
            "target": st.target.as_ref().map(|t| json!({"id": t.id, "name": t.name})),
            "original": st.original.as_ref().map(|m| m.label()),
            "applied": st.applied.as_ref().map(|m| m.label()),
            "guard": if st.guard.is_some() { "armed" } else { "off" },
            "journal": self.policy.journal.as_ref().map(|p| p.display().to_string()),
            "last_error": st.last_error,
        })
    }

    /// The process id of the running restore guard (tests, status).
    pub fn guard_pid(&self) -> Option<u32> {
        self.st.lock().unwrap_or_else(|e| e.into_inner()).guard.as_ref().map(|g| g.child.id())
    }

    pub fn original(&self) -> Option<DisplayMode> {
        self.st.lock().unwrap_or_else(|e| e.into_inner()).original.clone()
    }

    /// Switch the glasses display to the closest advertised mode for `want`.
    pub fn apply(&self, want: &Wanted) -> Result<Applied, DisplayError> {
        let Some(target) = self.resolve_target()? else { return Ok(Applied::NoTarget) };
        if !self.backend.can_set() {
            // a desktop with no tool to change modes: say so, change nothing, arm no guard
            return Err(DisplayError::Unsupported(format!("cannot change the mode of {} on this desktop: set {}x{}@{} in the display settings", target.name, want.width, want.height, want.hz)));
        }
        let mut st = self.st.lock().unwrap_or_else(|e| e.into_inner());
        if st.original.is_some() && st.target.as_ref().map(|t| &t.id) != Some(&target.id) {
            warn!(old = ?st.target.as_ref().map(|t| &t.id), new = %target.id, "the glasses display changed: restoring the old one first");
            drop(st);
            self.restore()?;
            st = self.st.lock().unwrap_or_else(|e| e.into_inner());
        }
        if st.original.is_none() {
            let original = self.backend.current(&target.id)?;
            self.protect(&mut st, &target, &original).map_err(|e| {
                st.last_error = Some(e.to_string());
                e
            })?;
            st.original = Some(original);
            st.target = Some(target.clone());
        }
        let result = self.change(&target.id, want);
        match &result {
            Ok(Applied::Changed { to, .. }) | Ok(Applied::Unchanged(to)) => {
                st.applied = Some(to.clone());
                st.last_error = None;
            }
            Ok(Applied::NoTarget) => {}
            Err(e) => st.last_error = Some(e.to_string()),
        }
        result
    }

    fn change(&self, id: &str, want: &Wanted) -> Result<Applied, DisplayError> {
        let modes = self.backend.modes(id)?;
        let chosen = choose_mode(&modes, want)?;
        let from = self.backend.current(id)?;
        if from == chosen {
            return Ok(Applied::Unchanged(chosen));
        }
        let t0 = Instant::now();
        self.backend.set_mode(id, &chosen)?;
        self.verify(id, &chosen)?;
        info!(display = id, from = %from.label(), to = %chosen.label(), ms = t0.elapsed().as_millis() as u64, "display mode changed");
        Ok(Applied::Changed { from, to: chosen, took: t0.elapsed() })
    }

    /// The OS can take a moment to report a new mode; check a few times before calling it failed.
    fn verify(&self, id: &str, want: &DisplayMode) -> Result<(), DisplayError> {
        let mut got = self.backend.current(id)?;
        for _ in 0..4 {
            if &got == want {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(40));
            got = self.backend.current(id)?;
        }
        if &got == want {
            Ok(())
        } else {
            Err(DisplayError::NotHonored { wanted: want.label(), got: got.label() })
        }
    }

    /// Journal + guard, before any change.
    fn protect(&self, st: &mut State, target: &DisplayInfo, original: &DisplayMode) -> Result<(), DisplayError> {
        if let Some(path) = &self.policy.journal {
            let j = Journal { backend: self.backend.spec(), display_id: target.id.clone(), original: original.clone(), pid: std::process::id() };
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let tmp = path.with_extension("tmp");
            std::fs::write(&tmp, serde_json::to_vec_pretty(&j).unwrap()).and_then(|_| std::fs::rename(&tmp, path)).map_err(|e| DisplayError::Os(format!("cannot write the restore journal {}: {e}", path.display())))?;
        }
        let (path, required) = match &self.policy.guard {
            GuardMode::Off => return Ok(()),
            GuardMode::Auto(p) => (p.clone(), false),
            GuardMode::Required(p) => (p.clone(), true),
        };
        match spawn_guard(&path, &self.backend.spec(), &target.id, original, self.policy.journal.as_deref()) {
            Ok(g) => {
                st.guard = Some(g);
                Ok(())
            }
            Err(e) if required => {
                if let Some(j) = &self.policy.journal {
                    let _ = std::fs::remove_file(j);
                }
                Err(DisplayError::Refused(format!("the restore guard could not be started ({e}); refusing to change the display without it")))
            }
            Err(e) => {
                warn!(error = %e, "restore guard unavailable; continuing without it");
                Ok(())
            }
        }
    }

    /// Put the original mode back (idempotent). On failure the journal and guard stay armed.
    pub fn restore(&self) -> Result<(), DisplayError> {
        let mut st = self.st.lock().unwrap_or_else(|e| e.into_inner());
        let (Some(target), Some(original)) = (st.target.clone(), st.original.clone()) else { return Ok(()) };
        let mut last = None;
        for attempt in 0..3 {
            match self.backend.current(&target.id) {
                Ok(cur) if cur == original => {
                    last = None;
                    break;
                }
                Ok(_) => {}
                // the glasses were unplugged: the display is gone, so there is nothing to put back
                Err(DisplayError::NotFound(_)) => {
                    last = None;
                    break;
                }
                Err(e) => last = Some(e),
            }
            if let Err(e) = self.backend.set_mode(&target.id, &original) {
                last = Some(e);
            } else if self.verify(&target.id, &original).is_ok() {
                last = None;
                break;
            }
            debug!(attempt, "restore attempt failed; retrying");
            std::thread::sleep(Duration::from_millis(100));
        }
        if let Some(e) = last {
            st.last_error = Some(format!("restore failed: {e}"));
            return Err(e);
        }
        info!(display = %target.id, mode = %original.label(), "display restored to its original mode");
        st.original = None;
        st.applied = None;
        if let Some(mut g) = st.guard.take() {
            disarm_guard(&mut g);
        }
        if let Some(j) = &self.policy.journal {
            let _ = std::fs::remove_file(j);
        }
        Ok(())
    }

    /// Restore without waiting on any lock, for use from a panic hook or a signal handler.
    pub fn emergency_restore(&self) {
        let (target, original) = match self.st.try_lock() {
            Ok(s) => (s.target.clone().map(|t| t.id), s.original.clone()),
            Err(_) => match self.policy.journal.as_deref().and_then(read_journal) {
                Some(j) => (Some(j.display_id), Some(j.original)),
                None => (None, None),
            },
        };
        if let (Some(id), Some(orig)) = (target, original) {
            for _ in 0..3 {
                if self.backend.set_mode(&id, &orig).is_ok() {
                    break;
                }
            }
        }
    }

    /// Restore the original mode if this process panics (in addition to the guard).
    pub fn install_panic_restore(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if let Some(m) = weak.upgrade() {
                m.emergency_restore();
            }
            prev(info);
        }));
    }

    /// At startup: if a previous run left the display changed (its journal still exists and its
    /// process is gone), put the recorded original back. Returns what was restored.
    pub fn recover(journal: &Path) -> Result<Option<Journal>, DisplayError> {
        let Some(j) = read_journal(journal) else { return Ok(None) };
        if j.pid != std::process::id() && pid_alive(j.pid) {
            return Ok(None); // another live instance owns the change
        }
        let backend = open_backend(&j.backend)?;
        match backend.current(&j.display_id) {
            Ok(c) if c != j.original => {
                backend.set_mode(&j.display_id, &j.original)?;
                info!(display = %j.display_id, mode = %j.original.label(), "recovered a display mode left behind by a previous run");
            }
            Ok(_) | Err(DisplayError::NotFound(_)) => {} // already correct, or the display is gone
            Err(e) => return Err(e),
        }
        let _ = std::fs::remove_file(journal);
        Ok(Some(j))
    }
}

impl Drop for DisplayManager {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

pub fn read_journal(path: &Path) -> Option<Journal> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn spawn_guard(path: &Path, spec: &str, display: &str, original: &DisplayMode, journal: Option<&Path>) -> Result<GuardProc, String> {
    if !path.exists() {
        return Err(format!("guard binary not found at {}", path.display()));
    }
    let mut cmd = Command::new(path);
    cmd.arg("--backend").arg(spec).arg("--display").arg(display).arg("--original").arg(original.label());
    if let Some(j) = journal {
        cmd.arg("--journal").arg(j);
    }
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    // its own process group: a terminal Ctrl-C aimed at us must not kill the guard
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0000_0200); // CREATE_NEW_PROCESS_GROUP
    }
    let mut child = cmd.spawn().map_err(|e| format!("cannot start {}: {e}", path.display()))?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take().ok_or("no guard stdout")?;
    // wait until the guard says it is armed: only then is it safe to change the display
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = BufReader::new(stdout).read_line(&mut line);
        let _ = tx.send(line);
    });
    match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(l) if l.trim() == "armed" => Ok(GuardProc { child, stdin }),
        other => {
            let _ = child.kill();
            Err(format!("the guard did not report armed ({other:?})"))
        }
    }
}

fn disarm_guard(g: &mut GuardProc) {
    if let Some(mut s) = g.stdin.take() {
        let _ = s.write_all(b"disarm\n");
        let _ = s.flush();
    }
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(3) {
        if matches!(g.child.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = g.child.kill();
    let _ = g.child.wait();
}

#[cfg(test)]
mod tests {
    use super::super::sim::{Knobs, SimConfig, SimDisplay};
    use super::*;

    fn mgr_with(cfg: SimConfig, policy: DisplayPolicy) -> (Arc<SimDisplay>, DisplayManager) {
        let sim = Arc::new(SimDisplay::memory(cfg));
        let backend: Arc<dyn DisplayBackend> = sim.clone();
        (sim, DisplayManager::new(backend, policy))
    }

    fn want(w: u32, h: u32, hz: u32) -> Wanted {
        Wanted { width: w, height: h, hz, vrr: false }
    }

    /// A backend that can list but not change (a desktop without a mode-setting tool).
    struct ReadOnly(Arc<SimDisplay>);
    impl DisplayBackend for ReadOnly {
        fn name(&self) -> &'static str {
            "readonly"
        }
        fn spec(&self) -> String {
            "os".into()
        }
        fn list(&self) -> Result<Vec<DisplayInfo>, DisplayError> {
            self.0.list()
        }
        fn modes(&self, id: &str) -> Result<Vec<DisplayMode>, DisplayError> {
            self.0.modes(id)
        }
        fn current(&self, id: &str) -> Result<DisplayMode, DisplayError> {
            self.0.current(id)
        }
        fn set_mode(&self, id: &str, m: &DisplayMode) -> Result<(), DisplayError> {
            self.0.set_mode(id, m)
        }
        fn can_set(&self) -> bool {
            false
        }
    }

    #[test]
    fn a_read_only_backend_changes_nothing_and_says_what_to_do() {
        let sim = Arc::new(SimDisplay::memory(SimConfig::default()));
        let m = DisplayManager::new(Arc::new(ReadOnly(sim.clone())), DisplayPolicy::default());
        let e = m.apply(&want(3840, 1080, 60)).unwrap_err();
        assert!(matches!(e, DisplayError::Unsupported(_)) && e.to_string().contains("display settings") && e.to_string().contains("3840x1080@60"), "{e}");
        assert!(sim.ops().is_empty(), "not a single change was attempted");
        assert_eq!(m.status()["guard"], "off");
    }

    #[test]
    fn only_the_glasses_display_is_ever_selected_never_the_builtin() {
        let (sim, m) = mgr_with(SimConfig::default(), DisplayPolicy::default());
        assert_eq!(m.resolve_target().unwrap().unwrap().id, "sim:1");
        // a policy whose name matches the BUILT-IN display still must not select it
        let (_s, m2) = mgr_with(SimConfig::default(), DisplayPolicy { edid_name: "Built-in".into(), ..Default::default() });
        assert_eq!(m2.resolve_target().unwrap(), None, "a built-in display is never matched by name");
        assert_eq!(m2.apply(&want(2940, 1912, 60)).unwrap(), Applied::NoTarget);
        assert!(sim.ops().is_empty());
    }

    #[test]
    fn no_glasses_display_means_nothing_is_touched() {
        let (sim, m) = mgr_with(SimConfig::default(), DisplayPolicy { edid_name: "SOMETHING ELSE".into(), ..Default::default() });
        assert_eq!(m.apply(&want(1920, 1080, 120)).unwrap(), Applied::NoTarget);
        m.restore().unwrap();
        assert!(sim.ops().is_empty(), "{:?}", sim.ops());
        let (sim, m) = mgr_with(SimConfig::default(), DisplayPolicy { control: false, ..Default::default() });
        assert_eq!(m.apply(&want(1920, 1080, 120)).unwrap(), Applied::NoTarget);
        assert!(sim.ops().is_empty());
    }

    #[test]
    fn explicit_allow_is_the_only_way_to_touch_another_display() {
        let (sim, m) = mgr_with(SimConfig::default(), DisplayPolicy { edid_name: "".into(), allow_ids: vec!["sim:0".into()], ..Default::default() });
        assert_eq!(m.resolve_target().unwrap().unwrap().id, "sim:0");
        m.apply(&want(1470, 956, 60)).unwrap();
        assert_eq!(sim.current_of("Sim Built-in Retina Display"), DisplayMode::fixed(1470, 956, 60));
        m.restore().unwrap();
        assert_eq!(sim.current_of("Sim Built-in Retina Display"), DisplayMode::fixed(2940, 1912, 60));
    }

    #[test]
    fn apply_changes_the_mode_records_the_original_and_restore_puts_it_back() {
        let (sim, m) = mgr_with(SimConfig::default(), DisplayPolicy::default());
        let r = m.apply(&want(3840, 1080, 90)).unwrap();
        assert!(matches!(r, Applied::Changed { ref from, ref to, .. } if *from == DisplayMode::fixed(1920, 1080, 60) && *to == DisplayMode::fixed(3840, 1080, 90)));
        assert_eq!(m.original(), Some(DisplayMode::fixed(1920, 1080, 60)));
        // a second change keeps the ORIGINAL, not the intermediate mode
        m.apply(&want(1920, 1080, 120)).unwrap();
        assert_eq!(m.original(), Some(DisplayMode::fixed(1920, 1080, 60)));
        assert_eq!(m.apply(&want(1920, 1080, 120)).unwrap(), Applied::Unchanged(DisplayMode::fixed(1920, 1080, 120)));
        m.restore().unwrap();
        assert_eq!(sim.current_of("GLASSES"), DisplayMode::fixed(1920, 1080, 60));
        assert_eq!(m.original(), None);
        m.restore().unwrap(); // idempotent
        assert_eq!(sim.ops().last().unwrap(), "set sim:1 1920x1080@60");
        assert_eq!(sim.current_of("Sim Built-in Retina Display"), DisplayMode::fixed(2940, 1912, 60), "the built-in display never moved");
        assert!(sim.ops().iter().all(|o| o.starts_with("set sim:1 ")), "{:?}", sim.ops());
    }

    #[test]
    fn dropping_the_manager_restores() {
        let (sim, m) = mgr_with(SimConfig::default(), DisplayPolicy::default());
        m.apply(&want(3840, 1200, 120)).unwrap();
        drop(m);
        assert_eq!(sim.current_of("GLASSES"), DisplayMode::fixed(1920, 1080, 60));
    }

    #[test]
    fn vrr_is_applied_when_asked_and_restored() {
        let (sim, m) = mgr_with(SimConfig::default(), DisplayPolicy::default());
        m.apply(&Wanted { width: 1920, height: 1080, hz: 90, vrr: true }).unwrap();
        assert_eq!(sim.current_of("GLASSES"), DisplayMode::vrr(1920, 1080, 48, 120));
        m.restore().unwrap();
        assert_eq!(sim.current_of("GLASSES").vrr, None);
    }

    #[test]
    fn unadvertised_modes_are_refused_and_change_nothing() {
        let (sim, m) = mgr_with(SimConfig::default(), DisplayPolicy::default());
        let e = m.apply(&want(2560, 1440, 60)).unwrap_err();
        assert!(matches!(e, DisplayError::NotAdvertised { .. }));
        assert_eq!(sim.current_of("GLASSES"), DisplayMode::fixed(1920, 1080, 60));
        assert!(m.status()["last_error"].as_str().unwrap().contains("no advertised mode"));
    }

    #[test]
    fn a_driver_that_ignores_the_request_is_detected() {
        let (sim, m) = mgr_with(SimConfig::default(), DisplayPolicy::default());
        sim.set_knobs(Knobs { ignore_next_sets: 10, ..Default::default() });
        let e = m.apply(&want(3840, 1080, 120)).unwrap_err();
        assert!(matches!(e, DisplayError::NotHonored { .. }), "{e}");
        assert!(e.to_string().contains("did not take the mode"));
        // restore still converges (the display never moved, so there is nothing to undo)
        sim.set_knobs(Knobs::default());
        m.restore().unwrap();
        assert_eq!(sim.current_of("GLASSES"), DisplayMode::fixed(1920, 1080, 60));
    }

    #[test]
    fn a_failed_switch_leaves_the_display_on_its_original_mode_and_the_manager_usable() {
        let (sim, m) = mgr_with(SimConfig::default(), DisplayPolicy::default());
        sim.set_knobs(Knobs { fail_next_sets: 1, ..Default::default() });
        assert!(m.apply(&want(3840, 1080, 120)).is_err());
        assert_eq!(sim.current_of("GLASSES"), DisplayMode::fixed(1920, 1080, 60));
        m.apply(&want(3840, 1080, 120)).unwrap();
        m.restore().unwrap();
        assert_eq!(sim.current_of("GLASSES"), DisplayMode::fixed(1920, 1080, 60));
    }

    #[test]
    fn restore_retries_a_flaky_driver() {
        let (sim, m) = mgr_with(SimConfig::default(), DisplayPolicy::default());
        m.apply(&want(3840, 1080, 120)).unwrap();
        sim.set_knobs(Knobs { fail_next_sets: 2, ..Default::default() });
        m.restore().unwrap();
        assert_eq!(sim.current_of("GLASSES"), DisplayMode::fixed(1920, 1080, 60));
    }

    #[test]
    fn restore_that_cannot_succeed_reports_the_error_and_stays_armed() {
        let (sim, m) = mgr_with(SimConfig::default(), DisplayPolicy::default());
        m.apply(&want(3840, 1080, 120)).unwrap();
        sim.set_knobs(Knobs { fail_next_sets: 50, ..Default::default() });
        assert!(m.restore().is_err());
        assert_eq!(m.original(), Some(DisplayMode::fixed(1920, 1080, 60)), "still remembered so a later restore can succeed");
        sim.set_knobs(Knobs::default());
        m.restore().unwrap();
        assert_eq!(sim.current_of("GLASSES"), DisplayMode::fixed(1920, 1080, 60));
    }

    #[test]
    fn a_required_guard_that_is_missing_blocks_every_change() {
        let dir = std::env::temp_dir().join(format!("glasses-mgr-guard-{}", std::process::id()));
        let policy = DisplayPolicy { guard: GuardMode::Required(dir.join("no-such-guard")), journal: Some(dir.join("journal.json")), ..Default::default() };
        let (sim, m) = mgr_with(SimConfig::default(), policy);
        let e = m.apply(&want(3840, 1080, 120)).unwrap_err();
        assert!(e.to_string().contains("refusing to change the display without it"), "{e}");
        assert!(sim.ops().is_empty(), "the display was not touched");
        assert!(!dir.join("journal.json").exists(), "no stale journal left behind");
        // an optional guard that is missing only warns
        let policy = DisplayPolicy { guard: GuardMode::Auto(dir.join("no-such-guard")), ..Default::default() };
        let (sim, m) = mgr_with(SimConfig::default(), policy);
        m.apply(&want(3840, 1080, 120)).unwrap();
        assert_eq!(sim.current_of("GLASSES").hz, 120);
    }

    #[test]
    fn the_journal_is_written_before_the_change_and_removed_after_restore() {
        let dir = std::env::temp_dir().join(format!("glasses-mgr-journal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let j = dir.join("display_restore.json");
        let (_sim, m) = mgr_with(SimConfig::default(), DisplayPolicy { journal: Some(j.clone()), ..Default::default() });
        m.apply(&want(3840, 1080, 90)).unwrap();
        let rec = read_journal(&j).expect("journal exists while the display is changed");
        assert_eq!((rec.display_id.as_str(), rec.original.label().as_str(), rec.pid), ("sim:1", "1920x1080@60", std::process::id()));
        m.restore().unwrap();
        assert!(!j.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recovery_restores_a_display_a_dead_process_left_changed() {
        let dir = std::env::temp_dir().join(format!("glasses-mgr-recover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("display.json");
        let sim = SimDisplay::create_file(&state, SimConfig::default());
        sim.set_mode("sim:1", &DisplayMode::fixed(3840, 1200, 120)).unwrap(); // "crashed while switched"
        let j = dir.join("display_restore.json");
        let dead_pid = 2_000_000_000u32;
        std::fs::write(&j, serde_json::to_vec(&Journal { backend: sim.spec(), display_id: "sim:1".into(), original: DisplayMode::fixed(1920, 1080, 60), pid: dead_pid }).unwrap()).unwrap();
        let r = DisplayManager::recover(&j).unwrap().expect("something to recover");
        assert_eq!(r.display_id, "sim:1");
        assert_eq!(sim.current_of("GLASSES"), DisplayMode::fixed(1920, 1080, 60));
        assert!(!j.exists());
        assert_eq!(DisplayManager::recover(&j).unwrap(), None, "nothing left to recover");
        // a journal owned by a LIVE process (us, via a stand-in pid) is left alone
        sim.set_mode("sim:1", &DisplayMode::fixed(3840, 1080, 90)).unwrap();
        #[cfg(unix)]
        {
            let mut child = Command::new("sleep").arg("30").spawn().unwrap();
            std::fs::write(&j, serde_json::to_vec(&Journal { backend: sim.spec(), display_id: "sim:1".into(), original: DisplayMode::fixed(1920, 1080, 60), pid: child.id() }).unwrap()).unwrap();
            assert_eq!(DisplayManager::recover(&j).unwrap(), None, "another live instance owns it");
            assert_eq!(sim.current_of("GLASSES").hz, 90);
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn emergency_restore_works_even_while_the_state_lock_is_held() {
        let (sim, m) = mgr_with(SimConfig::default(), DisplayPolicy::default());
        m.apply(&want(3840, 1080, 120)).unwrap();
        let _held = m.st.lock().unwrap(); // a panic mid-operation would leave it like this
        m.emergency_restore(); // must not deadlock; with no journal it cannot know the target, so it does nothing
        drop(_held);
        m.emergency_restore();
        assert_eq!(sim.current_of("GLASSES"), DisplayMode::fixed(1920, 1080, 60));
    }

    #[test]
    fn inventory_marks_what_would_be_touched() {
        let (_s, m) = mgr_with(SimConfig::default(), DisplayPolicy::default());
        let inv = m.inventory();
        let a = inv.as_array().unwrap();
        assert_eq!((a[0]["builtin"].as_bool(), a[0]["controllable"].as_bool()), (Some(true), Some(false)));
        assert_eq!((a[1]["name"].as_str(), a[1]["controllable"].as_bool()), (Some("GLASSES"), Some(true)));
    }
}
