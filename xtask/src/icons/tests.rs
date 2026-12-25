use super::*;
use std::path::PathBuf;
use sumi_icons::Pack;

fn resources() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../resources/icons")
}

fn files_pack() -> Vec<u8> {
    let root = resources();
    pack(&root, &root.join("files.list")).unwrap()
}

/// The names in Files' list, in the order of the lines.
fn names() -> Vec<String> {
    std::fs::read_to_string(resources().join("files.list"))
        .unwrap()
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.split_whitespace().next().unwrap().to_string())
        .collect()
}

fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let body = [kind, data].concat();
    let sum = crc32(&body);
    [
        &(data.len() as u32).to_be_bytes(),
        &body[..],
        &sum.to_be_bytes(),
    ]
    .concat()
}

/// A zlib stream that only stores `data`.
fn stored(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut blocks = data.chunks(0xffff).peekable();
    while let Some(block) = blocks.next() {
        let len = block.len() as u16;
        out.push(u8::from(blocks.peek().is_none()));
        out.extend(len.to_le_bytes());
        out.extend((!len).to_le_bytes());
        out.extend(block);
    }
    out.extend(adler32(data).to_be_bytes());
    out
}

fn head(edge: u32) -> [u8; 13] {
    let mut head = [0; 13];
    head[..4].copy_from_slice(&edge.to_be_bytes());
    head[4..8].copy_from_slice(&edge.to_be_bytes());
    head[8] = 8;
    head[9] = 6;
    head
}

fn png(head: &[u8; 13], rows: &[u8]) -> Vec<u8> {
    [
        SIGNATURE.to_vec(),
        chunk(b"IHDR", head),
        chunk(b"IDAT", &stored(rows)),
        chunk(b"IEND", &[]),
    ]
    .concat()
}

/// Pixels in which the bytes left, above and above left of a byte all differ.
fn noise(edge: usize) -> Vec<u8> {
    let mut n = 1u32;
    (0..edge * edge * 4)
        .map(|_| {
            n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (n >> 24) as u8
        })
        .collect()
}

/// The rows of a PNG for `pixels`, with the filter `kind(y)` for row `y`.
fn filtered(pixels: &[u8], edge: usize, kind: impl Fn(usize) -> u8) -> Vec<u8> {
    let at = |x: isize, y: isize| {
        if x < 0 || y < 0 {
            0
        } else {
            i32::from(pixels[y as usize * edge * 4 + x as usize])
        }
    };
    let mut out = Vec::new();
    for y in 0..edge as isize {
        let kind = kind(y as usize);
        out.push(kind);
        for x in 0..edge as isize * 4 {
            let (left, up, corner) = (at(x - 4, y), at(x, y - 1), at(x - 4, y - 1));
            let guess = match kind {
                0 => 0,
                1 => left,
                2 => up,
                3 => (left + up) / 2,
                _ => {
                    // As the PNG specification puts it: the nearest to left + up - corner, and of
                    // equally near ones the first.
                    let p = left + up - corner;
                    *[left, up, corner]
                        .iter()
                        .min_by_key(|c| (p - **c).abs())
                        .unwrap()
                }
            };
            out.push((at(x, y) - guess) as u8);
        }
    }
    out
}

fn picture(edge: usize, pixel: impl Fn(usize, usize) -> [u8; 4]) -> Picture {
    let pixels = (0..edge * edge)
        .flat_map(|i| pixel(i % edge, i / edge))
        .collect();
    Picture { edge, pixels }
}

#[test]
fn each_icon_of_the_list_has_all_six_sizes() {
    let file = files_pack();
    let pack = Pack::read(&file).unwrap();
    let names = names();
    assert!(names.len() > 20);
    for name in names {
        for size in SIZES {
            for scale in [1, 2] {
                let pixels = pack.get(&name, size, scale).unwrap();
                assert_eq!(pixels.edge(), u32::from(size) * u32::from(scale));
                assert!(
                    pixels.colors().any(|p| p >> 24 > 250),
                    "{name} at {size}, scale {scale}, is empty"
                );
            }
        }
    }
}

#[test]
fn files_icons_take_less_than_2_mib() {
    let len = files_pack().len();
    assert!(len < 2 << 20, "{len} bytes");
}

/// Kami draws the badge over a whole icon of the same size. It is larger in proportion where the
/// icon is small, as it would not be readable otherwise.
#[test]
fn the_badge_of_a_link_is_in_the_lower_left_corner() {
    let file = files_pack();
    let pack = Pack::read(&file).unwrap();
    for (size, wide) in [(16, 9), (32, 13), (48, 18)] {
        for scale in [1, 2] {
            let badge = pack.get("link", size, scale).unwrap();
            let (edge, wide) = (badge.edge(), wide * u32::from(scale));
            for (at, color) in (0..).zip(badge.colors()) {
                let (x, y) = (at % edge, at / edge);
                let inside = x < wide && y >= edge - wide;
                assert_eq!(color >> 24 != 0, inside, "{x}, {y} at {size}, {scale}");
            }
        }
    }
}

#[test]
fn an_icon_can_have_a_picture_for_each_size() {
    let dir = tempfile::tempdir().unwrap();
    let list = dir.path().join("a.list");
    let mut files = String::new();
    // Each just large enough, with a colour of its own.
    for (size, grey) in SIZES.into_iter().zip([10, 20, 30]) {
        let edge = usize::from(size) * 2;
        let plain = picture(edge, |_, _| [grey, grey, grey, 255]);
        let rows = filtered(&plain.pixels, edge, |_| 0);
        let name = format!("{size}.png");
        std::fs::write(dir.path().join(&name), png(&head(edge as u32), &rows)).unwrap();
        files += &format!(" {name}");
    }
    std::fs::write(&list, format!("home{files}")).unwrap();
    let file = pack(dir.path(), &list).unwrap();
    let pack = Pack::read(&file).unwrap();
    for (size, grey) in SIZES.into_iter().zip([10, 20, 30]) {
        for scale in [1, 2] {
            let color = u32::from_be_bytes([255, grey, grey, grey]);
            let mut colors = pack.get("home", size, scale).unwrap().colors();
            assert!(colors.all(|c| c == color), "{size} at scale {scale}");
        }
    }
}

#[test]
fn the_same_icons_give_the_same_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let root = resources();
    let text = "text documents/text.png\nhome places/home.png\n";
    let list = dir.path().join("a.list");
    std::fs::write(&list, text).unwrap();
    let one = pack(&root, &list).unwrap();
    assert_eq!(pack(&root, &list).unwrap(), one);
    std::fs::write(
        &list,
        "# turned round\n\n home  places/home.png\ntext documents/text.png",
    )
    .unwrap();
    assert_eq!(pack(&root, &list).unwrap(), one);
}

#[test]
fn a_wrong_list_names_its_line_or_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let list = dir.path().join("a.list");
    std::fs::write(dir.path().join("no.png"), b"text").unwrap();
    std::fs::write(
        dir.path().join("small.png"),
        png(&head(95), &filtered(&noise(95), 95, |_| 0)),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("good.png"),
        png(&head(96), &filtered(&noise(96), 96, |_| 0)),
    )
    .unwrap();
    for (line, part) in [
        ("home", "a.list:2: not a name and one or three files"),
        (
            "home good.png more",
            "a.list:2: not a name and one or three files",
        ),
        ("Home good.png", "a.list:2: \"Home\" cannot be"),
        ("home none.png", "none.png: "),
        ("home no.png", "no.png: not a PNG file"),
        ("home small.png", "a.list:2: small.png has 95 by 95"),
        (
            "home good.png small.png small.png",
            "48 at scale 2 takes 96",
        ),
        ("ok good.png", "a.list:2: ok is there twice"),
    ] {
        std::fs::write(&list, format!("ok good.png\n{line}\n")).unwrap();
        let error = pack(dir.path(), &list).unwrap_err();
        assert!(error.contains(part), "{line}: {error}");
    }
    assert!(pack(dir.path(), Path::new("/none.list")).is_err());
}

#[test]
fn a_transparent_edge_keeps_its_colour() {
    // Red up to the middle of a column of new pixels, then black that is not there.
    let red = picture(96, |x, _| {
        if x < 51 {
            [250, 40, 0, 255]
        } else {
            [0, 0, 0, 0]
        }
    });
    for edge in [16, 32, 48] {
        let mut soft = 0;
        for p in red.smaller(edge).as_chunks::<4>().0 {
            let a = u32::from(p[3]);
            if a == 0 {
                assert_eq!(*p, [0; 4]);
                continue;
            }
            soft += usize::from(a < 255);
            for (got, whole) in p[..3].iter().zip([250, 40, 0]) {
                assert!((u32::from(*got) * 255).abs_diff(whole * a) <= 128, "{p:?}");
            }
        }
        // 51 of 96 falls into the middle of a pixel at 16 and 48.
        assert_eq!(soft > 0, edge != 32, "{edge}");
    }
}

#[test]
fn a_new_pixel_is_the_average_of_the_area_it_covers() {
    // 99 to 16: 49 black columns end 0.919 into the eighth pixel.
    let half = picture(99, |x, _| {
        if x < 49 {
            [0, 0, 0, 255]
        } else {
            [255, 255, 255, 255]
        }
    });
    let across: Vec<u8> = half
        .smaller(16)
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| p[0])
        .collect();
    for row in across.as_chunks::<16>().0 {
        assert_eq!(row[..7], [0; 7]);
        assert_eq!(row[7], 21);
        assert_eq!(row[8..], [255; 8]);
    }
    // The same from top to bottom, which is another loop.
    let half = picture(99, |_, y| if y < 49 { [0, 0, 0, 255] } else { [255; 4] });
    let down: Vec<u8> = half
        .smaller(16)
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| p[0])
        .collect();
    assert_eq!([down[6 * 16], down[7 * 16], down[8 * 16]], [0, 21, 255]);
}

#[test]
fn a_colour_is_never_more_than_its_alpha() {
    let pixels = noise(131);
    let odd = Picture { edge: 131, pixels };
    for p in odd.smaller(96).as_chunks::<4>().0 {
        assert!(p[..3].iter().all(|c| *c <= p[3]), "{p:?}");
    }
}

#[test]
fn every_filter_of_png_is_undone() {
    let pixels = noise(97);
    for kind in 0..5 {
        let read = Picture::read(&png(&head(97), &filtered(&pixels, 97, |_| kind))).unwrap();
        assert!(read.pixels == pixels, "filter {kind}");
    }
    let mixed = png(&head(97), &filtered(&pixels, 97, |y| (y * 3 % 5) as u8));
    assert!(Picture::read(&mixed).unwrap().pixels == pixels);
}

fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

/// Streams made by zlib 1.2, one for each kind of block.
#[test]
fn every_kind_of_block_is_unpacked() {
    let fixed = hex("7801cb4ccecf2bd651c804510a8979290ab9f945a9102e00893e09e7");
    let text = b"icons, icons and more icons";
    assert_eq!(unzip(&fixed, text.len()).unwrap(), text);
    let dynamic = hex(concat!(
        "78dae5cbd10100111003d1882058f4dfed9d3accfb1e008959d5230e8b03f262",
        "0b7a6bb2c3bfcea96d46e3b2102e3c315c9599707be6ff001ee1070e"
    ));
    let squares: Vec<u8> = (0..300u32).map(|i| ((i * i) >> 3) as u8 & 15).collect();
    assert_eq!(unzip(&dynamic, 300).unwrap(), squares);
    let long = noise(200);
    assert!(unzip(&stored(&long), long.len()).unwrap() == long);
}

#[test]
fn a_damaged_stream_is_an_error() {
    let fixed = hex("7801cb4ccecf2bd651c804510a8979290ab9f945a9102e00893e09e7");
    let dynamic = hex(concat!(
        "78dae5cbd10100111003d1882058f4dfed9d3accfb1e008959d5230e8b03f262",
        "0b7a6bb2c3bfcea96d46e3b2102e3c315c9599707be6ff001ee1070e"
    ));
    for (stream, size) in [(fixed, 27), (dynamic, 300), (stored(&[7; 40]), 40)] {
        assert!(unzip(&stream, size).is_ok());
        assert!(unzip(&stream, size - 1).is_err());
        assert!(unzip(&stream, size + 1).is_err());
        assert!(unzip(&[&stream[..], &[0]].concat(), size).is_err());
        for end in 0..stream.len() {
            assert!(unzip(&stream[..end], size).is_err(), "cut at {end}");
        }
        // Adler-32 is weak for so few bytes: of these 23,000 changes it misses a few. In a PNG the
        // CRC of the chunk finds them.
        let whole = unzip(&stream, size).unwrap();
        let mut missed = 0;
        for at in 0..stream.len() {
            for value in 0..=255 {
                let mut changed = stream.clone();
                changed[at] = value;
                missed += usize::from(unzip(&changed, size).is_ok_and(|got| got != whole));
            }
        }
        assert!(missed < 5, "{missed}");
    }
}

/// Made by hand, as zlib writes none of these. Each says what is wrong with it, so that no other
/// check stands in for the one meant.
#[test]
fn a_block_that_contradicts_itself_is_an_error() {
    let error = |stream: &str| unzip(&hex(stream), 40).unwrap_err();
    // A stored block of 1 byte whose second length is not the first turned round.
    assert!(error("7801010100ffff07").contains("damaged length"));
    // Three symbols with codes of 1 bit.
    assert!(error("780105e001040000004010000000").contains("too many symbols"));
    // 276 lengths, where the block has 258.
    assert!(error("780105e081040000000000fcff030000").contains("too many lengths"));
}

/// A stream that would grow without end stops at the size that the picture has.
#[test]
fn a_stream_never_gives_more_than_the_picture_takes() {
    let mut many = vec![0x78, 0x01];
    for _ in 0..1000 {
        many.extend([0, 0xff, 0xff, 0, 0]);
        many.extend([1; 0xffff]);
    }
    assert!(unzip(&many, 100).unwrap_err().contains("more than"));
    // The same with a piece that is repeated: 27 bytes, the last of them so.
    let fixed = hex("7801cb4ccecf2bd651c804510a8979290ab9f945a9102e00893e09e7");
    assert!(unzip(&fixed, 26).unwrap_err().contains("more than"));
}

#[test]
fn another_way_of_packing_is_an_error() {
    // Method 9, a window of 64 KiB, a dictionary: each with the two bytes checked as they must be.
    for first_two in [0x7900u16, 0x8800, 0x7820] {
        let sealed = first_two.next_multiple_of(31);
        assert_eq!(sealed & 0xff20, first_two, "the test is right");
        let mut stream = stored(&[7; 40]);
        stream[..2].copy_from_slice(&sealed.to_be_bytes());
        assert!(unzip(&stream, 40).unwrap_err().contains("unknown way"));
    }
}

#[test]
fn a_wrong_byte_in_a_png_is_an_error() {
    let good = png(&head(5), &filtered(&noise(5), 5, |y| y as u8));
    assert!(Picture::read(&good).is_ok());
    for at in 0..good.len() {
        for flip in [1, 0x20, 0x80, 0xff] {
            let mut bad = good.clone();
            bad[at] ^= flip;
            assert!(Picture::read(&bad).is_err(), "byte {at}");
        }
        assert!(Picture::read(&good[..at]).is_err(), "cut at {at}");
    }
    assert!(Picture::read(&[&good[..], &[0]].concat()).is_err());
}

#[test]
fn another_kind_of_png_is_an_error() {
    let rows = filtered(&noise(8), 8, |_| 0);
    let error = |change: &dyn Fn(&mut [u8; 13])| {
        let mut head = head(8);
        change(&mut head);
        Picture::read(&png(&head, &rows)).err().unwrap()
    };
    assert!(error(&|h| h[8] = 16).contains("8 bits"));
    for color in [0, 2, 3, 4] {
        assert!(error(&|h| h[9] = color).contains("8 bits"));
    }
    assert!(error(&|h| h[12] = 1).contains("8 bits"));
    assert!(error(&|h| h[3] = 9).contains("square"));
    assert!(error(&|h| (h[3], h[7]) = (0, 0)).contains("square"));
    let wide = |h: &mut [u8; 13]| (h[2], h[6]) = (0x10, 0x10);
    assert!(error(&wide).contains("square"));
    let mut rows = filtered(&noise(8), 8, |_| 0);
    rows[33] = 5;
    assert!(Picture::read(&png(&head(8), &rows)).is_err());
}

#[test]
fn chunks_that_change_no_colour_are_passed_over() {
    let rows = stored(&filtered(&noise(8), 8, |_| 2));
    let read = |chunks: &[Vec<u8>]| {
        let mut png = SIGNATURE.to_vec();
        png.extend(chunks.concat());
        Picture::read(&png)
    };
    let (first, end) = (chunk(b"IHDR", &head(8)), chunk(b"IEND", &[]));
    let (one, two) = rows.split_at(20);
    let (one, two) = (chunk(b"IDAT", one), chunk(b"IDAT", two));
    let text = chunk(b"tEXt", b"Title");
    let all = [&first, &text, &one, &two, &text, &end].map(Vec::clone);
    assert!(read(&all).unwrap().pixels == noise(8));
    for (other, part) in [
        (b"iCCP", "colour profile"),
        (b"cICP", "colour profile"),
        (b"gAMA", "colour profile"),
        (b"cHRM", "colour profile"),
        (b"PLTE", "PLTE is not expected"),
        (b"IHDR", "IHDR is not expected"),
    ] {
        let other = chunk(other, &head(8));
        let all = [&first, &other, &one, &two, &end].map(Vec::clone);
        assert!(read(&all).err().unwrap().contains(part), "{part}");
    }
    assert!(read(&[one.clone(), first.clone(), two.clone(), end.clone()]).is_err());
    assert!(read(&[first.clone(), end.clone()]).is_err());
    assert!(read(&[first, one, two]).is_err());
}
