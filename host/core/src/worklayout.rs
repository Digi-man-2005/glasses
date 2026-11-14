//! WORK-mode layout: up to three head-locked virtual monitors inside the central ~35 degrees,
//! each assigned a capture source, saved between runs.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const MAX_MONITORS: usize = 3;
pub const MAX_SPAN_DEG: f32 = 35.0;

/// What a virtual monitor shows. Capture only ever happens for sources the user assigned.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum SourceSpec {
    /// Nothing assigned: the monitor stays black and nothing is captured for it.
    #[default]
    None,
    /// A whole display by index in the capture backend's list (0 = primary).
    Display(u32),
    /// A single window whose title or application name contains this text (case-insensitive).
    Window(String),
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum SourceParseError {
    #[error("invalid source {0:?}: use none, display:<index> or window:<title text>")]
    Bad(String),
}

impl SourceSpec {
    pub fn parse(s: &str) -> Result<SourceSpec, SourceParseError> {
        let t = s.trim();
        if t.eq_ignore_ascii_case("none") || t.is_empty() {
            return Ok(SourceSpec::None);
        }
        if let Some(n) = t.strip_prefix("display:") {
            return n.trim().parse().map(SourceSpec::Display).map_err(|_| SourceParseError::Bad(s.into()));
        }
        if let Some(w) = t.strip_prefix("window:") {
            let w = w.trim();
            return if w.is_empty() { Err(SourceParseError::Bad(s.into())) } else { Ok(SourceSpec::Window(w.to_string())) };
        }
        Err(SourceParseError::Bad(s.into()))
    }
}

impl std::fmt::Display for SourceSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SourceSpec::None => write!(f, "none"),
            SourceSpec::Display(n) => write!(f, "display:{n}"),
            SourceSpec::Window(w) => write!(f, "window:{w}"),
        }
    }
}

impl Serialize for SourceSpec {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for SourceSpec {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        SourceSpec::parse(&s).map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScaleMode {
    /// Scaled to the monitor's angular size with high-quality filtering.
    #[default]
    Fit,
    /// 1:1 pixel mapping: one source pixel per panel pixel, no scaling (text stays crisp).
    /// Sources larger than the monitor are cropped; pan with `pan_x`/`pan_y`.
    OneToOne,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorSpec {
    #[serde(default)]
    pub source: SourceSpec,
    /// Horizontal centre, degrees (0 = straight ahead, + right).
    pub yaw_deg: f32,
    /// Angular width, degrees.
    pub width_deg: f32,
    #[serde(default)]
    pub scale: ScaleMode,
    /// Crop offset in source pixels for 1:1 mode (0,0 = centred).
    #[serde(default)]
    pub pan_x: i32,
    #[serde(default)]
    pub pan_y: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    /// One large centre monitor.
    Single,
    /// Two side by side.
    Two,
    /// Three, the centre one large.
    Three,
}

impl Preset {
    pub const ALL: [Preset; 3] = [Preset::Single, Preset::Two, Preset::Three];

    pub fn name(self) -> &'static str {
        match self {
            Preset::Single => "single",
            Preset::Two => "two",
            Preset::Three => "three",
        }
    }

    pub fn parse(s: &str) -> Option<Preset> {
        Preset::ALL.into_iter().find(|p| p.name() == s)
    }

    pub fn from_count(n: usize) -> Preset {
        match n {
            0 | 1 => Preset::Single,
            2 => Preset::Two,
            _ => Preset::Three,
        }
    }

    pub fn next(self) -> Preset {
        Preset::ALL[(Preset::ALL.iter().position(|&p| p == self).unwrap() + 1) % 3]
    }

    pub fn prev(self) -> Preset {
        Preset::ALL[(Preset::ALL.iter().position(|&p| p == self).unwrap() + 2) % 3]
    }

    fn geometry(self) -> &'static [(f32, f32)] {
        // (yaw, width) in degrees; every preset fits the central 35 degrees with 0.5 degree gaps
        match self {
            Preset::Single => &[(0.0, 30.0)],
            Preset::Two => &[(-8.75, 17.0), (8.75, 17.0)],
            Preset::Three => &[(-13.0, 8.5), (0.0, 17.0), (13.0, 8.5)],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkLayout {
    pub monitors: Vec<MonitorSpec>,
    /// Small left/right disparity (pixels) for subtle depth of the overlay.
    pub overlay_disparity_px: i16,
    /// The preset this layout came from, if it still matches one.
    #[serde(default)]
    pub preset: Option<Preset>,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum LayoutError {
    #[error("1 to 3 monitors supported")]
    Count,
    #[error("layout spans {0:.1}° but must stay within the central {MAX_SPAN_DEG}°")]
    Span(f32),
    #[error("monitor widths must be between 5° and 35°")]
    Width,
    #[error("overlay disparity must be within ±8 px")]
    Disparity,
    #[error("monitor {0} does not exist in this layout")]
    NoMonitor(usize),
}

impl WorkLayout {
    pub fn preset(p: Preset) -> WorkLayout {
        WorkLayout {
            monitors: p.geometry().iter().map(|&(yaw, w)| MonitorSpec { source: SourceSpec::None, yaw_deg: yaw, width_deg: w, scale: ScaleMode::Fit, pan_x: 0, pan_y: 0 }).collect(),
            overlay_disparity_px: 2,
            preset: Some(p),
        }
    }

    /// Kept for callers that think in monitor counts.
    pub fn default_for(n: usize) -> WorkLayout {
        WorkLayout::preset(Preset::from_count(n))
    }

    /// Switch preset but keep what each monitor shows (by index) and the disparity.
    pub fn with_preset_keeping_assignments(&self, p: Preset) -> WorkLayout {
        let mut l = WorkLayout::preset(p);
        l.overlay_disparity_px = self.overlay_disparity_px;
        for (new, old) in l.monitors.iter_mut().zip(&self.monitors) {
            new.source = old.source.clone();
            new.scale = old.scale;
            new.pan_x = old.pan_x;
            new.pan_y = old.pan_y;
        }
        l
    }

    pub fn validate(&self) -> Result<(), LayoutError> {
        if self.monitors.is_empty() || self.monitors.len() > MAX_MONITORS {
            return Err(LayoutError::Count);
        }
        if self.monitors.iter().any(|m| !(5.0..=MAX_SPAN_DEG).contains(&m.width_deg)) {
            return Err(LayoutError::Width);
        }
        let lo = self.monitors.iter().map(|m| m.yaw_deg - m.width_deg / 2.0).fold(f32::MAX, f32::min);
        let hi = self.monitors.iter().map(|m| m.yaw_deg + m.width_deg / 2.0).fold(f32::MIN, f32::max);
        if hi - lo > MAX_SPAN_DEG + 0.01 {
            return Err(LayoutError::Span(hi - lo));
        }
        if self.overlay_disparity_px.abs() > 8 {
            return Err(LayoutError::Disparity);
        }
        Ok(())
    }

    pub fn monitor_mut(&mut self, i: usize) -> Result<&mut MonitorSpec, LayoutError> {
        self.monitors.get_mut(i).ok_or(LayoutError::NoMonitor(i))
    }

    /// The sources that will be captured (deduplicated): nothing else is ever captured.
    pub fn chosen_sources(&self) -> Vec<SourceSpec> {
        let mut v: Vec<SourceSpec> = Vec::new();
        for m in &self.monitors {
            if m.source != SourceSpec::None && !v.contains(&m.source) {
                v.push(m.source.clone());
            }
        }
        v
    }
}

/// `[work]` in glassesd.toml: defaults used until the user changes the layout.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkCfg {
    pub preset: Option<Preset>,
    /// One entry per monitor: "none", "display:0", "window:Terminal".
    pub sources: Vec<String>,
    pub scale: Option<ScaleMode>,
    pub overlay_disparity_px: Option<i16>,
    /// A ring tap with no card to dismiss cycles the layout preset (default true).
    pub tap_cycles_layout: Option<bool>,
}

impl WorkCfg {
    pub fn initial_layout(&self) -> Result<WorkLayout, String> {
        let mut l = WorkLayout::preset(self.preset.unwrap_or(Preset::Single));
        for (m, s) in l.monitors.iter_mut().zip(&self.sources) {
            m.source = SourceSpec::parse(s).map_err(|e| e.to_string())?;
        }
        if self.sources.len() > l.monitors.len() {
            return Err(format!("work.sources has {} entries but the {} preset has {} monitors", self.sources.len(), l.preset.unwrap().name(), l.monitors.len()));
        }
        if let Some(sc) = self.scale {
            l.monitors.iter_mut().for_each(|m| m.scale = sc);
        }
        if let Some(d) = self.overlay_disparity_px {
            l.overlay_disparity_px = d;
        }
        l.validate().map_err(|e| e.to_string())?;
        Ok(l)
    }

    pub fn tap_cycles_layout(&self) -> bool {
        self.tap_cycles_layout.unwrap_or(true)
    }
}

/// Saves the layout between runs (`<config>/work_layout.json`, atomic replace).
pub struct LayoutStore {
    path: PathBuf,
}

impl LayoutStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        LayoutStore { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<Option<WorkLayout>, String> {
        match std::fs::read_to_string(&self.path) {
            Ok(s) => {
                let l: WorkLayout = serde_json::from_str(&s).map_err(|e| format!("{}: {e}", self.path.display()))?;
                l.validate().map_err(|e| format!("{}: {e}", self.path.display()))?;
                Ok(Some(l))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", self.path.display())),
        }
    }

    pub fn save(&self, l: &WorkLayout) -> Result<(), String> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let tmp = self.path.with_extension("json.tmp");
        // the layout contains window titles (what you are looking at): owner-only, like the token
        let bytes = serde_json::to_vec_pretty(l).expect("serialisable");
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp).map_err(|e| e.to_string())?;
            f.write_all(&bytes).map_err(|e| e.to_string())?;
        }
        #[cfg(not(unix))]
        std::fs::write(&tmp, &bytes).map_err(|e| e.to_string())?;
        std::fs::rename(tmp, &self.path).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_spec_parsing_and_display_roundtrip() {
        for (s, want) in [("none", SourceSpec::None), ("", SourceSpec::None), ("display:0", SourceSpec::Display(0)), ("display: 2", SourceSpec::Display(2)), ("window:Terminal", SourceSpec::Window("Terminal".into())), ("window: VS Code ", SourceSpec::Window("VS Code".into()))] {
            assert_eq!(SourceSpec::parse(s).unwrap(), want, "{s:?}");
        }
        for want in [SourceSpec::None, SourceSpec::Display(3), SourceSpec::Window("My Editor".into())] {
            assert_eq!(SourceSpec::parse(&want.to_string()).unwrap(), want);
        }
        for bad in ["display:", "display:x", "window:", "screen:1", "x"] {
            assert!(SourceSpec::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn source_spec_serde_is_a_plain_string() {
        assert_eq!(serde_json::to_string(&SourceSpec::Display(1)).unwrap(), "\"display:1\"");
        assert_eq!(serde_json::from_str::<SourceSpec>("\"window:Mail\"").unwrap(), SourceSpec::Window("Mail".into()));
        assert!(serde_json::from_str::<SourceSpec>("\"nonsense\"").is_err());
    }

    #[test]
    fn presets_fit_the_central_35_degrees_without_overlap() {
        for p in Preset::ALL {
            let l = WorkLayout::preset(p);
            l.validate().unwrap();
            assert_eq!(l.preset, Some(p));
            let mut spans: Vec<(f32, f32)> = l.monitors.iter().map(|m| (m.yaw_deg - m.width_deg / 2.0, m.yaw_deg + m.width_deg / 2.0)).collect();
            spans.sort_by(|a, b| a.0.total_cmp(&b.0));
            assert!(spans.windows(2).all(|w| w[0].1 < w[1].0), "{p:?} monitors overlap: {spans:?}");
            assert!(spans.last().unwrap().1 - spans[0].0 <= MAX_SPAN_DEG);
        }
        assert_eq!(WorkLayout::preset(Preset::Single).monitors.len(), 1);
        assert_eq!(WorkLayout::preset(Preset::Two).monitors.len(), 2);
        let three = WorkLayout::preset(Preset::Three);
        assert!(three.monitors[1].width_deg > three.monitors[0].width_deg, "centre monitor is the large one");
        assert_eq!(three.monitors[1].yaw_deg, 0.0);
    }

    #[test]
    fn preset_cycling_and_names() {
        assert_eq!(Preset::Single.next(), Preset::Two);
        assert_eq!(Preset::Three.next(), Preset::Single);
        assert_eq!(Preset::Single.prev(), Preset::Three);
        for p in Preset::ALL {
            assert_eq!(Preset::parse(p.name()), Some(p));
            assert_eq!(p.next().prev(), p);
        }
        assert_eq!(Preset::from_count(2), Preset::Two);
        assert_eq!(Preset::from_count(9), Preset::Three);
    }

    #[test]
    fn switching_preset_keeps_what_each_monitor_shows() {
        let mut l = WorkLayout::preset(Preset::Two);
        l.monitors[0].source = SourceSpec::Display(0);
        l.monitors[0].scale = ScaleMode::OneToOne;
        l.monitors[1].source = SourceSpec::Window("Terminal".into());
        l.overlay_disparity_px = 3;
        let three = l.with_preset_keeping_assignments(Preset::Three);
        assert_eq!(three.monitors[0].source, SourceSpec::Display(0));
        assert_eq!(three.monitors[1].source, SourceSpec::Window("Terminal".into()));
        assert_eq!(three.monitors[2].source, SourceSpec::None);
        assert_eq!(three.monitors[0].scale, ScaleMode::OneToOne);
        assert_eq!(three.overlay_disparity_px, 3);
        // and shrinking drops the extra monitor's assignment
        let one = l.with_preset_keeping_assignments(Preset::Single);
        assert_eq!(one.monitors.len(), 1);
        assert_eq!(one.monitors[0].source, SourceSpec::Display(0));
    }

    #[test]
    fn only_assigned_sources_are_ever_chosen_for_capture() {
        let mut l = WorkLayout::preset(Preset::Three);
        assert!(l.chosen_sources().is_empty(), "a fresh layout captures nothing");
        l.monitors[0].source = SourceSpec::Display(0);
        l.monitors[1].source = SourceSpec::Display(0);
        l.monitors[2].source = SourceSpec::Window("Mail".into());
        assert_eq!(l.chosen_sources(), vec![SourceSpec::Display(0), SourceSpec::Window("Mail".into())], "deduplicated");
    }

    #[test]
    fn validation() {
        let mut l = WorkLayout::preset(Preset::Three);
        l.monitors[2].yaw_deg = 40.0;
        assert!(matches!(l.validate(), Err(LayoutError::Span(_))));
        assert_eq!(WorkLayout { monitors: vec![], overlay_disparity_px: 0, preset: None }.validate(), Err(LayoutError::Count));
        let mut l = WorkLayout::preset(Preset::Single);
        l.overlay_disparity_px = 20;
        assert_eq!(l.validate(), Err(LayoutError::Disparity));
        let mut l = WorkLayout::preset(Preset::Single);
        l.monitors[0].width_deg = 2.0;
        assert_eq!(l.validate(), Err(LayoutError::Width));
        assert_eq!(WorkLayout::preset(Preset::Single).monitor_mut(5).unwrap_err(), LayoutError::NoMonitor(5));
    }

    #[test]
    fn old_style_json_without_new_fields_still_loads() {
        let l: WorkLayout = serde_json::from_str(r#"{"monitors":[{"yaw_deg":0.0,"width_deg":30.0}],"overlay_disparity_px":2}"#).unwrap();
        assert_eq!(l.monitors[0].source, SourceSpec::None);
        assert_eq!(l.monitors[0].scale, ScaleMode::Fit);
        assert_eq!(l.preset, None);
    }

    #[test]
    fn work_cfg_builds_the_initial_layout() {
        let c: WorkCfg = toml::from_str("preset = \"two\"\nsources = [\"display:0\", \"window:Terminal\"]\nscale = \"one_to_one\"").unwrap();
        let l = c.initial_layout().unwrap();
        assert_eq!(l.monitors.len(), 2);
        assert_eq!(l.monitors[1].source, SourceSpec::Window("Terminal".into()));
        assert!(l.monitors.iter().all(|m| m.scale == ScaleMode::OneToOne));
        assert!(WorkCfg::default().tap_cycles_layout());
        // too many sources for the preset, and bad source text, are errors (not silently dropped)
        let c: WorkCfg = toml::from_str("preset = \"single\"\nsources = [\"display:0\", \"display:1\"]").unwrap();
        assert!(c.initial_layout().unwrap_err().contains("work.sources"));
        let c: WorkCfg = toml::from_str("sources = [\"screen:1\"]").unwrap();
        assert!(c.initial_layout().is_err());
        assert!(toml::from_str::<WorkCfg>("presett = \"two\"").is_err());
    }

    #[test]
    fn store_roundtrip_and_robustness() {
        let dir = std::env::temp_dir().join(format!("glasses-layout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let s = LayoutStore::new(dir.join("work_layout.json"));
        assert_eq!(s.load().unwrap(), None);
        let mut l = WorkLayout::preset(Preset::Two);
        l.monitors[0].source = SourceSpec::Window("Code".into());
        l.monitors[1].pan_x = -40;
        s.save(&l).unwrap();
        assert_eq!(s.load().unwrap(), Some(l));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(s.path()).unwrap().permissions().mode() & 0o777, 0o600, "window titles are private");
        }
        std::fs::write(s.path(), "{broken").unwrap();
        assert!(s.load().is_err(), "a corrupt file is reported, not ignored");
        std::fs::write(s.path(), r#"{"monitors":[],"overlay_disparity_px":2}"#).unwrap();
        assert!(s.load().is_err(), "an invalid layout is refused");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
