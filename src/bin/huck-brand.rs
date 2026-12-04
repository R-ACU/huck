//! Asset tool (never shipped): rasterizes the brand SVGs from `assets/brand`.
//!
//!   cargo run --bin huck-brand
//!
//! Writes, relative to the project folder:
//! - `assets/icon.ico`: app icon (exe, shortcuts) at 16, 24, 32, 48, 64 and 256 px,
//! - `assets/icon-64.png`: the same tile as PNG (window icon),
//! - `assets/brand/tray-dark-<px>.png`, `assets/brand/tray-light-<px>.png`: the
//!   tray glyph for a dark or light taskbar at every `SM_CXSMICON` size.
//!
//! Everything comes from the same rasterizer the app uses (resvg), so a
//! rerun after an SVG change gives the same bytes on every machine.

use huck::art;
use std::path::{Path, PathBuf};

const ICO_SIZES: [u32; 6] = [16, 24, 32, 48, 64, 256];

fn png(rgba: &[u8], size: u32) -> Vec<u8> {
    use image::ImageEncoder;
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(rgba, size, size, image::ExtendedColorType::Rgba8)
        .expect("png encode");
    out
}

/// ICO with PNG-compressed entries (Windows Vista and later read them at every size).
fn ico(entries: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * entries.len() as u32;
    for (size, data) in entries {
        let dim = if *size >= 256 { 0u8 } else { *size as u8 };
        out.extend_from_slice(&[dim, dim, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for (_, data) in entries {
        out.extend_from_slice(data);
    }
    out
}

fn render(svg: &str, size: u32) -> Vec<u8> {
    art::render(svg, size, size).expect("brand SVG renders")
}

fn write(path: &Path, bytes: &[u8]) {
    std::fs::write(path, bytes).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
    println!("{} ({} bytes)", path.display(), bytes.len());
}

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let assets = root.join("assets");
    let brand = assets.join("brand");

    let entries: Vec<(u32, Vec<u8>)> = ICO_SIZES.iter().map(|&s| (s, png(&render(art::ICON_SVG, s), s))).collect();
    write(&assets.join("icon.ico"), &ico(&entries));
    write(&assets.join("icon-64.png"), &png(&render(art::ICON_SVG, 64), 64));

    for (name, svg) in [("dark", art::GLYPH_DARK_SVG), ("light", art::GLYPH_LIGHT_SVG)] {
        for s in art::TRAY_SIZES {
            write(&brand.join(format!("tray-{name}-{s}.png")), &png(&render(svg, s), s));
        }
    }
}
