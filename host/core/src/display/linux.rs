//! Linux display backend. It compiles and is tested on every platform (pure parsing behind a command
//! runner), but only the Linux build selects it. **Never run on a real Linux desktop** (CI runs the fixture tests).
//!
//! * Identification (always, no dependencies): `/sys/class/drm/card*-<connector>/{status,edid}`; the monitor name
//!   comes from the EDID, so the glasses' display is found by name exactly like on macOS and Windows.
//! * Reading and changing modes goes through the *session's own tool*, because a program cannot change a mode
//!   through DRM while a desktop compositor owns the device (true DRM atomic mode setting for a kiosk is future work):
//!   X11 `xrandr`, wlroots `wlr-randr`, KDE `kscreen-doctor`. Other desktops (GNOME, ...) can list but not
//!   switch; the daemon then says so and asks you to set the mode in the desktop's settings.

use super::{DisplayBackend, DisplayError, DisplayInfo, DisplayMode};
use std::path::{Path, PathBuf};

/// Runs an external command; replaced by a recorder in tests.
pub trait Runner: Send + Sync {
    fn run(&self, prog: &str, args: &[&str]) -> Result<String, String>;
}

pub struct SysRunner;

impl Runner for SysRunner {
    fn run(&self, prog: &str, args: &[&str]) -> Result<String, String> {
        let out = std::process::Command::new(prog).args(args).output().map_err(|e| format!("{prog}: {e}"))?;
        if !out.status.success() {
            return Err(format!("{prog} failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Xrandr,
    WlrRandr,
    KScreen,
    /// Nothing that can change modes on this desktop: listing from sysfs only.
    ReadOnly,
}

/// Which tool fits the session. `session`/`desktop` come from `XDG_SESSION_TYPE` / `XDG_CURRENT_DESKTOP`; `has` answers
/// "is this program installed".
pub fn choose_tool(session: &str, desktop: &str, has: &dyn Fn(&str) -> bool) -> Tool {
    let d = desktop.to_lowercase();
    let wayland = session.eq_ignore_ascii_case("wayland");
    if d.contains("kde") && has("kscreen-doctor") {
        return Tool::KScreen;
    }
    if wayland && !d.contains("gnome") && has("wlr-randr") {
        return Tool::WlrRandr;
    }
    if !wayland && has("xrandr") {
        return Tool::Xrandr;
    }
    // GNOME on Wayland has no stable external interface for this (its D-Bus API needs a full
    // monitor-configuration round trip): list only.
    Tool::ReadOnly
}

pub struct LinuxDisplay {
    sysfs: PathBuf,
    runner: Box<dyn Runner>,
    tool: Tool,
}

impl LinuxDisplay {
    pub fn detect() -> LinuxDisplay {
        let has = |p: &str| std::env::var_os("PATH").map_or(false, |paths| std::env::split_paths(&paths).any(|d| d.join(p).is_file()));
        let tool = choose_tool(&std::env::var("XDG_SESSION_TYPE").unwrap_or_default(), &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(), &has);
        LinuxDisplay { sysfs: PathBuf::from("/sys/class/drm"), runner: Box::new(SysRunner), tool }
    }

    pub fn with(sysfs: impl Into<PathBuf>, runner: Box<dyn Runner>, tool: Tool) -> LinuxDisplay {
        LinuxDisplay { sysfs: sysfs.into(), runner, tool }
    }

    fn tool_output(&self) -> Result<String, DisplayError> {
        let (prog, args): (&str, &[&str]) = match self.tool {
            Tool::Xrandr => ("xrandr", &["--query"]),
            Tool::WlrRandr => ("wlr-randr", &[]),
            Tool::KScreen => ("kscreen-doctor", &["-j"]),
            Tool::ReadOnly => return Err(DisplayError::Unsupported(unsupported_text())),
        };
        self.runner.run(prog, args).map_err(DisplayError::Os)
    }

    fn outputs(&self) -> Result<Vec<Output>, DisplayError> {
        let mut outs = match self.tool {
            Tool::Xrandr => parse_xrandr(&self.tool_output()?),
            Tool::WlrRandr => parse_wlr_randr(&self.tool_output()?),
            Tool::KScreen => parse_kscreen(&self.tool_output()?)?,
            Tool::ReadOnly => vec![],
        };
        // names from the EDID (the tool's own names only identify the connector)
        let edids = read_sysfs(&self.sysfs);
        if self.tool == Tool::ReadOnly {
            outs = edids.iter().map(|c| Output { name: c.connector.clone(), modes: c.modes.clone(), current: c.modes.first().cloned(), edid_name: c.edid_name.clone() }).collect();
        }
        for o in &mut outs {
            if let Some(c) = edids.iter().find(|c| norm(&c.connector) == norm(&o.name)) {
                o.edid_name = c.edid_name.clone();
            }
        }
        Ok(outs)
    }

    fn find(&self, id: &str) -> Result<Output, DisplayError> {
        let name = id.strip_prefix("lx:").unwrap_or(id);
        self.outputs()?.into_iter().find(|o| norm(&o.name) == norm(name)).ok_or_else(|| DisplayError::NotFound(id.into()))
    }
}

fn unsupported_text() -> String {
    "this desktop has no tool the glasses software can use to change display modes (supported: X11 xrandr, wlroots wlr-randr, KDE kscreen-doctor); set the glasses' display mode in the desktop's display settings".into()
}

/// Connector names differ between sysfs (`HDMI-A-1`) and xrandr (`HDMI-1`): compare them normalised.
pub fn norm(name: &str) -> String {
    name.to_lowercase().replace("-a-", "-").replace("-b-", "-")
}

/// eDP / LVDS / DSI are the machine's own panel.
pub fn is_builtin(connector: &str) -> bool {
    let c = connector.to_lowercase();
    c.starts_with("edp") || c.starts_with("lvds") || c.starts_with("dsi")
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Output {
    pub name: String,
    pub modes: Vec<DisplayMode>,
    pub current: Option<DisplayMode>,
    pub edid_name: Option<String>,
}

impl Output {
    fn display_name(&self) -> String {
        self.edid_name.clone().unwrap_or_else(|| self.name.clone())
    }
}

fn mode(w: u32, h: u32, hz: f64) -> DisplayMode {
    DisplayMode::fixed(w, h, hz.round() as u32)
}

// ───────────── EDID and sysfs ─────────────

/// The monitor name descriptor (tag 0xFC) of a base EDID block, or None.
pub fn edid_name(edid: &[u8]) -> Option<String> {
    if edid.len() < 128 || edid[..8] != [0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0] {
        return None;
    }
    for i in 0..4 {
        let d = &edid[54 + i * 18..54 + (i + 1) * 18];
        if d[0] == 0 && d[1] == 0 && d[2] == 0 && d[3] == 0xFC {
            let s: String = d[5..18].iter().take_while(|b| **b != 0x0A && **b != 0).map(|b| *b as char).collect();
            let s = s.trim().to_string();
            return (!s.is_empty()).then_some(s);
        }
    }
    None
}

#[derive(Debug, Clone)]
pub struct Connector {
    pub connector: String,
    pub connected: bool,
    pub edid_name: Option<String>,
    pub modes: Vec<DisplayMode>,
}

/// Read `/sys/class/drm/card*-<connector>` (a different root in tests).
pub fn read_sysfs(root: &Path) -> Vec<Connector> {
    let mut v = vec![];
    let Ok(rd) = std::fs::read_dir(root) else { return v };
    let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some((_, conn)) = name.split_once('-') else { continue };
        if !name.starts_with("card") {
            continue;
        }
        let p = e.path();
        let connected = std::fs::read_to_string(p.join("status")).map(|s| s.trim() == "connected").unwrap_or(false);
        if !connected {
            continue;
        }
        let edid = std::fs::read(p.join("edid")).ok().and_then(|b| edid_name(&b));
        let modes = std::fs::read_to_string(p.join("modes")).map(|s| s.lines().filter_map(parse_res).collect::<Vec<_>>()).unwrap_or_default();
        v.push(Connector { connector: conn.to_string(), connected, edid_name: edid, modes });
    }
    v
}

/// "1920x1080" (sysfs lists no refresh rate: it is reported as 60 only to have something to show; read-only anyway).
fn parse_res(s: &str) -> Option<DisplayMode> {
    let s = s.trim().trim_end_matches('i');
    let (w, h) = s.split_once('x')?;
    Some(DisplayMode::fixed(w.parse().ok()?, h.parse().ok()?, 60))
}

// ───────────── xrandr ─────────────

pub fn parse_xrandr(text: &str) -> Vec<Output> {
    let mut outs: Vec<Output> = vec![];
    for line in text.lines() {
        if line.starts_with("Screen ") {
            continue;
        }
        if !line.starts_with(' ') && !line.starts_with('\t') {
            let mut it = line.split_whitespace();
            let (Some(name), Some(state)) = (it.next(), it.next()) else { continue };
            if state == "connected" {
                outs.push(Output { name: name.to_string(), ..Default::default() });
            } else {
                outs.push(Output { name: String::new(), ..Default::default() }); // disconnected: swallow its mode lines
            }
            continue;
        }
        let Some(o) = outs.last_mut() else { continue };
        if o.name.is_empty() {
            continue;
        }
        let mut it = line.split_whitespace();
        let Some(res) = it.next() else { continue };
        let res = res.trim_end_matches('i');
        let Some((w, h)) = res.split_once('x').and_then(|(w, h)| Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?))) else { continue };
        for tok in it {
            let cur = tok.contains('*');
            let num: String = tok.chars().filter(|c| c.is_ascii_digit() || *c == '.').collect();
            let Ok(hz) = num.parse::<f64>() else { continue };
            let m = mode(w, h, hz);
            if !o.modes.contains(&m) {
                o.modes.push(m.clone());
            }
            if cur {
                o.current = Some(m);
            }
        }
    }
    outs.retain(|o| !o.name.is_empty());
    outs
}

// ───────────── wlr-randr ─────────────

pub fn parse_wlr_randr(text: &str) -> Vec<Output> {
    let mut outs: Vec<Output> = vec![];
    let mut in_modes = false;
    for line in text.lines() {
        if !line.starts_with(' ') && !line.trim().is_empty() {
            let name = line.split_whitespace().next().unwrap_or("").to_string();
            outs.push(Output { name, ..Default::default() });
            in_modes = false;
            continue;
        }
        let t = line.trim();
        if t.starts_with("Modes:") {
            in_modes = true;
            continue;
        }
        if in_modes {
            // "3840x2160 px, 60.000000 Hz (preferred, current)"
            let Some(o) = outs.last_mut() else { continue };
            let mut parts = t.split_whitespace();
            let Some(res) = parts.next() else { continue };
            let Some((w, h)) = res.split_once('x').and_then(|(w, h)| Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?))) else {
                in_modes = false; // the next property line
                continue;
            };
            let hz = t.split(',').nth(1).and_then(|r| r.trim().split_whitespace().next()).and_then(|r| r.parse::<f64>().ok());
            let Some(hz) = hz else { continue };
            let m = mode(w, h, hz);
            if t.contains("current") {
                o.current = Some(m.clone());
            }
            if !o.modes.contains(&m) {
                o.modes.push(m);
            }
        } else if t.starts_with("Enabled:") && t.contains("no") {
            if let Some(o) = outs.last_mut() {
                o.current = None;
            }
        }
    }
    outs
}

// ───────────── kscreen-doctor -j ─────────────

pub fn parse_kscreen(text: &str) -> Result<Vec<Output>, DisplayError> {
    let v: serde_json::Value = serde_json::from_str(text).map_err(|e| DisplayError::Os(format!("kscreen-doctor output not understood: {e}")))?;
    let mut outs = vec![];
    for o in v["outputs"].as_array().into_iter().flatten() {
        if !o["connected"].as_bool().unwrap_or(false) {
            continue;
        }
        let name = o["name"].as_str().unwrap_or("").to_string();
        let mut out = Output { name, ..Default::default() };
        let cur = o["currentModeId"].as_str().map(String::from);
        for m in o["modes"].as_array().into_iter().flatten() {
            let (Some(w), Some(h), Some(r)) = (m["size"]["width"].as_u64(), m["size"]["height"].as_u64(), m["refreshRate"].as_f64()) else { continue };
            let dm = mode(w as u32, h as u32, r);
            if m["id"].as_str().map(String::from) == cur {
                out.current = Some(dm.clone());
            }
            if !out.modes.contains(&dm) {
                out.modes.push(dm);
            }
        }
        outs.push(out);
    }
    Ok(outs)
}

impl DisplayBackend for LinuxDisplay {
    fn name(&self) -> &'static str {
        "linux"
    }
    fn spec(&self) -> String {
        "os".into()
    }
    fn can_set(&self) -> bool {
        self.tool != Tool::ReadOnly
    }
    fn list(&self) -> Result<Vec<DisplayInfo>, DisplayError> {
        Ok(self
            .outputs()?
            .into_iter()
            .filter_map(|o| {
                let cur = o.current.clone().or_else(|| o.modes.first().cloned())?;
                Some(DisplayInfo { id: format!("lx:{}", o.name), name: o.display_name(), builtin: is_builtin(&o.name), current: cur })
            })
            .collect())
    }
    fn modes(&self, id: &str) -> Result<Vec<DisplayMode>, DisplayError> {
        Ok(self.find(id)?.modes)
    }
    fn current(&self, id: &str) -> Result<DisplayMode, DisplayError> {
        let o = self.find(id)?;
        o.current.or_else(|| o.modes.first().cloned()).ok_or_else(|| DisplayError::NotFound(id.into()))
    }
    fn set_mode(&self, id: &str, m: &DisplayMode) -> Result<(), DisplayError> {
        let o = self.find(id)?;
        if !o.modes.contains(m) {
            return Err(DisplayError::Os(format!("{} does not advertise {}", o.name, m.label())));
        }
        let res = format!("{}x{}", m.width, m.height);
        let rate = m.hz.to_string();
        let run = |p: &str, a: &[&str]| self.runner.run(p, a).map(|_| ()).map_err(DisplayError::Os);
        match self.tool {
            Tool::Xrandr => run("xrandr", &["--output", &o.name, "--mode", &res, "--rate", &rate]),
            Tool::WlrRandr => run("wlr-randr", &["--output", &o.name, "--mode", &format!("{res}@{rate}")]),
            Tool::KScreen => run("kscreen-doctor", &[&format!("output.{}.mode.{res}@{rate}", o.name)]),
            Tool::ReadOnly => Err(DisplayError::Unsupported(unsupported_text())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A runner that answers from fixtures and records every command.
    struct Fake {
        out: String,
        calls: std::sync::Arc<Mutex<Vec<String>>>,
    }
    impl Runner for Fake {
        fn run(&self, prog: &str, args: &[&str]) -> Result<String, String> {
            self.calls.lock().unwrap().push(format!("{prog} {}", args.join(" ")));
            Ok(self.out.clone())
        }
    }

    fn fake(out: &str) -> (Box<dyn Runner>, std::sync::Arc<Mutex<Vec<String>>>) {
        let calls = std::sync::Arc::new(Mutex::new(vec![]));
        (Box::new(Fake { out: out.into(), calls: calls.clone() }), calls)
    }

    /// A valid 128-byte base EDID with the given monitor name.
    fn edid(name: &str) -> Vec<u8> {
        let mut e = vec![0u8; 128];
        e[..8].copy_from_slice(&[0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0]);
        let d = &mut e[54 + 18..54 + 36];
        d[3] = 0xFC;
        let mut n = name.as_bytes().to_vec();
        n.push(0x0A);
        n.resize(13, b' ');
        d[5..18].copy_from_slice(&n[..13]);
        let sum: u32 = e[..127].iter().map(|b| *b as u32).sum();
        e[127] = (256 - (sum % 256)) as u8;
        e
    }

    fn sysfs(dir: &Path) {
        for (c, name, status) in [("card0-HDMI-A-1", "GLASSES", "connected"), ("card0-eDP-1", "Laptop panel", "connected"), ("card0-DP-2", "Old", "disconnected")] {
            let p = dir.join(c);
            std::fs::create_dir_all(&p).unwrap();
            std::fs::write(p.join("status"), format!("{status}\n")).unwrap();
            std::fs::write(p.join("edid"), edid(name)).unwrap();
            std::fs::write(p.join("modes"), "3840x1080\n1920x1080\n").unwrap();
        }
        std::fs::create_dir_all(dir.join("card0")).unwrap(); // the card itself is not a connector
        std::fs::create_dir_all(dir.join("version")).unwrap();
    }

    const XRANDR: &str = "Screen 0: minimum 320 x 200, current 5760 x 1080, maximum 16384 x 16384
HDMI-1 connected 3840x1080+0+0 (normal left inverted right x axis y axis) 600mm x 200mm
   3840x1080     60.00*+  90.00    120.00
   1920x1080     60.00    50.00
eDP-1 connected primary 1920x1080+3840+0 (normal left inverted right x axis y axis) 344mm x 193mm
   1920x1080     60.01*+  48.01
DP-2 disconnected (normal left inverted right x axis y axis)
   1024x768      60.00
";

    #[test]
    fn edid_names_are_read_and_bad_blobs_are_refused() {
        assert_eq!(edid_name(&edid("GLASSES")).as_deref(), Some("GLASSES"));
        assert_eq!(edid_name(&edid("Dell U2720Q")).as_deref(), Some("Dell U2720Q"));
        assert_eq!(edid_name(&[0u8; 128]), None);
        assert_eq!(edid_name(&[0u8; 10]), None);
        let mut noname = edid("X");
        noname[54 + 18 + 3] = 0xFD; // a range-limits descriptor instead
        assert_eq!(edid_name(&noname), None);
    }

    #[test]
    fn sysfs_lists_connected_connectors_with_their_edid_names() {
        let d = std::env::temp_dir().join(format!("glasses-lx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        sysfs(&d);
        let c = read_sysfs(&d);
        assert_eq!(c.iter().map(|c| c.connector.as_str()).collect::<Vec<_>>(), ["HDMI-A-1", "eDP-1"], "the disconnected output is dropped");
        assert_eq!(c.iter().find(|c| c.connector == "HDMI-A-1").unwrap().edid_name.as_deref(), Some("GLASSES"));
        assert_eq!(c.iter().find(|c| c.connector == "HDMI-A-1").unwrap().modes.len(), 2);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn xrandr_output_is_parsed_with_current_modes_and_disconnected_outputs_dropped() {
        let o = parse_xrandr(XRANDR);
        assert_eq!(o.len(), 2);
        let h = &o[0];
        assert_eq!(h.name, "HDMI-1");
        assert_eq!(h.current, Some(DisplayMode::fixed(3840, 1080, 60)));
        assert!(h.modes.contains(&DisplayMode::fixed(3840, 1080, 120)) && h.modes.contains(&DisplayMode::fixed(1920, 1080, 50)));
        assert_eq!(o[1].current, Some(DisplayMode::fixed(1920, 1080, 60)), "60.01 rounds to 60");
        assert!(!o.iter().any(|o| o.name == "DP-2"));
    }

    #[test]
    fn wlr_randr_output_is_parsed() {
        let t = "HDMI-A-1 \"Glasses GLASSES (HDMI-A-1)\"
  Make: Glasses
  Enabled: yes
  Modes:
    3840x1080 px, 60.000000 Hz (preferred, current)
    3840x1080 px, 120.000000 Hz
    1920x1080 px, 90.000000 Hz
  Position: 0,0
eDP-1 \"Laptop\"
  Enabled: yes
  Modes:
    1920x1080 px, 60.000000 Hz (current)
";
        let o = parse_wlr_randr(t);
        assert_eq!(o.len(), 2);
        assert_eq!(o[0].name, "HDMI-A-1");
        assert_eq!(o[0].current, Some(DisplayMode::fixed(3840, 1080, 60)));
        assert_eq!(o[0].modes.len(), 3, "Position: is not a mode");
        assert_eq!(o[1].modes, vec![DisplayMode::fixed(1920, 1080, 60)]);
    }

    #[test]
    fn kscreen_json_is_parsed_and_garbage_is_an_error() {
        let j = r#"{"outputs":[{"name":"HDMI-A-1","connected":true,"enabled":true,"currentModeId":"2","modes":[{"id":"1","size":{"width":3840,"height":1080},"refreshRate":120.0},{"id":"2","size":{"width":3840,"height":1080},"refreshRate":59.94}]},{"name":"DP-1","connected":false,"modes":[]}]}"#;
        let o = parse_kscreen(j).unwrap();
        assert_eq!(o.len(), 1);
        assert_eq!(o[0].current, Some(DisplayMode::fixed(3840, 1080, 60)));
        assert_eq!(o[0].modes.len(), 2);
        assert!(parse_kscreen("not json").is_err());
    }

    #[test]
    fn the_session_decides_the_tool() {
        let has = |p: &str| ["xrandr", "wlr-randr", "kscreen-doctor"].contains(&p);
        assert_eq!(choose_tool("x11", "XFCE", &has), Tool::Xrandr);
        assert_eq!(choose_tool("wayland", "sway", &has), Tool::WlrRandr);
        assert_eq!(choose_tool("wayland", "KDE", &has), Tool::KScreen);
        assert_eq!(choose_tool("x11", "KDE", &has), Tool::KScreen);
        assert_eq!(choose_tool("wayland", "GNOME", &has), Tool::ReadOnly, "GNOME on Wayland can only be listed");
        assert_eq!(choose_tool("x11", "GNOME", &has), Tool::Xrandr);
        assert_eq!(choose_tool("x11", "i3", &|_: &str| false), Tool::ReadOnly);
    }

    #[test]
    fn the_glasses_display_is_found_by_edid_name_and_the_laptop_panel_is_builtin() {
        let d = std::env::temp_dir().join(format!("glasses-lx2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        sysfs(&d);
        let (r, _) = fake(XRANDR);
        let b = LinuxDisplay::with(&d, r, Tool::Xrandr);
        let l = b.list().unwrap();
        let g = l.iter().find(|x| x.name == "GLASSES").expect("matched by EDID name through the HDMI-A-1 / HDMI-1 normalisation");
        assert_eq!((g.id.as_str(), g.builtin, g.current.clone()), ("lx:HDMI-1", false, DisplayMode::fixed(3840, 1080, 60)));
        assert!(l.iter().find(|x| x.id == "lx:eDP-1").unwrap().builtin);
        assert!(b.can_set());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn mode_changes_use_the_right_command_and_refuse_modes_that_are_not_advertised() {
        let d = std::env::temp_dir().join(format!("glasses-lx3-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        sysfs(&d);
        for (tool, out, want) in [
            (Tool::Xrandr, XRANDR.to_string(), "xrandr --output HDMI-1 --mode 3840x1080 --rate 120"),
            (Tool::WlrRandr, "HDMI-1 \"x\"\n  Enabled: yes\n  Modes:\n    3840x1080 px, 60.000000 Hz (current)\n    3840x1080 px, 120.000000 Hz\n".to_string(), "wlr-randr --output HDMI-1 --mode 3840x1080@120"),
            (Tool::KScreen, r#"{"outputs":[{"name":"HDMI-1","connected":true,"currentModeId":"1","modes":[{"id":"1","size":{"width":3840,"height":1080},"refreshRate":60.0},{"id":"2","size":{"width":3840,"height":1080},"refreshRate":120.0}]}]}"#.to_string(), "kscreen-doctor output.HDMI-1.mode.3840x1080@120"),
        ] {
            let (r, calls) = fake(&out);
            let b = LinuxDisplay::with(&d, r, tool);
            b.set_mode("lx:HDMI-1", &DisplayMode::fixed(3840, 1080, 120)).unwrap();
            assert_eq!(calls.lock().unwrap().last().unwrap(), want, "{tool:?}");
            let before = calls.lock().unwrap().len();
            assert!(b.set_mode("lx:HDMI-1", &DisplayMode::fixed(1234, 567, 60)).is_err(), "a mode that is not advertised is never sent");
            assert_eq!(calls.lock().unwrap().len(), before + 1, "only the query ran, no change command");
            assert!(b.set_mode("lx:HDMI-9", &DisplayMode::fixed(3840, 1080, 60)).is_err());
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_desktop_without_a_tool_lists_but_cannot_set_and_says_why() {
        let d = std::env::temp_dir().join(format!("glasses-lx4-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        sysfs(&d);
        let (r, calls) = fake("");
        let b = LinuxDisplay::with(&d, r, Tool::ReadOnly);
        assert!(!b.can_set());
        let l = b.list().unwrap();
        assert!(l.iter().any(|x| x.name == "GLASSES"));
        let e = b.set_mode("lx:HDMI-A-1", &DisplayMode::fixed(3840, 1080, 60)).unwrap_err();
        assert!(e.to_string().contains("display settings"), "{e}");
        assert!(calls.lock().unwrap().is_empty(), "no external command is run");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn connector_names_normalise_across_sysfs_and_x11() {
        assert_eq!(norm("HDMI-A-1"), norm("HDMI-1"));
        assert_eq!(norm("DP-2"), "dp-2");
        assert!(is_builtin("eDP-1") && is_builtin("LVDS-1") && !is_builtin("HDMI-A-1"));
    }
}
