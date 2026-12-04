//! Huck mark, wordmark and app tile as textures, rasterized from the brand
//! SVGs at the exact pixel size of the screen they are drawn on (no scaled
//! bitmaps, sharp at 100 to 300 %). Cached per art and pixel size.

use egui::{Color32, Painter, Pos2, Rect, TextureHandle, TextureOptions, Vec2};
use huck::art;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Art {
    /// Ramp and block on dark, filling its square (title bar): the glyph
    /// geometry in the mark's colors (light ramp, volt block).
    Mark,
    /// "huck" in light paths.
    Wordmark,
    /// Volt tile with ramp and block (app icon, about, updates, welcome).
    Icon,
    /// Mark in one white color, tinted when drawn (quiet empty states).
    MarkMono,
}

impl Art {
    fn svg(self) -> std::borrow::Cow<'static, str> {
        match self {
            Art::Mark => art::recolor(art::GLYPH_DARK_SVG, "#FFFFFF", "#F2F2EC").into(),
            Art::Wordmark => art::WORDMARK_SVG.into(),
            Art::Icon => art::ICON_SVG.into(),
            Art::MarkMono => art::recolor(art::GLYPH_DARK_SVG, "#C6F135", "#FFFFFF").into(),
        }
    }

    /// Width / height.
    pub fn aspect(self) -> f32 {
        match self {
            Art::Wordmark => art::aspect(art::WORDMARK_SVG),
            _ => 1.0,
        }
    }
}

#[derive(Clone, Default)]
struct Cache(Arc<parking_lot::Mutex<HashMap<(Art, u32), TextureHandle>>>);

fn texture(ctx: &egui::Context, a: Art, px_h: u32) -> Option<TextureHandle> {
    let cache = ctx.data_mut(|d| d.get_temp_mut_or_default::<Cache>(egui::Id::new("huck-logo")).clone());
    let mut map = cache.0.lock();
    if let Some(t) = map.get(&(a, px_h)) {
        return Some(t.clone());
    }
    let px_w = (px_h as f32 * a.aspect()).ceil() as u32;
    let rgba = art::render(&a.svg(), px_w, px_h)?;
    let img = egui::ColorImage::from_rgba_unmultiplied([px_w as usize, px_h as usize], &rgba);
    let t = ctx.load_texture(format!("huck-{a:?}-{px_h}"), img, TextureOptions::LINEAR);
    map.insert((a, px_h), t.clone());
    Some(t)
}

/// Width of `a` drawn `h` logical px high.
pub fn width(a: Art, h: f32) -> f32 {
    h * a.aspect()
}

/// Draw `a` with its top left at `min`, `h` logical px high, snapped to whole
/// device pixels. `tint` multiplies (white keeps the colors). Returns the rect.
pub fn paint(p: &Painter, min: Pos2, h: f32, a: Art, tint: Color32) -> Rect {
    let ctx = p.ctx();
    let ppp = ctx.pixels_per_point();
    let px_h = (h * ppp).round().max(1.0) as u32;
    let snap = |v: f32| (v * ppp).round() / ppp;
    let Some(t) = texture(ctx, a, px_h) else {
        return Rect::from_min_size(min, Vec2::ZERO);
    };
    let [w, hh] = t.size();
    let r = Rect::from_min_size(Pos2::new(snap(min.x), snap(min.y)), Vec2::new(w as f32 / ppp, hh as f32 / ppp));
    p.image(t.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), tint);
    r
}

/// [`paint`] centered on `c`.
pub fn paint_centered(p: &Painter, c: Pos2, h: f32, a: Art, tint: Color32) -> Rect {
    let w = width(a, h);
    paint(p, Pos2::new(c.x - w / 2.0, c.y - h / 2.0), h, a, tint)
}
