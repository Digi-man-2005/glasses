//! Rasterises the overlay (assistant cards, ticker strips, toasts, the capture indicator and
//! notices) into one alpha layer per frame of change. Text is drawn at 1:1 so it stays sharp;
//! the GPU composites the layer over the monitors (with disparity, burn-in shift and dimming).

use crate::b64;
use crate::geometry::Rect;
use crate::imgdecode::{self, Rgba};
use crate::layer::Layer;
use crate::markdown::{self, Line, Style};
use crate::patterns::{cell_width, draw_text_face, line_height, Face, Rgb, TextMode};
use glassesd::overlay::{Card, CardStyle, Toast};

pub const MARGIN: i32 = 28;
pub const PAD: i32 = 12;
pub const MAX_CARDS_SHOWN: usize = 3;
const BODY_PX: f32 = 14.0;
const TITLE_PX: f32 = 16.0;
const SMALL_PX: f32 = 13.0;

const CARD_BG: Rgb = [22, 26, 34];
const CARD_BORDER: Rgb = [70, 80, 100];
const CARD_BORDER_FOCUS: Rgb = [120, 170, 255];
const TITLE_COL: Rgb = [255, 255, 255];
const BODY_COL: Rgb = [205, 210, 220];
const CODE_COL: Rgb = [160, 230, 170];
const CODE_BG: Rgb = [44, 52, 68];
const BLOCK_BG: Rgb = [12, 14, 20];
const WARN: Rgb = [255, 120, 100];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub body: String,
}

pub struct Scene<'a> {
    pub cards: &'a [Card],
    pub focus: Option<&'a str>,
    pub toasts: &'a [Toast],
    /// What is being captured right now (empty = nothing, no indicator).
    pub capturing: &'a [String],
    pub notice: Option<&'a Notice>,
    /// Thin outline around the focused virtual monitor (only with more than one monitor).
    pub outline: Option<Rect>,
    /// Burn-in dimming is active somewhere: a small, quiet marker in the top-right corner.
    pub dim_indicator: bool,
}

pub fn card_width(w: u32) -> i32 {
    ((w as f32 * 0.28) as i32).clamp(320, 520)
}

fn cols_for(width_px: i32, px: f32) -> usize {
    (width_px / cell_width(px).max(1)).max(8) as usize
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}

struct Measured {
    lines: Vec<Line>,
    image: Option<Rgba>,
    image_note: Option<&'static str>,
    height: i32,
}

fn measure(card: &Card, width: i32) -> Measured {
    let inner = width - 2 * PAD;
    let lines = markdown::layout(&markdown::parse(&card.body), cols_for(inner, BODY_PX));
    let (image, image_note) = match &card.image_b64 {
        None => (None, None),
        Some(b) => match b64::decode(b).map_err(|_| ()).and_then(|bytes| imgdecode::decode(&bytes).map_err(|_| ())) {
            Ok(img) => (Some(imgdecode::fit_within(&img, inner as u32, 160)), None),
            Err(()) => (None, Some("(image could not be decoded)")),
        },
    };
    let mut h = PAD + line_height(TITLE_PX) + 6;
    if let Some(i) = &image {
        h += i.h as i32 + 8;
    }
    if image_note.is_some() {
        h += line_height(SMALL_PX) + 4;
    }
    h += lines.len() as i32 * line_height(BODY_PX) + PAD;
    Measured { lines, image, image_note, height: h }
}

fn draw_lines(layer: &mut Layer, lines: &[Line], x: i32, y: i32, color: Rgb) {
    let cw = cell_width(BODY_PX);
    let lh = line_height(BODY_PX);
    for (i, l) in lines.iter().enumerate() {
        let ly = y + i as i32 * lh;
        if l.code_block {
            layer.fill_rect(Rect { x: x - 4, y: ly, w: (l.cols().max(1) as i32 * cw + 8) as u32, h: lh as u32 }, BLOCK_BG, 230);
        }
        let mut cx = x + l.indent_cols as i32 * cw;
        for r in &l.runs {
            let n = r.text.chars().count() as i32;
            if r.style.code && !l.code_block {
                layer.fill_rect(Rect { x: cx - 1, y: ly + 1, w: (n * cw + 2) as u32, h: (lh - 2) as u32 }, CODE_BG, 255);
            }
            let Style { bold, italic, code } = r.style;
            draw_text_face(layer, cx, ly, BODY_PX, &r.text, if code { CODE_COL } else { color }, TextMode::Aa, Face::from_flags(bold, italic));
            cx += n * cw;
        }
    }
}

fn draw_card(layer: &mut Layer, card: &Card, m: &Measured, x: i32, y: i32, width: i32, focused: bool) {
    let r = Rect { x, y, w: width as u32, h: m.height as u32 };
    layer.rounded_box(r, 8, CARD_BG, 232, if focused { CARD_BORDER_FOCUS } else { CARD_BORDER }, 255);
    let mut ty = y + PAD;
    let title = truncate(&card.title, cols_for(width - 2 * PAD, TITLE_PX));
    draw_text_face(layer, x + PAD, ty, TITLE_PX, &title, TITLE_COL, TextMode::Aa, Face::Bold);
    ty += line_height(TITLE_PX) + 6;
    if let Some(img) = &m.image {
        layer.draw_rgba(x + PAD, ty, img.w, img.h, &img.rgba);
        ty += img.h as i32 + 8;
    }
    if let Some(note) = m.image_note {
        draw_text_face(layer, x + PAD, ty, SMALL_PX, note, WARN, TextMode::Aa, Face::Oblique);
        ty += line_height(SMALL_PX) + 4;
    }
    draw_lines(layer, &m.lines, x + PAD, ty, BODY_COL);
}

/// Everything visible, in one transparent layer sized like an eye panel.
pub fn render(scene: &Scene, w: u32, h: u32) -> Layer {
    let mut layer = Layer::transparent(w, h);
    let cw = card_width(w);

    if let Some(o) = scene.outline {
        let r = Rect { x: o.x - 3, y: o.y - 3, w: o.w + 6, h: o.h + 6 };
        layer.rounded_box(Rect { x: r.x, y: r.y, w: r.w, h: 2 }, 0, [90, 140, 220], 170, [90, 140, 220], 170);
        layer.fill_rect(Rect { x: r.x, y: r.y + r.h as i32 - 2, w: r.w, h: 2 }, [90, 140, 220], 170);
        layer.fill_rect(Rect { x: r.x, y: r.y, w: 2, h: r.h }, [90, 140, 220], 170);
        layer.fill_rect(Rect { x: r.x + r.w as i32 - 2, y: r.y, w: 2, h: r.h }, [90, 140, 220], 170);
    }

    // burn-in marker (top-right, deliberately quiet): a half-filled disc while any dimming is active
    if scene.dim_indicator {
        let (cx, cy, rad) = (w as i32 - MARGIN - 8, MARGIN + 2, 6i32);
        for dy in -rad..=rad {
            for dx in -rad..=rad {
                let d2 = dx * dx + dy * dy;
                if d2 <= rad * rad {
                    let ring = d2 >= (rad - 1) * (rad - 1);
                    if ring || dx < 0 {
                        layer.over(cx + dx, cy + dy, [170, 175, 190], 110);
                    }
                }
            }
        }
    }

    // capture indicator (top-left): always visible while anything is being captured
    if !scene.capturing.is_empty() {
        let label = format!("CAPTURING  {}", scene.capturing.join("  "));
        let label = truncate(&label, cols_for(w as i32 / 2, SMALL_PX));
        let tw = label.chars().count() as i32 * cell_width(SMALL_PX);
        let r = Rect { x: MARGIN, y: MARGIN - 6, w: (tw + 2 * PAD + 16) as u32, h: (line_height(SMALL_PX) + 12) as u32 };
        layer.rounded_box(r, 6, [20, 10, 10], 225, [200, 60, 50], 255);
        // red dot
        for dy in -4i32..=4 {
            for dx in -4i32..=4 {
                if dx * dx + dy * dy <= 16 {
                    layer.over(r.x + PAD + 4 + dx, r.y + r.h as i32 / 2 + dy, [255, 70, 60], 255);
                }
            }
        }
        draw_text_face(&mut layer, r.x + PAD + 16, r.y + 6, SMALL_PX, &label, [255, 200, 195], TextMode::Aa, Face::Bold);
    }

    // cards: newest on top, at the right edge below the indicator band
    let (strips, cards): (Vec<&Card>, Vec<&Card>) = scene.cards.iter().partition(|c| c.style == CardStyle::Strip);
    let mut y = 64;
    let shown: Vec<&Card> = cards.iter().rev().take(MAX_CARDS_SHOWN).copied().collect();
    for c in &shown {
        let m = measure(c, cw);
        draw_card(&mut layer, c, &m, w as i32 - MARGIN - cw, y, cw, scene.focus == Some(c.id.as_str()));
        y += m.height + 12;
    }
    if cards.len() > shown.len() {
        let t = format!("+{} more", cards.len() - shown.len());
        draw_text_face(&mut layer, w as i32 - MARGIN - cw + PAD, y, SMALL_PX, &t, [170, 175, 190], TextMode::Aa, Face::Oblique);
    }

    // strips (tickers) along the lower edge, stacked upward
    let mut bottom = h as i32 - MARGIN;
    for c in strips.iter().rev() {
        let sh = line_height(TITLE_PX) + 14;
        let r = Rect { x: MARGIN, y: bottom - sh, w: (w as i32 - 2 * MARGIN) as u32, h: sh as u32 };
        layer.fill_rect(r, [10, 12, 16], 215);
        let text = truncate(&c.body.replace('\n', " "), cols_for(r.w as i32 - 2 * PAD, TITLE_PX));
        draw_text_face(&mut layer, r.x + PAD, r.y + 7, TITLE_PX, &text, [230, 235, 245], TextMode::Aa, Face::Regular);
        bottom -= sh + 6;
    }

    // toasts: bottom centre above the strips
    for t in scene.toasts.iter().rev() {
        let max_cols = cols_for((w as f32 * 0.6) as i32 - 2 * PAD, BODY_PX);
        let lines = markdown::layout(&markdown::parse(&t.text), max_cols);
        let lines: Vec<Line> = lines.into_iter().take(2).collect();
        let tw = lines.iter().map(|l| l.cols()).max().unwrap_or(1) as i32 * cell_width(BODY_PX);
        let th = lines.len().max(1) as i32 * line_height(BODY_PX);
        let r = Rect { x: (w as i32 - tw - 2 * PAD) / 2, y: bottom - th - 2 * PAD, w: (tw + 2 * PAD) as u32, h: (th + 2 * PAD) as u32 };
        layer.rounded_box(r, 8, [28, 32, 42], 238, CARD_BORDER, 255);
        draw_lines(&mut layer, &lines, r.x + PAD, r.y + PAD, [235, 238, 245]);
        bottom = r.y - 8;
    }

    // notice (e.g. a missing permission): centred near the top, impossible to miss
    if let Some(n) = scene.notice {
        let nw = (w as i32 * 6 / 10).min(900);
        let card = Card { id: "notice".into(), style: CardStyle::Card, title: n.title.clone(), body: n.body.clone(), image_b64: None, ttl_ms: None, expires_at: None };
        let m = measure(&card, nw);
        let r = Rect { x: (w as i32 - nw) / 2, y: h as i32 / 6, w: nw as u32, h: m.height as u32 };
        layer.rounded_box(r, 8, [40, 16, 14], 245, WARN, 255);
        draw_text_face(&mut layer, r.x + PAD, r.y + PAD, TITLE_PX, &truncate(&n.title, cols_for(nw - 2 * PAD, TITLE_PX)), [255, 220, 215], TextMode::Aa, Face::Bold);
        draw_lines(&mut layer, &m.lines, r.x + PAD, r.y + PAD + line_height(TITLE_PX) + 6, [245, 225, 220]);
    }
    layer
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: u32 = 1280;
    const H: u32 = 720;

    fn card(id: &str, title: &str, body: &str) -> Card {
        Card { id: id.into(), style: CardStyle::Card, title: title.into(), body: body.into(), image_b64: None, ttl_ms: None, expires_at: None }
    }

    fn toast(t: &str) -> Toast {
        Toast { id: "t".into(), text: t.into(), expires_at: 0 }
    }

    fn scene<'a>(cards: &'a [Card], toasts: &'a [Toast], capturing: &'a [String]) -> Scene<'a> {
        Scene { cards, focus: None, toasts, capturing, notice: None, outline: None, dim_indicator: false }
    }

    fn lit_in(l: &Layer, r: Rect) -> usize {
        let mut n = 0;
        for y in r.y.max(0)..(r.y + r.h as i32).min(l.h as i32) {
            for x in r.x.max(0)..(r.x + r.w as i32).min(l.w as i32) {
                n += (l.get(x as u32, y as u32)[3] > 0) as usize;
            }
        }
        n
    }

    #[test]
    fn empty_scene_is_fully_transparent() {
        assert!(render(&scene(&[], &[], &[]), W, H).is_empty());
    }

    #[test]
    fn a_card_sits_top_right_and_nothing_else_is_drawn() {
        let cards = [card("a", "Answer", "The result is **42**.")];
        let l = render(&scene(&cards, &[], &[]), W, H);
        let cw = card_width(W);
        let right = Rect { x: W as i32 - MARGIN - cw, y: 64, w: cw as u32, h: 200 };
        assert!(lit_in(&l, right) > 5000, "card background covers its area");
        assert_eq!(lit_in(&l, Rect { x: 0, y: 0, w: (W as i32 - MARGIN - cw - 4) as u32, h: H }), 0, "left of the card stays transparent (monitors show through)");
        assert_eq!(lit_in(&l, Rect { x: 0, y: 300, w: W, h: (H as i32 - 300) as u32 }), 0, "below the card is clear");
    }

    #[test]
    fn taller_bodies_make_taller_cards() {
        let short = [card("a", "t", "one line")];
        let long = [card("a", "t", &"word ".repeat(120))];
        let bottom = |l: &Layer| (0..l.h).rev().find(|&y| (0..l.w).any(|x| l.get(x, y)[3] > 0)).unwrap();
        assert!(bottom(&render(&scene(&long, &[], &[]), W, H)) > bottom(&render(&scene(&short, &[], &[]), W, H)) + 60);
    }

    #[test]
    fn focus_changes_the_border_colour() {
        let cards = [card("a", "t", "x")];
        let plain = render(&Scene { focus: None, ..scene(&cards, &[], &[]) }, W, H);
        let focused = render(&Scene { focus: Some("a"), ..scene(&cards, &[], &[]) }, W, H);
        let x = (W as i32 - MARGIN - card_width(W) / 2) as u32;
        assert!(plain.get(x, 64) != focused.get(x, 64), "top border row differs when focused");
    }

    #[test]
    fn bold_italic_and_code_render_differently_from_plain() {
        let draw = |body: &str| render(&scene(&[card("a", "t", body)], &[], &[]), W, H);
        let plain = draw("hello world");
        assert!(plain != draw("**hello** world"));
        assert!(plain != draw("*hello* world"));
        assert!(plain != draw("`hello` world"));
        assert!(draw("**hello**") != draw("*hello*"));
    }

    #[test]
    fn lists_render_bullets_and_indent() {
        let a = render(&scene(&[card("a", "t", "- one\n- two")], &[], &[]), W, H);
        let b = render(&scene(&[card("a", "t", "one two")], &[], &[]), W, H);
        assert!(a != b);
    }

    #[test]
    fn only_three_cards_show_with_a_more_counter() {
        let cards: Vec<Card> = (0..5).map(|i| card(&format!("c{i}"), "t", "body")).collect();
        let l3 = render(&scene(&cards[..3], &[], &[]), W, H);
        let l5 = render(&scene(&cards, &[], &[]), W, H);
        let bottom = |l: &Layer| (0..l.h).rev().find(|&y| (0..l.w).any(|x| l.get(x, y)[3] > 0)).unwrap();
        assert!(bottom(&l5) > bottom(&l3), "the '+2 more' line sits below the third card");
        assert!(bottom(&l5) < bottom(&l3) + 40, "but only three card bodies are drawn");
    }

    #[test]
    fn capture_indicator_shows_only_while_capturing() {
        let none = render(&scene(&[], &[], &[]), W, H);
        let on = render(&scene(&[], &[], &["display:0".to_string(), "window:Mail".to_string()]), W, H);
        let corner = Rect { x: 0, y: 0, w: 600, h: 80 };
        assert_eq!(lit_in(&none, corner), 0);
        assert!(lit_in(&on, corner) > 1500, "indicator visible top-left");
        // red dot colour is present
        let mut red = 0;
        for y in 0..80 {
            for x in 0..200 {
                let p = on.get(x, y);
                red += (p[0] > 200 && p[1] < 120 && p[3] == 255) as i32;
            }
        }
        assert!(red > 30, "the red dot is drawn");
    }

    #[test]
    fn toasts_sit_at_the_bottom_centre_and_strips_at_the_bottom() {
        let toasts = [toast("Build finished")];
        let l = render(&scene(&[], &toasts, &[]), W, H);
        let centre = Rect { x: W as i32 / 2 - 160, y: H as i32 - 140, w: 320, h: 140 };
        assert!(lit_in(&l, centre) > 500);
        assert_eq!(lit_in(&l, Rect { x: 0, y: 0, w: W, h: H / 2 }), 0, "nothing in the upper half");
        let strip = Card { style: CardStyle::Strip, ..card("tick", "", "AAPL 191.20 ▲  MSFT 402.10 ▼") };
        let s = render(&scene(&[strip], &[], &[]), W, H);
        assert!(lit_in(&s, Rect { x: 0, y: H as i32 - 70, w: W, h: 70 }) > 8000, "strip is a full-width bar along the lower edge");
        assert_eq!(lit_in(&s, Rect { x: 0, y: 0, w: W, h: H / 2 }), 0);
        // a strip with no title is a single line: far shorter than a card
        let c = render(&scene(&[card("a", "t", "x")], &[], &[]), W, H);
        let bottom = |l: &Layer| (0..l.h).find(|&y| (0..l.w).any(|x| l.get(x, y)[3] > 0)).unwrap();
        assert!(bottom(&s) > H / 2 && bottom(&c) < 100);
    }

    #[test]
    fn notice_is_centred_and_visible() {
        let n = Notice { title: "Screen Recording permission needed".into(), body: "Enable it in **System Settings**.".into() };
        let l = render(&Scene { notice: Some(&n), ..scene(&[], &[], &[]) }, W, H);
        assert!(lit_in(&l, Rect { x: W as i32 / 4, y: H as i32 / 6, w: W / 2, h: 100 }) > 6000);
    }

    #[test]
    fn images_png_and_jpeg_are_shown_and_bad_images_degrade_gracefully() {
        fn b64enc(b: &[u8]) -> String {
            const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let mut s = String::new();
            for c in b.chunks(3) {
                let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
                s.push(T[(n >> 18) as usize & 63] as char);
                s.push(T[(n >> 12) as usize & 63] as char);
                s.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
                s.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
            }
            s
        }
        let with = |img: Option<String>| render(&scene(&[Card { image_b64: img, ..card("a", "t", "body") }], &[], &[]), W, H);
        let none = with(None);
        let png = with(Some(b64enc(include_bytes!("../tests/data/sample.png"))));
        let jpg = with(Some(b64enc(include_bytes!("../tests/data/sample.jpg"))));
        let bad = with(Some("not base64 !!".into()));
        let bad2 = with(Some(b64enc(b"GIF89a")));
        let find_red = |l: &Layer| (0..l.h).any(|y| (0..l.w).any(|x| { let p = l.get(x, y); p[0] > 240 && p[1] < 20 && p[2] < 20 && p[3] == 255 }));
        assert!(!find_red(&none));
        assert!(find_red(&png), "PNG pixels (red half) are drawn");
        assert!(find_red(&jpg), "JPEG pixels are drawn");
        assert!(png != none && bad != none && bad2 != none, "bad images show a note instead of crashing");
        assert!(!find_red(&bad));
    }

    #[test]
    fn long_titles_are_truncated_not_overflowed() {
        let cards = [card("a", &"T".repeat(500), "x")];
        let l = render(&scene(&cards, &[], &[]), W, H);
        assert_eq!(lit_in(&l, Rect { x: W as i32 - MARGIN + 2, y: 0, w: 40, h: H }), 0, "nothing past the right margin");
    }

    #[test]
    fn rendering_is_deterministic() {
        let cards = [card("a", "Title", "**bold** `code`\n\n- a\n- b")];
        assert!(render(&scene(&cards, &[], &[]), W, H) == render(&scene(&cards, &[], &[]), W, H));
    }
}
