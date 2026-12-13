//! 由 assets/logo.svg 生成 PNG 多尺寸与 Windows 图标：
//!   cargo run --example make_icon --features icongen
//! 输出：assets/rboot.ico（16–256 多尺寸，PNG 压缩）、assets/logo_{size}.png、assets/logo.png（512）

use std::fs;
use std::path::Path;

use resvg::{tiny_skia, usvg};

fn render(tree: &usvg::Tree, size: u32) -> Vec<u8> {
    let mut pm = tiny_skia::Pixmap::new(size, size).expect("pixmap");
    let s = size as f32 / tree.size().width();
    resvg::render(tree, tiny_skia::Transform::from_scale(s, s), &mut pm.as_mut());
    pm.encode_png().expect("png")
}

fn main() {
    let svg = fs::read_to_string("assets/logo.svg").expect("assets/logo.svg");
    let mut opt = usvg::Options::default();
    opt.fontdb_mut().load_system_fonts();
    let tree = usvg::Tree::from_str(&svg, &opt).expect("parse svg");

    let sizes = [16u32, 24, 32, 48, 64, 128, 256];
    let mut images: Vec<(u32, Vec<u8>)> = Vec::new();
    for s in sizes {
        let png = render(&tree, s);
        fs::write(format!("assets/logo_{s}.png"), &png).unwrap();
        images.push((s, png));
    }
    fs::write("assets/logo.png", render(&tree, 512)).unwrap();

    // ICO：ICONDIR + ICONDIRENTRY[] + 各 PNG 数据（Vista+ 支持 PNG 压缩图标）
    let mut ico: Vec<u8> = Vec::new();
    ico.extend_from_slice(&0u16.to_le_bytes());
    ico.extend_from_slice(&1u16.to_le_bytes());
    ico.extend_from_slice(&(images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * images.len() as u32;
    for (s, png) in &images {
        ico.push(if *s >= 256 { 0 } else { *s as u8 });
        ico.push(if *s >= 256 { 0 } else { *s as u8 });
        ico.push(0); // 调色板
        ico.push(0);
        ico.extend_from_slice(&1u16.to_le_bytes()); // planes
        ico.extend_from_slice(&32u16.to_le_bytes()); // bpp
        ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for (_, png) in &images {
        ico.extend_from_slice(png);
    }
    fs::write("assets/rboot.ico", &ico).unwrap();
    println!("wrote {} ({} bytes) and PNGs in {}", "assets/rboot.ico", ico.len(), Path::new("assets").display());
}
