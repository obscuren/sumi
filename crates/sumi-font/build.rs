//! Rasterises JetBrains Mono at `sumi_style::FONT_MONO_PX` into one compact alpha atlas: printable
//! ASCII, then [`EXTRA`], then U+FFFD (the fallback, always last).
use std::{env, fs, path::PathBuf};
mod splash;

/// Non-ASCII characters in the atlas, in atlas order: the boot log's seal square, the middle dot
/// and the multiplication sign.
const EXTRA: [char; 3] = ['\u{25A0}', '\u{B7}', '\u{D7}'];

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    println!("cargo:rerun-if-changed=splash.rs");
    splash::build(&manifest, &PathBuf::from(env::var("OUT_DIR").unwrap()));
    let ttf = manifest.join("../../assets/fonts/JetBrainsMono-Regular.ttf");
    println!("cargo:rerun-if-changed={}", ttf.display());
    println!("cargo:rerun-if-changed=build.rs");

    let bytes = fs::read(&ttf).expect("read font");
    let font =
        fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).expect("parse font");
    let px = sumi_style::FONT_MONO_PX;
    let lm = font.horizontal_line_metrics(px).expect("line metrics");

    let chars: Vec<char> = (0x20u32..=0x7E)
        .map(|c| char::from_u32(c).unwrap())
        .chain(EXTRA)
        .chain(['\u{FFFD}'])
        .collect();
    for &c in &chars {
        assert!(
            font.lookup_glyph_index(c) != 0,
            "font has no glyph for {c:?}"
        );
    }

    let cell_w = chars
        .iter()
        .map(|&c| font.metrics(c, px).advance_width)
        .fold(0.0f32, f32::max)
        .ceil() as usize;
    let cell_h = (lm.ascent - lm.descent + lm.line_gap).ceil() as usize;
    let baseline = (lm.ascent + lm.line_gap / 2.0).round() as i32;

    let mut atlas = vec![0u8; cell_w * cell_h * chars.len()];
    for (i, &c) in chars.iter().enumerate() {
        let (m, bitmap) = font.rasterize(c, px);
        let cell = &mut atlas[i * cell_w * cell_h..(i + 1) * cell_w * cell_h];
        let top = baseline - m.ymin - m.height as i32;
        for row in 0..m.height {
            for col in 0..m.width {
                let (x, y) = (m.xmin + col as i32, top + row as i32);
                if x >= 0 && (x as usize) < cell_w && y >= 0 && (y as usize) < cell_h {
                    cell[y as usize * cell_w + x as usize] = bitmap[row * m.width + col];
                }
            }
        }
    }

    let mut out = format!(
        "pub const CELL_W: usize = {cell_w};\npub const CELL_H: usize = {cell_h};\nconst GLYPH_COUNT: usize = {};\n/// Non-ASCII glyphs, stored after printable ASCII.\npub const EXTRA: [char; {}] = {EXTRA:?};\nstatic ATLAS: [u8; {}] = [",
        chars.len(),
        EXTRA.len(),
        atlas.len()
    );
    for (i, b) in atlas.iter().enumerate() {
        if i % 32 == 0 {
            out.push('\n');
        }
        out.push_str(&format!("{b},"));
    }
    out.push_str("\n];\n");
    fs::write(
        PathBuf::from(env::var("OUT_DIR").unwrap()).join("glyphs.rs"),
        out,
    )
    .unwrap();
}
