//! Brand art: the Huck SVGs (`assets/brand`) and a rasterizer for them. The UI
//! draws logo and wordmark at the exact pixel size of the screen; the tray
//! glyphs and the app icon are rasterized ahead of time by `huck-brand`.

/// Volt tile with ramp and block: app icon, about page.
pub const ICON_SVG: &str = include_str!("../assets/brand/huck-icon.svg");
/// Ramp light, block volt, no tile: title bar and empty states on dark.
pub const MARK_SVG: &str = include_str!("../assets/brand/huck-mark.svg");
/// Tray glyph for a dark taskbar (white ramp, volt block).
pub const GLYPH_DARK_SVG: &str = include_str!("../assets/brand/huck-glyph-dark.svg");
/// Tray glyph for a light taskbar (one dark color).
pub const GLYPH_LIGHT_SVG: &str = include_str!("../assets/brand/huck-glyph-light.svg");
/// "huck" as paths, light on dark.
pub const WORDMARK_SVG: &str = include_str!("../assets/brand/huck-wordmark-dark.svg");

/// Tray glyph sizes: `SM_CXSMICON` at 100 % to 300 % scaling.
pub const TRAY_SIZES: [u32; 8] = [16, 20, 24, 28, 32, 36, 40, 48];

/// Width / height of the SVG's view box.
pub fn aspect(svg: &str) -> f32 {
    tree(svg).map(|t| t.size().width() / t.size().height()).unwrap_or(1.0)
}

fn tree(svg: &str) -> Option<resvg::usvg::Tree> {
    resvg::usvg::Tree::from_str(svg, &resvg::usvg::Options::default()).ok()
}

/// Rasterize into a `width` x `height` RGBA image (straight alpha), scaled to
/// fit and centered. `None` only for a broken SVG.
pub fn render(svg: &str, width: u32, height: u32) -> Option<Vec<u8>> {
    use resvg::tiny_skia::{Pixmap, Transform};
    let t = tree(svg)?;
    let mut pm = Pixmap::new(width.max(1), height.max(1))?;
    let s = t.size();
    let k = (width as f32 / s.width()).min(height as f32 / s.height());
    let dx = (width as f32 - s.width() * k) / 2.0;
    let dy = (height as f32 - s.height() * k) / 2.0;
    resvg::render(&t, Transform::from_row(k, 0.0, 0.0, k, dx, dy), &mut pm.as_mut());
    Some(
        pm.pixels()
            .iter()
            .flat_map(|p| {
                let c = p.demultiply();
                [c.red(), c.green(), c.blue(), c.alpha()]
            })
            .collect(),
    )
}

/// The SVG with every occurrence of one fill color replaced (single-color
/// variants: a muted glyph for quiet empty states).
pub fn recolor(svg: &str, from: &str, to: &str) -> String {
    svg.replace(&format!("fill=\"{from}\""), &format!("fill=\"{to}\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_art_renders() {
        for svg in [ICON_SVG, MARK_SVG, GLYPH_DARK_SVG, GLYPH_LIGHT_SVG, WORDMARK_SVG] {
            let px = render(svg, 32, 32).expect("renders");
            assert_eq!(px.len(), 32 * 32 * 4);
            assert!(px.chunks(4).any(|p| p[3] == 255), "something opaque");
        }
        assert!((aspect(WORDMARK_SVG) - 291.95 / 77.65).abs() < 0.01);
    }
}
