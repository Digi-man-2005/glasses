//! JSON-RPC method dispatch (transport-independent, so tests can call it directly).

use crate::calibration::Eye;
use crate::daemon::{Daemon, RpcError};
use crate::input::{InputEvent, Source};
use crate::overlay::{CardPatch, MonitorSpec, WorkLayout};
use glasses_proto::{Mode, RingKind, VideoFormat};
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
    count: Option<usize>,
    monitors: Option<Vec<MonitorSpec>>,
    overlay_disparity_px: Option<i16>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InjectP {
    kind: RingKind,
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
struct FinishP {
    save: bool,
}

pub async fn dispatch(d: &Daemon, method: &str, params: Value) -> Result<Value, RpcError> {
    let params = if params.is_null() { json!({}) } else { params };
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
            Ok(json!({"id": d.show_card(a.id, a.title, a.body, a.image_b64, a.ttl_ms)?}))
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
            let mut l = match (a.count, a.monitors) {
                (Some(n), None) => WorkLayout::default_for(n),
                (None, Some(m)) => WorkLayout { monitors: m, overlay_disparity_px: 2 },
                _ => return Err(RpcError::Params("give exactly one of `count` or `monitors`".into())),
            };
            if let Some(x) = a.overlay_disparity_px {
                l.overlay_disparity_px = x;
            }
            d.set_work_layout(l)?;
            Ok(json!({}))
        }
        "recentre" => {
            d.recentre().await?;
            Ok(json!({}))
        }
        "set_anchor" => {
            d.set_anchor(p::<AnchorP>(params)?.enabled).await?;
            Ok(json!({}))
        }
        "inject_input" => {
            d.inject(InputEvent { kind: p::<InjectP>(params)?.kind, source: Source::Api });
            Ok(json!({}))
        }
        "start_calibration" => d.start_calibration().await,
        "calibration_nudge" => {
            let a: NudgeP = p(params)?;
            Ok(json!({"offsets": d.calibration_nudge(a.eye, a.dx, a.dy).await?}))
        }
        "finish_calibration" => d.finish_calibration(p::<FinishP>(params)?.save).await,
        other => Err(RpcError::NotFound(other.into())),
    }
}
