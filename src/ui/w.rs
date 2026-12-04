//! Painted widgets in the Huck look. All colors and sizes come from `theme`.

use super::icons;
use super::theme::{alpha, font, th, W};
use egui::text::LayoutJob;
use egui::{
    Align2, Color32, CornerRadius, FontId, Galley, Painter, Pos2, Rect, Response, Sense, Shape,
    Stroke, StrokeKind, TextFormat, Ui, Vec2,
};
use std::sync::Arc;

// ------------------------------------------------------------------ text

pub fn galley(ui: &Ui, text: impl Into<String>, f: FontId, color: Color32) -> Arc<Galley> {
    ui.painter().layout_no_wrap(text.into(), f, color)
}

pub fn galley_wrap(ui: &Ui, text: impl Into<String>, f: FontId, color: Color32, width: f32) -> Arc<Galley> {
    ui.painter().layout(text.into(), f, color, width)
}

/// Single line, cut with an ellipsis at `width`.
pub fn galley_trunc(ui: &Ui, text: impl Into<String>, f: FontId, color: Color32, width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::simple_singleline(text.into(), f, color);
    job.wrap.max_width = width.max(10.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    ui.painter().layout_job(job)
}

/// Letter-spaced uppercase label (group titles, day separators).
pub fn caps(ui: &Ui, text: &str, color: Color32) -> Arc<Galley> {
    let t = th();
    let mut job = LayoutJob::default();
    let mut fmt = TextFormat::simple(font(t.fs_tiny, W::Caps), color);
    fmt.extra_letter_spacing = t.caps_spacing;
    job.append(&text.to_uppercase(), 0.0, fmt);
    ui.painter().layout_job(job)
}

/// "{name} does something": the name in wide extra bold text color, the rest muted.
pub fn name_line(ui: &Ui, tpl: &str, name: &str, size: f32, width: f32) -> Arc<Galley> {
    let t = th();
    let tpl = huck::i18n::fill(tpl, &[]);
    let (pre, post) = tpl.split_once("{name}").unwrap_or((tpl.as_str(), ""));
    let mut job = LayoutJob::default();
    let reg = TextFormat::simple(font(size, W::Regular), t.muted);
    let bold = TextFormat::simple(font(size, W::Name), t.text);
    job.append(pre, 0.0, reg.clone());
    job.append(name, 0.0, bold);
    job.append(post, 0.0, reg);
    // one row, cut with "…": a long name must never run past its box
    job.wrap.max_width = width.max(10.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    ui.painter().layout_job(job)
}

/// Height of a CSS line box for this font size (see `Theme::lh`).
pub fn line_h(size: f32) -> f32 {
    size * th().lh
}

/// Draw `g` vertically centered in a line box of `box_h` starting at `top`.
/// Returns the box height.
pub fn draw_in_line(p: &Painter, x: f32, top: f32, box_h: f32, g: Arc<Galley>) -> f32 {
    let gh = g.size().y;
    draw_galley(p, Pos2::new(x, top + (box_h - gh) / 2.0), g);
    box_h
}

/// Big value left and small note right on one shared baseline, inside the
/// line box `r` (the speed row: "41 MB/s" ... "noch 17 s").
pub fn baseline_pair(p: &Painter, r: Rect, big: Arc<Galley>, small: Option<Arc<Galley>>) {
    // Archivo: the ascent is about 0.81 of a font row (ascent plus descent)
    const ASC: f32 = 0.81;
    let row = |g: &Galley| g.rows.first().map_or(g.size().y, |r| r.size.y);
    let rb = row(&big);
    let base = r.top() + (r.height() - rb) / 2.0 + rb * ASC;
    draw_galley(p, Pos2::new(r.left(), base - rb * ASC), big);
    if let Some(g) = small {
        let (gw, rs) = (g.size().x, row(&g));
        draw_galley(p, Pos2::new(r.right() - gw, base - rs * ASC), g);
    }
}

pub fn draw_galley(p: &Painter, pos: Pos2, g: Arc<Galley>) {
    p.galley(pos, g, Color32::PLACEHOLDER);
}

/// Galley vertically centered on `cy`, left aligned at `x`. Returns its width.
pub fn text_at(ui: &Ui, x: f32, cy: f32, g: Arc<Galley>) -> f32 {
    let w = g.size().x;
    let h = g.size().y;
    draw_galley(ui.painter(), Pos2::new(x, cy - h / 2.0), g);
    w
}

// ------------------------------------------------------------------ icons

/// Lucide glyph centered on `c`.
pub fn icon(p: &Painter, c: Pos2, ch: char, size: f32, color: Color32) {
    // The Lucide font sits slightly high in its line box; nudge to optical center.
    p.text(
        c + Vec2::new(0.0, size * 0.06),
        Align2::CENTER_CENTER,
        ch.to_string(),
        font(size, W::Icon),
        color,
    );
}

/// Lucide glyph rotated around its center (spinner).
pub fn icon_rotated(p: &Painter, c: Pos2, ch: char, size: f32, color: Color32, angle: f32) {
    let g = p.layout_no_wrap(ch.to_string(), font(size, W::Icon), color);
    let half = g.size() / 2.0 - Vec2::new(0.0, size * 0.06);
    let rot = egui::emath::Rot2::from_angle(angle);
    let pos = c - rot * half;
    p.add(egui::epaint::TextShape::new(pos, g, color).with_angle(angle));
}

/// Focus ring for keyboard users.
pub fn focus_ring(p: &Painter, r: Rect, radius: f32) {
    let t = th();
    p.rect_stroke(r.expand(2.0), radius + 2.0, Stroke::new(1.5, alpha(t.accent, 0.8)), StrokeKind::Outside);
}

// ------------------------------------------------------------------ buttons

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Volt fill: send, accept.
    Primary,
    Normal,
    /// Light fill (text color): the safe main choice when the accent would
    /// push towards a risky action ("Ablehnen" for unknown programs).
    Light,
    Danger,
}

pub struct Btn<'a> {
    pub label: &'a str,
    pub icon: Option<char>,
    pub kind: Kind,
    pub h: f32,
    pub width: Option<f32>,
    pub enabled: bool,
}

impl<'a> Btn<'a> {
    pub fn new(label: &'a str) -> Self {
        Self {
            label,
            icon: None,
            kind: Kind::Normal,
            h: th().btn_h,
            width: None,
            enabled: true,
        }
    }
    pub fn icon(mut self, c: char) -> Self {
        self.icon = Some(c);
        self
    }
    pub fn kind(mut self, k: Kind) -> Self {
        self.kind = k;
        self
    }
    pub fn primary(self) -> Self {
        self.kind(Kind::Primary)
    }
    pub fn small(mut self) -> Self {
        self.h = th().btn_sm_h;
        self
    }
    pub fn large(mut self) -> Self {
        self.h = th().btn_lg_h;
        self
    }
    pub fn height(mut self, h: f32) -> Self {
        self.h = h;
        self
    }
    pub fn enabled(mut self, e: bool) -> Self {
        self.enabled = e;
        self
    }

    fn metrics(&self, ui: &Ui) -> (Arc<Galley>, f32, f32, f32) {
        let t = th();
        let small = self.h < t.btn_h;
        let large = self.h > t.btn_h + 2.0;
        let fs = if small { t.fs_small } else if large { t.fs_ui + 0.5 } else { t.fs_ui };
        let pad = if small { 11.0 } else { 14.0 };
        let isz = if small { t.icon_small + 1.0 } else { 15.0 };
        let g = galley(ui, self.label, font(fs, W::Button), Color32::PLACEHOLDER);
        let mut w = g.size().x + 2.0 * pad;
        if self.icon.is_some() {
            w += isz + if self.label.is_empty() { 0.0 } else { 7.0 };
        }
        if self.label.is_empty() {
            w = self.h;
        }
        (g, w, isz, pad)
    }

    pub fn natural_width(&self, ui: &Ui) -> f32 {
        self.width.unwrap_or_else(|| self.metrics(ui).1)
    }

    pub fn show(self, ui: &mut Ui) -> Response {
        let w = self.natural_width(ui);
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, self.h), Sense::click());
        self.paint(ui, rect, &resp);
        if self.enabled {
            resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        } else {
            resp
        }
    }

    pub fn show_at(self, ui: &mut Ui, rect: Rect, id: egui::Id) -> Response {
        let resp = ui.interact(rect, id, Sense::click());
        self.paint(ui, rect, &resp);
        resp
    }

    fn paint(&self, ui: &Ui, rect: Rect, resp: &Response) {
        let t = th();
        let (g, _, isz, _) = self.metrics(ui);
        let hovered = resp.hovered() && self.enabled;
        let pressed = resp.is_pointer_button_down_on() && self.enabled;
        let (mut fill, stroke, fg) = match self.kind {
            Kind::Primary => (t.accent, t.accent, t.on_accent),
            Kind::Normal => (t.s2, t.line, t.text),
            Kind::Light => (t.text, t.text, t.bg),
            Kind::Danger => (t.bad, t.bad, t.on_bad),
        };
        if hovered {
            fill = match self.kind {
                Kind::Primary | Kind::Danger => fill.lerp_to_gamma(Color32::WHITE, 0.16),
                Kind::Light => fill.lerp_to_gamma(Color32::WHITE, 0.5),
                Kind::Normal => t.s3,
            };
        }
        if pressed {
            fill = fill.lerp_to_gamma(t.window, 0.15);
        }
        let fg = if self.enabled { fg } else { alpha(fg, 0.45) };
        let p = ui.painter();
        p.rect(rect, t.r_btn, fill, Stroke::new(1.0, stroke), StrokeKind::Inside);
        let gw = if self.label.is_empty() { 0.0 } else { g.size().x };
        let content = gw + if self.icon.is_some() { isz + if gw > 0.0 { 7.0 } else { 0.0 } } else { 0.0 };
        let mut x = rect.center().x - content / 2.0;
        if let Some(ic) = self.icon {
            icon(p, Pos2::new(x + isz / 2.0, rect.center().y), ic, isz, fg);
            x += isz + 7.0;
        }
        if gw > 0.0 {
            let y = rect.center().y - g.size().y / 2.0;
            p.galley(Pos2::new(x, y), g, fg);
        }
    }
}

/// Square icon tile (sidebar header, history header, request actions).
pub fn tile(ui: &mut Ui, ch: char, size: f32, fill: Color32, fg: Color32, border: bool, tip: &str) -> Response {
    let t = th();
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let hovered = resp.hovered();
    let f = if !hovered {
        fill
    } else if fill == Color32::TRANSPARENT || fill == t.s1 {
        t.s2
    } else if fill == t.s2 {
        t.s3
    } else {
        fill.lerp_to_gamma(Color32::WHITE, 0.16)
    };
    let stroke = if border { Stroke::new(1.0, t.line) } else { Stroke::NONE };
    ui.painter().rect(rect, t.r_btn, f, stroke, StrokeKind::Inside);
    let col = if hovered && fg == t.muted { t.text } else { fg };
    icon(ui.painter(), rect.center(), ch, (size * 0.5).clamp(13.0, t.icon), col);
    let resp = if tip.is_empty() { resp } else { resp.on_hover_text(tip) };
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Accent text link with a leading icon ("Im Ordner zeigen").
pub fn link(ui: &mut Ui, ch: Option<char>, label: &str, color: Color32) -> Response {
    let t = th();
    let g = galley(ui, label, font(t.fs_small, W::Semibold), Color32::PLACEHOLDER);
    let iw = if ch.is_some() { t.icon_small + 5.0 } else { 0.0 };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(iw + g.size().x, 18.0), Sense::click());
    let c = if resp.hovered() { color.lerp_to_gamma(t.text, 0.35) } else { color };
    if let Some(ch) = ch {
        icon(ui.painter(), Pos2::new(rect.left() + t.icon_small / 2.0, rect.center().y), ch, t.icon_small, c);
    }
    ui.painter().galley(Pos2::new(rect.left() + iw, rect.center().y - g.size().y / 2.0), g, c);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

// ------------------------------------------------------------------ avatar

pub fn avatar_color(id: &str) -> Color32 {
    let h = id.bytes().fold(7u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
    th().avatars[(h as usize) % th().avatars.len()]
}

pub fn initial(name: &str) -> String {
    name.chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "?".into())
}

/// Avatar: rounded square (the block from the logo) with the initial;
/// optional online dot sitting on the bottom right corner.
#[allow(clippy::too_many_arguments)]
pub fn avatar(p: &Painter, c: Pos2, size: f32, name: &str, fill: Color32, online: bool, dim: bool, ring: Color32) {
    let t = th();
    let a = if dim { t.offline_alpha } else { 1.0 };
    let r = Rect::from_center_size(c, Vec2::splat(size));
    p.rect_filled(r, t.r_avatar.min(size * 0.32), alpha(fill, a));
    let fs = (size * 0.41).max(9.0);
    p.text(c + Vec2::new(0.0, 0.5), Align2::CENTER_CENTER, initial(name), font(fs, W::Bold), alpha(t.avatar_text, a));
    if online {
        // 11 px dot with a 2.5 px ring, 3 px past the corner
        let dc = Pos2::new(r.right() - 2.5, r.bottom() - 2.5);
        p.circle_filled(dc, 5.5, ring);
        p.circle_filled(dc, 3.0, t.ok);
    }
}

// ------------------------------------------------------------------ misc

/// Progress bar: flat track, volt fill and the tilted block from the logo as
/// its tip (the file leaving the ramp). The tip reaches half its size past
/// the fill end; leave that much room right of `rect`.
pub fn progress(p: &Painter, rect: Rect, frac: f32) {
    let t = th();
    let r = CornerRadius::same(t.r_pbar as u8);
    p.rect_filled(rect, r, t.track);
    let mut f = rect;
    f.set_width(rect.width() * frac.clamp(0.0, 1.0));
    if f.width() > 0.5 {
        p.rect_filled(f, r, t.accent);
    }
    tilted_block(p, Pos2::new(f.right(), rect.center().y), t.pbar_tip, 18f32.to_radians(), t.accent);
}

/// Square with slightly rounded corners, rotated by `angle` around `c`.
pub fn tilted_block(p: &Painter, c: Pos2, side: f32, angle: f32, color: Color32) {
    let half = side / 2.0;
    let rad = (side * 0.14).min(half);
    let rot = egui::emath::Rot2::from_angle(angle);
    let mut pts = Vec::with_capacity(4 * 5);
    // corner centers clockwise from top left, each with a quarter arc
    for (i, (sx, sy)) in [(-1.0f32, -1.0f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].into_iter().enumerate() {
        let cc = Vec2::new(sx * (half - rad), sy * (half - rad));
        let start = 180.0 + 90.0 * i as f32;
        for k in 0..=4 {
            let a = (start + 22.5 * k as f32).to_radians();
            pts.push(c + rot * (cc + Vec2::new(a.cos(), a.sin()) * rad));
        }
    }
    p.add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

pub fn switch(ui: &mut Ui, on: &mut bool, enabled: bool) -> Response {
    let t = th();
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(t.switch_w, t.switch_h), Sense::click());
    if resp.clicked() && enabled {
        *on = !*on;
        resp.mark_changed();
    }
    let k = ui.ctx().animate_bool_with_time(resp.id, *on, 0.12);
    let track = t.track.lerp_to_gamma(t.accent, k);
    let knob = t.muted.lerp_to_gamma(t.on_accent, k);
    let a = if enabled { 1.0 } else { 0.5 };
    ui.painter().rect_filled(rect, CornerRadius::same(255), alpha(track, a));
    let kr = 7.0;
    let x = egui::lerp((rect.left() + 3.0 + kr)..=(rect.right() - 3.0 - kr), k);
    ui.painter().circle_filled(Pos2::new(x, rect.center().y), kr, alpha(knob, a));
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// Dashed rounded rectangle (drop zone).
pub fn dashed_rrect(p: &Painter, rect: Rect, radius: f32, stroke: Stroke) {
    let mut pts = Vec::new();
    let corners = [
        (Pos2::new(rect.right() - radius, rect.top() + radius), -90.0f32),
        (Pos2::new(rect.right() - radius, rect.bottom() - radius), 0.0),
        (Pos2::new(rect.left() + radius, rect.bottom() - radius), 90.0),
        (Pos2::new(rect.left() + radius, rect.top() + radius), 180.0),
    ];
    pts.push(Pos2::new(rect.left() + radius, rect.top()));
    for (c, start) in corners {
        for i in 0..=8 {
            let a = (start + 90.0 * i as f32 / 8.0).to_radians();
            pts.push(c + Vec2::new(a.cos(), a.sin()) * radius);
        }
    }
    pts.push(Pos2::new(rect.left() + radius, rect.top()));
    p.extend(Shape::dashed_line(&pts, stroke, 6.0, 5.0));
}

/// Single-line input in the theme look. Optional password mode with eye toggle.
pub fn input(ui: &mut Ui, text: &mut String, hint: &str, width: f32, secret: Option<&mut bool>, mono: bool) -> Response {
    let tx = huck::i18n::t();
    input_tips(ui, text, hint, width, secret, mono, (tx.show_code, tx.hide_code))
}

/// [`input`] with own tooltips for the eye (show, hide).
pub fn input_tips(
    ui: &mut Ui,
    text: &mut String,
    hint: &str,
    width: f32,
    secret: Option<&mut bool>,
    mono: bool,
    tips: (&str, &str),
) -> Response {
    let t = th();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, t.input_h), Sense::hover());
    let id = ui.next_auto_id();
    let focused = ui.memory(|m| m.has_focus(id));
    ui.painter().rect(
        rect,
        t.r_input,
        t.bg,
        Stroke::new(1.0, if focused { alpha(t.accent, 0.6) } else { t.line }),
        StrokeKind::Inside,
    );
    let eye_w = if secret.is_some() { 34.0 } else { 0.0 };
    let inner = Rect::from_min_max(
        Pos2::new(rect.left() + 12.0, rect.top()),
        Pos2::new(rect.right() - 8.0 - eye_w, rect.bottom()),
    );
    let hidden = secret.as_ref().is_some_and(|s| !**s);
    let f = if mono { font(t.fs_ui, W::Mono) } else { font(t.fs_body - 0.5, W::Regular) };
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::left_to_right(egui::Align::Center)));
    let te = egui::TextEdit::singleline(text)
        .id(id)
        .hint_text(egui::RichText::new(hint).color(alpha(t.muted, 0.8)).font(f.clone()))
        .font(f)
        .text_color(t.text)
        .frame(egui::Frame::NONE)
        .margin(egui::Margin::ZERO)
        .password(hidden)
        .desired_width(inner.width());
    let resp = child.add(te);
    if let Some(reveal) = secret {
        let er = Rect::from_center_size(Pos2::new(rect.right() - 6.0 - 14.0, rect.center().y), Vec2::splat(28.0));
        let eresp = ui.interact(er, id.with("eye"), Sense::click());
        if eresp.hovered() {
            ui.painter().rect_filled(er, t.r_small, t.s2);
        }
        let k = ui.ctx().animate_bool_with_time(id.with("eye-anim"), *reveal, 0.15);
        let col = if eresp.hovered() { t.text } else { t.muted };
        // cross-fade between the two glyphs
        icon(ui.painter(), er.center(), icons::EYE, 15.0, alpha(col, 1.0 - k));
        icon(ui.painter(), er.center(), icons::EYE_OFF, 15.0, alpha(col, k));
        if eresp.has_focus() {
            focus_ring(ui.painter(), er, t.r_small);
        }
        let tip = if *reveal { tips.1 } else { tips.0 };
        let eresp = eresp.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand);
        if eresp.clicked() {
            *reveal = !*reveal;
        }
    }
    resp
}

/// Width of [`segment`] for these options.
pub fn segment_width(ui: &Ui, options: &[&str]) -> f32 {
    let t = th();
    let f = font(t.fs_small, W::Regular);
    options.iter().map(|o| galley(ui, *o, f.clone(), Color32::PLACEHOLDER).size().x + 20.0).sum::<f32>() + 4.0 * (options.len() as f32 - 1.0) + 6.0
}

/// Segmented control (mockup `.seg`): one option active. Every option is a
/// focusable button (Tab, Enter/Space); arrow keys move the choice while one
/// has focus. Returns true when the choice changed.
pub fn segment(ui: &mut Ui, options: &[&str], sel: &mut usize) -> bool {
    let t = th();
    let f = font(t.fs_small, W::Regular);
    let gs: Vec<Arc<Galley>> = options.iter().map(|o| galley(ui, *o, f.clone(), Color32::PLACEHOLDER)).collect();
    let pad = 10.0;
    let gap = 4.0;
    let inner_h = 24.0;
    let w: f32 = gs.iter().map(|g| g.size().x + 2.0 * pad).sum::<f32>() + gap * (gs.len() as f32 - 1.0) + 6.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, inner_h + 6.0), Sense::hover());
    ui.painter().rect(rect, t.r_input, t.bg, Stroke::new(1.0, t.line), StrokeKind::Inside);
    let mut x = rect.left() + 3.0;
    let mut changed = false;
    let k = ui.ctx().animate_value_with_time(ui.id().with(("seg-anim", options.len())), *sel as f32, 0.15);
    // sliding highlight
    let widths: Vec<f32> = gs.iter().map(|g| g.size().x + 2.0 * pad).collect();
    let pos_of = |i: usize| rect.left() + 3.0 + widths[..i].iter().sum::<f32>() + gap * i as f32;
    let lo = (k.floor() as usize).min(widths.len() - 1);
    let hi = (lo + 1).min(widths.len() - 1);
    let fr = k - lo as f32;
    let hx = egui::lerp(pos_of(lo)..=pos_of(hi), fr);
    let hw = egui::lerp(widths[lo]..=widths[hi], fr);
    let hr = Rect::from_min_size(Pos2::new(hx, rect.top() + 3.0), Vec2::new(hw, inner_h));
    ui.painter().rect_filled(hr, 6.0, t.s2);
    for (i, g) in gs.into_iter().enumerate() {
        let r = Rect::from_min_size(Pos2::new(x, rect.top() + 3.0), Vec2::new(widths[i], inner_h));
        let resp = ui.interact(r, ui.id().with(("seg", i, options.len())), Sense::click());
        let on = *sel == i;
        if resp.hovered() && !on {
            ui.painter().rect_filled(r, 6.0, t.hover);
        }
        if resp.has_focus() {
            focus_ring(ui.painter(), r, 6.0);
            let (l, rgt) = ui.input(|inp| (inp.key_pressed(egui::Key::ArrowLeft), inp.key_pressed(egui::Key::ArrowRight)));
            let next = if l && *sel > 0 { Some(*sel - 1) } else if rgt && *sel + 1 < options.len() { Some(*sel + 1) } else { None };
            if let Some(n) = next {
                *sel = n;
                changed = true;
                ui.memory_mut(|m| m.request_focus(ui.id().with(("seg", n, options.len()))));
            }
        }
        let col = if on || resp.hovered() { t.text } else { t.muted };
        let gh = g.size().y;
        let gw = g.size().x;
        ui.painter().galley(Pos2::new(r.center().x - gw / 2.0, r.center().y - gh / 2.0), g, col);
        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && !on {
            *sel = i;
            changed = true;
        }
        x += widths[i] + gap;
    }
    changed
}
