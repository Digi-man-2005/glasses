//! Overlay model: assistant cards, toasts, per-monitor layout. Rendering is the
//! compositor's job; this is the state it draws from.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

pub const MAX_BODY: usize = 4000;
pub const MAX_TITLE: usize = 120;
pub const MAX_CARDS: usize = 8;
pub const MAX_TOASTS: usize = 4;
pub const MAX_IMAGE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Card {
    pub id: String,
    pub title: String,
    /// Short markdown.
    pub body: String,
    /// Base64 PNG/JPEG data (no remote URLs: the daemon never fetches).
    pub image_b64: Option<String>,
    pub ttl_ms: Option<u64>,
    #[serde(skip)]
    pub expires_at: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Toast {
    pub id: String,
    pub text: String,
    #[serde(skip)]
    pub expires_at: u64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct CardPatch {
    pub title: Option<String>,
    pub body: Option<String>,
    pub image_b64: Option<String>,
    pub ttl_ms: Option<u64>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum OverlayError {
    #[error("title too long (max {MAX_TITLE})")]
    Title,
    #[error("body too long (max {MAX_BODY})")]
    Body,
    #[error("image too large")]
    Image,
    #[error("no such card: {0}")]
    NoCard(String),
    #[error("too many cards (max {MAX_CARDS})")]
    Full,
}

#[derive(Default)]
pub struct OverlayState {
    cards: Vec<Card>,
    toasts: VecDeque<Toast>,
    focus: usize,
    next_id: u64,
}

fn check(title: &str, body: &str, image: &Option<String>) -> Result<(), OverlayError> {
    if title.chars().count() > MAX_TITLE {
        return Err(OverlayError::Title);
    }
    if body.len() > MAX_BODY {
        return Err(OverlayError::Body);
    }
    if image.as_ref().is_some_and(|i| i.len() > MAX_IMAGE_BYTES) {
        return Err(OverlayError::Image);
    }
    Ok(())
}

impl OverlayState {
    pub fn cards(&self) -> &[Card] {
        &self.cards
    }
    pub fn toasts(&self) -> impl Iterator<Item = &Toast> {
        self.toasts.iter()
    }
    pub fn focused(&self) -> Option<&Card> {
        self.cards.get(self.focus)
    }
    pub fn is_empty(&self) -> bool {
        self.cards.is_empty() && self.toasts.is_empty()
    }

    fn fresh_id(&mut self, prefix: &str) -> String {
        self.next_id += 1;
        format!("{prefix}{}", self.next_id)
    }

    /// Show a card. A caller-supplied `id` replaces an existing card in place.
    pub fn show_card(&mut self, id: Option<String>, title: String, body: String, image_b64: Option<String>, ttl_ms: Option<u64>, now_ms: u64) -> Result<String, OverlayError> {
        check(&title, &body, &image_b64)?;
        let id = id.unwrap_or_else(|| self.fresh_id("c"));
        let card = Card { id: id.clone(), title, body, image_b64, ttl_ms, expires_at: ttl_ms.map(|t| now_ms + t) };
        if let Some(i) = self.cards.iter().position(|c| c.id == id) {
            self.cards[i] = card;
        } else {
            if self.cards.len() >= MAX_CARDS {
                return Err(OverlayError::Full);
            }
            self.cards.push(card);
            self.focus = self.cards.len() - 1; // newest on top
        }
        Ok(id)
    }

    pub fn update_card(&mut self, id: &str, p: CardPatch, now_ms: u64) -> Result<(), OverlayError> {
        let c = self.cards.iter_mut().find(|c| c.id == id).ok_or_else(|| OverlayError::NoCard(id.into()))?;
        let title = p.title.clone().unwrap_or_else(|| c.title.clone());
        let body = p.body.clone().unwrap_or_else(|| c.body.clone());
        let image = p.image_b64.clone().or_else(|| c.image_b64.clone());
        check(&title, &body, &image)?;
        c.title = title;
        c.body = body;
        c.image_b64 = image;
        if let Some(t) = p.ttl_ms {
            c.ttl_ms = Some(t);
            c.expires_at = Some(now_ms + t);
        }
        Ok(())
    }

    pub fn dismiss_card(&mut self, id: &str) -> Result<(), OverlayError> {
        let i = self.cards.iter().position(|c| c.id == id).ok_or_else(|| OverlayError::NoCard(id.into()))?;
        self.cards.remove(i);
        self.clamp_focus();
        Ok(())
    }

    pub fn dismiss_focused(&mut self) -> Option<String> {
        let id = self.focused()?.id.clone();
        self.cards.remove(self.focus);
        self.clamp_focus();
        Some(id)
    }

    pub fn notify(&mut self, text: String, ttl_ms: u64, now_ms: u64) -> String {
        let id = self.fresh_id("t");
        if self.toasts.len() >= MAX_TOASTS {
            self.toasts.pop_front();
        }
        self.toasts.push_back(Toast { id: id.clone(), text, expires_at: now_ms + ttl_ms });
        id
    }

    pub fn clear(&mut self) {
        self.cards.clear();
        self.toasts.clear();
        self.focus = 0;
    }

    pub fn focus_next(&mut self) -> bool {
        if self.cards.len() < 2 {
            return false;
        }
        self.focus = (self.focus + 1) % self.cards.len();
        true
    }

    pub fn focus_prev(&mut self) -> bool {
        if self.cards.len() < 2 {
            return false;
        }
        self.focus = (self.focus + self.cards.len() - 1) % self.cards.len();
        true
    }

    fn clamp_focus(&mut self) {
        if self.focus >= self.cards.len() {
            self.focus = self.cards.len().saturating_sub(1);
        }
    }

    /// Drop expired cards/toasts; returns whether anything changed.
    pub fn expire(&mut self, now_ms: u64) -> bool {
        let (nc, nt) = (self.cards.len(), self.toasts.len());
        self.cards.retain(|c| c.expires_at.map_or(true, |e| e > now_ms));
        self.toasts.retain(|t| t.expires_at > now_ms);
        self.clamp_focus();
        nc != self.cards.len() || nt != self.toasts.len()
    }
}

/// One virtual monitor in the work layout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorSpec {
    /// Which captured desktop (0 = primary).
    pub source: u32,
    /// Horizontal centre, degrees (0 = straight ahead, + right).
    pub yaw_deg: f32,
    /// Angular width, degrees.
    pub width_deg: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkLayout {
    pub monitors: Vec<MonitorSpec>,
    /// Small left/right disparity (pixels) for subtle depth of the overlay.
    pub overlay_disparity_px: i16,
}

pub const MAX_MONITORS: usize = 3;
pub const MAX_SPAN_DEG: f32 = 35.0;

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
}

impl WorkLayout {
    pub fn default_for(n: usize) -> WorkLayout {
        let n = n.clamp(1, MAX_MONITORS);
        let width = MAX_SPAN_DEG / n as f32 - 1.0;
        let pitch = MAX_SPAN_DEG / n as f32;
        let monitors = (0..n).map(|i| MonitorSpec { source: i as u32, yaw_deg: (i as f32 - (n as f32 - 1.0) / 2.0) * pitch, width_deg: width }).collect();
        WorkLayout { monitors, overlay_disparity_px: 2 }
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_lifecycle() {
        let mut o = OverlayState::default();
        let a = o.show_card(None, "A".into(), "body".into(), None, None, 0).unwrap();
        let b = o.show_card(None, "B".into(), "b".into(), None, Some(100), 0).unwrap();
        assert_eq!(o.focused().unwrap().id, b);
        o.update_card(&a, CardPatch { body: Some("new".into()), ..Default::default() }, 0).unwrap();
        assert_eq!(o.cards()[0].body, "new");
        assert!(o.focus_next());
        assert_eq!(o.focused().unwrap().id, a);
        o.dismiss_card(&a).unwrap();
        assert_eq!(o.cards().len(), 1);
        assert_eq!(o.dismiss_card("zzz"), Err(OverlayError::NoCard("zzz".into())));
    }

    #[test]
    fn same_id_replaces_in_place_and_limits_enforced() {
        let mut o = OverlayState::default();
        o.show_card(Some("x".into()), "1".into(), "".into(), None, None, 0).unwrap();
        o.show_card(Some("x".into()), "2".into(), "".into(), None, None, 0).unwrap();
        assert_eq!(o.cards().len(), 1);
        assert_eq!(o.cards()[0].title, "2");
        assert_eq!(o.show_card(None, "t".repeat(MAX_TITLE + 1), "".into(), None, None, 0), Err(OverlayError::Title));
        assert_eq!(o.show_card(None, "".into(), "b".repeat(MAX_BODY + 1), None, None, 0), Err(OverlayError::Body));
        for i in 0..MAX_CARDS - 1 {
            o.show_card(None, format!("{i}"), "".into(), None, None, 0).unwrap();
        }
        assert_eq!(o.show_card(None, "z".into(), "".into(), None, None, 0), Err(OverlayError::Full));
    }

    #[test]
    fn ttl_expiry_for_cards_and_toasts() {
        let mut o = OverlayState::default();
        o.show_card(None, "t".into(), "".into(), None, Some(100), 1000).unwrap();
        o.show_card(None, "keep".into(), "".into(), None, None, 1000).unwrap();
        o.notify("hi".into(), 50, 1000);
        assert!(!o.expire(1049));
        assert!(o.expire(1060));
        assert_eq!(o.toasts().count(), 0);
        assert_eq!(o.cards().len(), 2);
        assert!(o.expire(1100));
        assert_eq!(o.cards().len(), 1);
        assert_eq!(o.cards()[0].title, "keep");
    }

    #[test]
    fn toast_queue_is_bounded() {
        let mut o = OverlayState::default();
        for i in 0..10 {
            o.notify(format!("{i}"), 1000, 0);
        }
        assert_eq!(o.toasts().count(), MAX_TOASTS);
        assert_eq!(o.toasts().next().unwrap().text, "6");
    }

    #[test]
    fn dismiss_focused_moves_focus_safely() {
        let mut o = OverlayState::default();
        o.show_card(None, "a".into(), "".into(), None, None, 0).unwrap();
        o.show_card(None, "b".into(), "".into(), None, None, 0).unwrap();
        assert!(o.dismiss_focused().is_some());
        assert_eq!(o.focused().unwrap().title, "a");
        assert!(o.dismiss_focused().is_some());
        assert!(o.dismiss_focused().is_none());
        assert!(!o.focus_next());
    }

    #[test]
    fn default_layouts_are_valid_and_within_35_degrees() {
        for n in 1..=3 {
            let l = WorkLayout::default_for(n);
            assert_eq!(l.monitors.len(), n);
            l.validate().unwrap();
        }
    }

    #[test]
    fn layout_validation() {
        let mut l = WorkLayout::default_for(3);
        l.monitors[2].yaw_deg = 40.0;
        assert!(matches!(l.validate(), Err(LayoutError::Span(_))));
        assert_eq!(WorkLayout { monitors: vec![], overlay_disparity_px: 0 }.validate(), Err(LayoutError::Count));
        let mut l = WorkLayout::default_for(1);
        l.overlay_disparity_px = 20;
        assert_eq!(l.validate(), Err(LayoutError::Disparity));
        let mut l = WorkLayout::default_for(1);
        l.monitors[0].width_deg = 2.0;
        assert_eq!(l.validate(), Err(LayoutError::Width));
    }
}
