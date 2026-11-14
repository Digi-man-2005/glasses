//! JSON-RPC method dispatch (transport-independent, so tests can call it directly).

use crate::calibration::Eye;
use crate::daemon::{Daemon, FrameStatsReport, RpcError};
use crate::pattern::Pattern;
use crate::input::{InputEvent, Source};
use crate::overlay::CardPatch;
use crate::worklayout::{MonitorSpec, Preset, ScaleMode, SourceSpec, WorkLayout};
use glasses_proto::{EyeOffsets, Mode, RingKind, VideoFormat};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

fn p<T: DeserializeOwned>(v: Value) -> Result<T, RpcError> {
    serde_json::from_value(v).map_err(|e| RpcError::Params(e.to_string()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModeP {
    mode: Mode,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PermilleP {
    permille: u16,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FormatP {
    format: VideoFormat,
    #[serde(default)]
    force: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShowCardP {
    id: Option<String>,
    #[serde(default)]
    style: crate::overlay::CardStyle,
    title: String,
    #[serde(default)]
    body: String,
    image_b64: Option<String>,
    ttl_ms: Option<u64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateCardP {
    id: String,
    title: Option<String>,
    body: Option<String>,
    image_b64: Option<String>,
    ttl_ms: Option<u64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdP {
    id: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NotifyP {
    text: String,
    ttl_ms: Option<u64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LayoutP {
    /// "single" | "two" | "three" (keeps what each monitor shows)
    preset: Option<String>,
    /// Same as a preset by monitor count.
    count: Option<usize>,
    /// A full custom layout.
    monitors: Option<Vec<MonitorSpec>>,
    overlay_disparity_px: Option<i16>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceP {
    monitor: usize,
    /// none | display:<n> | window:<title text>
    source: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScaleP {
    monitor: Option<usize>,
    mode: ScaleMode,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PanP {
    monitor: usize,
    dx: i32,
    dy: i32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FocusP {
    monitor: usize,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InjectP {
    kind: RingKind,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FocusModeP {
    enabled: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RingPairingP {
    open: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RingLearnP {
    target: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RingMapP {
    kind: u8,
    action: u8,
}

fn hid_map_json(m: &[(u16, u8)]) -> Value {
    let names = ["button", "swipe_up", "swipe_down"];
    Value::Array(m.iter().map(|(u, t)| json!({"usage": format!("0x{u:04X}"), "target": names.get(*t as usize).copied().unwrap_or("?")})).collect())
}

fn ring_json(s: &glasses_proto::RingStatus) -> Value {
    json!({"state": s.state, "name": s.name, "battery": s.battery, "window_s": s.window_s, "reason": s.reason})
}

const RING_KIND_NAMES: [&str; 8] = ["tap", "double_tap", "long_press", "swipe_next", "swipe_prev", "long_release", "press_down", "press_up"];
const RING_ACTION_NAMES: [&str; 6] = ["none", "cycle_dimming", "toggle_video", "brightness_up", "brightness_down", "sleep_wake"];

fn ring_mapping_json(m: &[u8]) -> Value {
    Value::Object(m.iter().enumerate().map(|(i, a)| (RING_KIND_NAMES.get(i).copied().unwrap_or("?").to_string(), json!(RING_ACTION_NAMES.get(*a as usize).copied().unwrap_or("?")))).collect())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AnchorP {
    enabled: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NudgeP {
    eye: Eye,
    dx: i16,
    dy: i16,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PatternP {
    /// A pattern name, or "off".
    name: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OffsetsP {
    left_x: i16,
    left_y: i16,
    right_x: i16,
    right_y: i16,
    #[serde(default = "yes")]
    save: bool,
}
fn yes() -> bool {
    true
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ControlP {
    action: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FinishP {
    save: bool,
}

pub async fn dispatch(d: &Daemon, method: &str, params: Value) -> Result<Value, RpcError> {
    let params = if params.is_null() { json!({}) } else { params };
    // a call that is not a pure read or an internal report shows a person is there
    if !(method.starts_with("get_") || method.starts_with("report_") || method.starts_with("subscribe_")) {
        d.note_activity();
    }
    match method {
        "get_status" => Ok(d.status().await),
        "set_mode" => {
            let m = d.set_mode(p::<ModeP>(params)?.mode).await?;
            Ok(json!({"mode": m}))
        }
        "revert_mode" => Ok(json!({"mode": d.revert_mode().await?})),
        "set_dimming" => Ok(json!({"applied_permille": d.set_dimming(p::<PermilleP>(params)?.permille).await?})),
        "set_brightness" => Ok(json!({"applied_permille": d.set_brightness(p::<PermilleP>(params)?.permille).await?})),
        "set_video_format" => {
            let a: FormatP = p(params)?;
            d.set_video_format(a.format, a.force).await?;
            Ok(json!({}))
        }
        "show_card" => {
            let a: ShowCardP = p(params)?;
            Ok(json!({"id": d.show_card_styled(a.id, a.style, a.title, a.body, a.image_b64, a.ttl_ms)?}))
        }
        "update_card" => {
            let a: UpdateCardP = p(params)?;
            d.update_card(&a.id, CardPatch { title: a.title, body: a.body, image_b64: a.image_b64, ttl_ms: a.ttl_ms })?;
            Ok(json!({}))
        }
        "dismiss_card" => {
            d.dismiss_card(&p::<IdP>(params)?.id)?;
            Ok(json!({}))
        }
        "notify" => {
            let a: NotifyP = p(params)?;
            Ok(json!({"id": d.notify(a.text, a.ttl_ms.unwrap_or(4000))}))
        }
        "clear_overlay" => {
            d.clear_overlay();
            Ok(json!({}))
        }
        "set_work_layout" => {
            let a: LayoutP = p(params)?;
            let cur = d.layout();
            let mut l = match (a.preset, a.count, a.monitors) {
                (Some(name), None, None) => {
                    let pr = Preset::parse(&name).ok_or_else(|| RpcError::Params(format!("unknown preset {name:?}; try single, two or three")))?;
                    cur.with_preset_keeping_assignments(pr)
                }
                (None, Some(n), None) => cur.with_preset_keeping_assignments(Preset::from_count(n)),
                (None, None, Some(m)) => WorkLayout { monitors: m, overlay_disparity_px: cur.overlay_disparity_px, preset: None },
                _ => return Err(RpcError::Params("give exactly one of `preset`, `count` or `monitors`".into())),
            };
            if let Some(x) = a.overlay_disparity_px {
                l.overlay_disparity_px = x;
            }
            d.set_work_layout(l)?;
            Ok(json!({"layout": d.layout()}))
        }
        "next_layout" => Ok(json!({"preset": d.cycle_layout(true)?})),
        "previous_layout" => Ok(json!({"preset": d.cycle_layout(false)?})),
        "set_source" => {
            let a: SourceP = p(params)?;
            let s = SourceSpec::parse(&a.source).map_err(|e| RpcError::Params(e.to_string()))?;
            d.set_source(a.monitor, s)?;
            Ok(json!({"layout": d.layout()}))
        }
        "set_scale_mode" => {
            let a: ScaleP = p(params)?;
            d.set_scale_mode(a.monitor, a.mode)?;
            Ok(json!({"layout": d.layout()}))
        }
        "pan_monitor" => {
            let a: PanP = p(params)?;
            d.pan_monitor(a.monitor, a.dx, a.dy)?;
            Ok(json!({}))
        }
        "set_focus" => {
            d.set_focus(p::<FocusP>(params)?.monitor)?;
            Ok(json!({}))
        }
        "report_capture" => {
            d.report_capture(params);
            Ok(json!({}))
        }
        "recentre" => {
            d.recentre().await?;
            Ok(json!({}))
        }
        "set_anchor" => {
            let note = d.set_anchor(p::<AnchorP>(params)?.enabled).await?;
            Ok(json!({"notice": note}))
        }
        "set_focus_mode" => {
            let on = p::<FocusModeP>(params)?.enabled;
            Ok(json!({"focus_mode": d.set_focus_mode(on)}))
        }
        "toggle_focus_mode" => Ok(json!({"focus_mode": d.toggle_focus_mode()})),
        "get_burn_in" => Ok(d.burn_in_report()),
        "report_burn_in" => {
            d.report_burn_in(params);
            Ok(json!({}))
        }
        "get_thermal" => Ok(d.thermal_report()),
        "get_ring" => Ok(ring_json(&d.get_ring().await?)),
        "ring_pairing" => Ok(ring_json(&d.ring_pairing(p::<RingPairingP>(params)?.open).await?)),
        "forget_ring" => Ok(ring_json(&d.forget_ring().await?)),
        "set_ring_mapping" => {
            let a = p::<RingMapP>(params)?;
            Ok(json!({"mapping": ring_mapping_json(&d.set_ring_mapping(a.kind, a.action).await?)}))
        }
        "ring_learn" => {
            let t = match p::<RingLearnP>(params)?.target.as_str() {
                "button" => 0,
                "swipe_up" => 1,
                "swipe_down" => 2,
                "cancel" => 255,
                other => return Err(RpcError::Params(format!("unknown learn target {other:?} (button | swipe_up | swipe_down | cancel)"))),
            };
            d.ring_learn(t).await?;
            Ok(json!({}))
        }
        "get_hid_map" => Ok(json!({"entries": hid_map_json(&d.hid_map().await?)})),
        "clear_hid_map" => {
            d.clear_hid_map().await?;
            Ok(json!({}))
        }
        "get_ring_mapping" => Ok(json!({"mapping": ring_mapping_json(&d.get_ring_mapping().await?)})),
        "report_anchor" => {
            d.report_anchor(params);
            Ok(json!({}))
        }
        "subscribe_orientation" => Ok(json!({"subscribed": true})), // handled by the connection (api.rs)
        "inject_input" => {
            d.inject(InputEvent { kind: p::<InjectP>(params)?.kind, source: Source::Api });
            Ok(json!({}))
        }
        "start_calibration" => d.start_calibration().await,
        "calibration_nudge" => {
            let a: NudgeP = p(params)?;
            Ok(json!({"offsets": d.calibration_nudge(a.eye, a.dx, a.dy).await?}))
        }
        "set_pattern" => {
            let a: PatternP = p(params)?;
            let pat = if a.name == "off" { None } else { Some(Pattern::parse(&a.name).ok_or_else(|| RpcError::Params(format!("unknown pattern {:?}; try one of: off, {}", a.name, Pattern::ALL.map(|p| p.name()).join(", "))))?) };
            d.set_pattern(pat)?;
            Ok(json!({"pattern": pat}))
        }
        "set_eye_offsets" => {
            let a: OffsetsP = p(params)?;
            d.set_eye_offsets(EyeOffsets { left_x: a.left_x, left_y: a.left_y, right_x: a.right_x, right_y: a.right_y }, a.save).await
        }
        "get_displays" => Ok(d.display_report()),
        "restore_display" => {
            d.restore_display().await;
            Ok(d.display_report())
        }
        "get_compositor_state" => Ok(d.compositor_state()),
        "report_frame_stats" => {
            d.report_frame_stats(p::<FrameStatsReport>(params)?);
            Ok(json!({}))
        }
        "calibration_control" => {
            d.calibration_control(&p::<ControlP>(params)?.action).await?;
            Ok(json!({}))
        }
        "finish_calibration" => d.finish_calibration(p::<FinishP>(params)?.save).await,
        other => Err(RpcError::NotFound(other.into())),
    }
}
