//! Rasterise the checked-in polygon logo and boot lettering on the host.
//! No vector parser or outline font is required at early boot.
use std::{fs, path::Path};

pub fn build(root: &Path, output: &Path) {
    let path =
        root.join("../../docs/superpowers/specs/2026-12-06-desktop-mockups/logo/sumi-logo.svg");
    println!("cargo:rerun-if-changed={}", path.display());
    let svg = fs::read_to_string(path).unwrap();
    // Reject edits to the non-polygon primitives until the rasteriser
    // below is updated to match.
    assert!(svg.contains(
        r#"<ellipse cx="42.6" cy="138.8" rx="12.3" ry="7.6" transform="rotate(-39 42.6 138.8)"/>"#
    ));
    assert!(svg.contains(r##"<rect x="166" y="168" width="15" height="15" fill="#B8432E"/>"##));
    let path = svg
        .split_once("<path d=\"M")
        .unwrap()
        .1
        .split_once("Z\"")
        .unwrap()
        .0;
    let mut edges = Vec::new();
    for polygon in path.split("ZM") {
        let mut points = polygon
            .split('L')
            .map(|s| {
                let (x, y) = s.split_once(',').unwrap();
                (x.parse::<f64>().unwrap(), y.parse::<f64>().unwrap())
            })
            .collect::<Vec<_>>();
        points.push(points[0]);
        edges.extend(points.windows(2).map(|p| (p[0], p[1])));
    }
    const SIZE: usize = 110;
    const N: usize = 4;
    let coord = |p: usize| (p as f64 + 0.5) * 200.0 / (SIZE * N) as f64;
    let mut mask = vec![0u8; SIZE * SIZE];
    let (sin, cos) = 39f64.to_radians().sin_cos();
    for row in 0..SIZE * N {
        let y = coord(row);
        let mut crossings = Vec::new();
        for &((a, b), (c, d)) in &edges {
            if (b > y) != (d > y) {
                crossings.push((a + (y - b) * (c - a) / (d - b), if d > b { 1 } else { -1 }));
            }
        }
        // SVG defaults to nonzero winding. Overlapping brush strokes
        // must not erase one another.
        crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut pending = crossings.into_iter().peekable();
        let mut winding = 0;
        for col in 0..SIZE * N {
            let x = coord(col);
            let u = (cos * (x - 42.6) - sin * (y - 138.8)) / 12.3;
            let v = (sin * (x - 42.6) + cos * (y - 138.8)) / 7.6;
            while let Some((_, direction)) = pending.next_if(|p| p.0 < x) {
                winding += direction;
            }
            if u * u + v * v <= 1. || winding != 0 {
                mask[(row / N) * SIZE + col / N] += 1;
            }
        }
    }
    for p in &mut mask {
        *p = (u16::from(*p) * 255 / 16) as u8;
    }
    fs::write(output.join("enso.mask"), mask).unwrap();
    for (name, face, label, px, gap, w, h, base) in [
        ("word", "SemiBold", "SUMI", 26., 10, 128, 32, 25),
        (
            "hint",
            "Regular",
            "Esc shows the boot log",
            13.,
            0,
            170,
            20,
            15,
        ),
    ] {
        let file = root.join(format!("../../assets/fonts/IBMPlexSans-{face}.ttf"));
        println!("cargo:rerun-if-changed={}", file.display());
        let font =
            fontdue::Font::from_bytes(fs::read(file).unwrap(), fontdue::FontSettings::default())
                .unwrap();
        let glyphs = label
            .chars()
            .map(|c| font.rasterize(c, px))
            .collect::<Vec<_>>();
        let width = glyphs
            .iter()
            .map(|(m, _)| m.advance_width.round() as i32 + gap)
            .sum::<i32>()
            - gap;
        let mut pen = (w - width) / 2;
        let mut mask = vec![0u8; (w * h) as usize];
        for (m, bitmap) in glyphs {
            for row in 0..m.height {
                for col in 0..m.width {
                    let x = pen + m.xmin + col as i32;
                    let y = base - m.ymin - m.height as i32 + row as i32;
                    assert!((0..w).contains(&x) && (0..h).contains(&y));
                    mask[(y * w + x) as usize] = bitmap[row * m.width + col];
                }
            }
            pen += m.advance_width.round() as i32 + gap;
        }
        fs::write(output.join(format!("{name}.mask")), mask).unwrap();
    }
}
