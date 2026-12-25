use super::*;

/// Pixels with runs, small and large steps, colours that come back and every kind of alpha.
fn picture(edge: usize, seed: u32) -> Vec<u8> {
    let mut n = seed | 1;
    let mut random = move || {
        n ^= n << 13;
        n ^= n >> 17;
        n ^= n << 5;
        n
    };
    let mut pixel = [0u8; 4];
    let mut out = Vec::new();
    while out.len() < edge * edge * 4 {
        let r = random();
        let alpha = pixel[3];
        match r % 6 {
            0 => pixel = [0; 4],
            1 => pixel = [200, 100, 50, 255],
            2 => pixel[..3]
                .iter_mut()
                .for_each(|c| *c = c.wrapping_add((r >> 8) as u8 % 3).min(alpha)),
            3 => pixel[..3]
                .iter_mut()
                .for_each(|c| *c = c.wrapping_add((r >> 8) as u8 % 24).min(alpha)),
            4 => {
                let a = (r >> 24) as u8;
                pixel = [(r >> 16) as u8 % (a | 1), a / 2, a, a];
            }
            _ => {}
        }
        let times = if r % 5 == 0 { (r >> 5) % 200 } else { 1 };
        for _ in 0..times {
            out.extend(pixel);
        }
    }
    out.truncate(edge * edge * 4);
    out
}

fn icons(names: &[&str]) -> Vec<(String, u8, u8, Vec<u8>)> {
    let mut all = Vec::new();
    for (i, name) in names.iter().enumerate() {
        for size in SIZES {
            for scale in [1, 2] {
                let edge = usize::from(size) * usize::from(scale);
                let seed = (i as u32 + 1) * 1000 + edge as u32;
                all.push((name.to_string(), size, scale, picture(edge, seed)));
            }
        }
    }
    all
}

/// The word that a canvas draws, for a pixel as [`write()`] takes it.
fn argb([r, g, b, a]: &[u8; 4]) -> u32 {
    u32::from_be_bytes([*a, *r, *g, *b])
}

fn words(bytes: &[u8]) -> Vec<u32> {
    bytes.as_chunks().0.iter().map(argb).collect()
}

/// Makes the checksum right again, so that a test reaches what is checked after it.
fn seal(file: &mut [u8]) {
    let sum = checksum(&file[12..]);
    file[8..12].copy_from_slice(&sum.to_le_bytes());
}

/// Uses everything a pack offers. Returns the number of icons found.
fn use_all(pack: &Pack<'_>, names: &[&str]) -> usize {
    let mut found = 0;
    for name in names {
        for size in SIZES {
            for scale in [1, 2] {
                if let Some(pixels) = pack.get(name, size, scale) {
                    let edge = u32::from(size) * u32::from(scale);
                    assert_eq!(pixels.edge(), edge);
                    assert_eq!(pixels.colors().count(), (edge * edge) as usize);
                    found += 1;
                }
            }
        }
    }
    found
}

#[test]
fn what_is_written_is_read() {
    let icons = icons(&["folder", "trash-full", "a"]);
    let file = write(&icons);
    let pack = Pack::read(&file).unwrap();
    for (name, size, scale, pixels) in &icons {
        let got = pack.get(name, *size, *scale).unwrap();
        assert_eq!(got.edge(), u32::from(*size) * u32::from(*scale));
        assert!(
            got.colors().eq(words(pixels)),
            "{name} at {size}, scale {scale}"
        );
    }
}

/// An app has its pack from `include_bytes!`: for as long as it runs, and at any address.
#[test]
fn a_pack_may_start_at_any_address_and_its_pixels_live_as_long() {
    let icons = icons(&["folder"]);
    let file = write(&icons);
    for before in 0..4 {
        let moved: &'static [u8] = [&vec![0; before], &file[..]].concat().leak();
        let pixels: Pixels<'static> = {
            let pack = Pack::read(&moved[before..]).unwrap();
            pack.get("folder", 16, 1).unwrap()
        };
        assert!(pixels.colors().eq(words(&icons[0].3)));
    }
}

#[test]
fn an_icon_that_is_not_there_is_none() {
    let file = write(&icons(&["folder", "home"]));
    let pack = Pack::read(&file).unwrap();
    let long = "x".repeat(NAME_MAX + 1);
    for name in ["", "fold", "folder1", "folder\0", "Folder", "g", "z", &long] {
        assert!(pack.get(name, 16, 1).is_none(), "{name:?}");
    }
    for (size, scale) in [(0, 1), (17, 1), (64, 1), (16, 0), (16, 3)] {
        assert!(pack.get("folder", size, scale).is_none());
    }
}

#[test]
fn a_name_may_have_32_bytes() {
    let name = "a".repeat(NAME_MAX);
    let file = write(&icons(&[&name, "b"]));
    assert_eq!(use_all(&Pack::read(&file).unwrap(), &[&name, "b"]), 12);
}

#[test]
fn a_pack_may_be_empty() {
    let file = write(&[]);
    assert_eq!(use_all(&Pack::read(&file).unwrap(), &["folder"]), 0);
}

#[test]
fn the_order_of_the_icons_does_not_matter() {
    let mut icons = icons(&["folder", "home", "a"]);
    let file = write(&icons);
    icons.reverse();
    assert_eq!(write(&icons), file);
}

#[test]
fn equal_pixels_are_kept_once() {
    let one = vec![("a".to_string(), 16, 2, picture(32, 5))];
    let mut two = one.clone();
    two.push(("a".to_string(), 32, 1, picture(32, 5)));
    assert_eq!(write(&two).len(), write(&one).len() + ENTRY);
}

#[test]
fn a_cut_or_changed_pack_is_refused_and_never_read_past_its_end() {
    let names = ["folder", "home"];
    let mut icons = icons(&names);
    icons.retain(|i| i.1 == 16);
    let file = write(&icons);
    for end in 0..file.len() {
        assert!(Pack::read(&file[..end]).is_err(), "cut at {end}");
    }
    let mut longer = file.clone();
    longer.push(0);
    assert_eq!(Pack::read(&longer).unwrap_err(), Bad::Changed);
    for at in 0..file.len() {
        for flip in [1, 0x80, 0xff] {
            let mut changed = file.clone();
            changed[at] ^= flip;
            let bad = if at < 8 { Bad::Format } else { Bad::Changed };
            assert_eq!(Pack::read(&changed).unwrap_err(), bad, "byte {at}");
        }
    }
}

#[test]
fn a_pack_made_to_do_harm_does_none() {
    let names = ["folder", "home"];
    let mut icons = icons(&names);
    icons.retain(|i| i.1 == 16);
    let file = write(&icons);
    let mut refused = 0;
    for at in 8..file.len() {
        for value in [0, 1, 0x7f, 0x80, 0xc0, 0xfd, 0xfe, 0xff] {
            let mut changed = file.clone();
            changed[at] = value;
            seal(&mut changed);
            match Pack::read(&changed) {
                Ok(pack) => _ = use_all(&pack, &names),
                Err(bad) => {
                    assert_eq!(bad, Bad::Table);
                    refused += 1;
                }
            }
        }
    }
    assert!(refused > 0);
    for end in HEAD..file.len() {
        let mut cut = file[..end].to_vec();
        seal(&mut cut);
        assert_eq!(Pack::read(&cut).unwrap_err(), Bad::Table, "cut at {end}");
    }
}

/// Name, size, scale, the two zeros, start and length.
type Row<'a> = (&'a [u8], u8, u8, u16, u32, u32);

/// A pack with a table of the test's choice.
fn table(entries: &[Row<'_>], data: &[u8]) -> Vec<u8> {
    let mut file = MAGIC.to_vec();
    file.extend([0; 4]);
    file.extend((entries.len() as u32).to_le_bytes());
    for (name, size, scale, zero, start, len) in entries {
        let mut field = [0; NAME_MAX];
        field[..name.len()].copy_from_slice(name);
        file.extend(field);
        file.extend([*size, *scale]);
        file.extend(zero.to_le_bytes());
        file.extend(start.to_le_bytes());
        file.extend(len.to_le_bytes());
    }
    file.extend(data);
    seal(&mut file);
    file
}

#[test]
fn a_table_that_is_not_right_is_refused() {
    let start = (HEAD + ENTRY) as u32;
    let read = |entries: &[Row<'_>]| {
        let file = table(entries, &[0xc0; 8]);
        Pack::read(&file).map(|_| ()).map_err(|bad| {
            assert_eq!(bad, Bad::Table);
        })
    };
    assert!(read(&[(b"a", 16, 1, 0, start, 8)]).is_ok());
    assert!(read(&[(b"", 16, 1, 0, start, 8)]).is_err());
    assert!(read(&[(b"a\0b", 16, 1, 0, start, 8)]).is_err());
    assert!(read(&[(b"A", 16, 1, 0, start, 8)]).is_err());
    assert!(read(&[(b"\xff", 16, 1, 0, start, 8)]).is_err());
    assert!(read(&[(b"a", 17, 1, 0, start, 8)]).is_err());
    assert!(read(&[(b"a", 16, 3, 0, start, 8)]).is_err());
    assert!(read(&[(b"a", 16, 1, 1, start, 8)]).is_err());
    assert!(read(&[(b"a", 16, 1, 0, start, 9)]).is_err());
    assert!(read(&[(b"a", 16, 1, 0, start - 1, 8)]).is_err());
    assert!(read(&[(b"a", 16, 1, 0, u32::MAX, u32::MAX)]).is_err());
    let start = start + ENTRY as u32;
    let entry = |name: &'static [u8], size| (name, size, 1, 0, start, 8);
    assert!(read(&[entry(b"a", 16), entry(b"b", 16)]).is_ok());
    assert!(read(&[entry(b"b", 16), entry(b"a", 16)]).is_err());
    assert!(read(&[entry(b"a", 16), entry(b"a", 16)]).is_err());
}

#[test]
fn a_count_without_a_table_is_refused() {
    for count in [1u32, 0x7fff_ffff, u32::MAX] {
        let mut file = table(&[], &[0; 40]);
        file[12..16].copy_from_slice(&count.to_le_bytes());
        seal(&mut file);
        assert_eq!(Pack::read(&file).unwrap_err(), Bad::Table);
    }
}

#[test]
fn pixels_that_end_early_go_on_transparent() {
    let start = (HEAD + ENTRY) as u32;
    let red = [0xff, 255, 0, 0, 255];
    // Each kind of chunk, cut in its middle.
    for rest in [&[][..], &[0xff, 1, 2], &[0xfe, 1], &[0x80]] {
        let data = [&red, rest].concat();
        let file = table(&[(b"a", 16, 1, 0, start, data.len() as u32)], &data);
        let pixels = Pack::read(&file).unwrap().get("a", 16, 1).unwrap();
        let got: Vec<u32> = pixels.colors().collect();
        assert_eq!(got[0], 0xffff_0000);
        assert!(got.len() == 256 && got[1..].iter().all(|p| *p == 0));
    }
}

/// The bytes that the specification of QOI 1.0 gives for each kind of chunk.
#[test]
fn the_chunks_are_those_of_qoi() {
    let mut pixels = vec![[0u8, 0, 0, 255]; 256];
    pixels[1] = [1, 255, 0, 255]; // small steps from the pixel before, also across 0
    pixels[2] = [11, 9, 7, 255]; // 10, 10, 7 more
    pixels[3] = [100, 9, 7, 255];
    pixels[4] = [100, 9, 7, 128];
    pixels[5] = [11, 9, 7, 255];
    for p in &mut pixels[6..256] {
        *p = [11, 9, 7, 255];
    }
    let data = [
        &[0xc0][..],
        &[0x40 | 3 << 4 | 1 << 2 | 2],
        &[0x80 | (10 + 32), 8 << 4 | 5],
        &[0xfe, 100, 9, 7],
        &[0xff, 100, 9, 7, 128],
        &[((11 * 3 + 9 * 5 + 7 * 7 + 255 * 11) % 64) as u8],
        &[0xfd, 0xfd, 0xfd, 0xfd, 0xc1],
    ]
    .concat();
    let file = write(&[("a".to_string(), 16, 1, pixels.concat())]);
    assert_eq!(file[HEAD + ENTRY..], data);
    let pack = Pack::read(&file).unwrap();
    let got = pack.get("a", 16, 1).unwrap().colors();
    assert!(got.eq(words(&pixels.concat())));
}

#[test]
fn the_checksum_is_crc_32() {
    assert_eq!(checksum(b"123456789"), 0xCBF4_3926);
}

#[test]
#[should_panic(expected = "folder")]
fn pixels_of_another_size_are_not_written() {
    write(&[("folder".to_string(), 16, 1, vec![0; 100])]);
}

#[test]
#[should_panic(expected = "Folder")]
fn a_name_that_no_pack_can_have_is_not_written() {
    write(&[("Folder".to_string(), 16, 1, vec![0; 1024])]);
}

#[test]
#[should_panic(expected = "folder")]
fn an_icon_is_not_written_twice() {
    let icon = ("folder".to_string(), 16, 1, vec![0; 1024]);
    write(&[icon.clone(), icon]);
}
