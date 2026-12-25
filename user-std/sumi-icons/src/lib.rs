//! One file with all icons of an app, at every size they are drawn in, so that nothing has to
//! be decoded or made smaller on Sumi. The format is in `docs/reference/files/icon-pack.md`.
//!
//! [`write()`] runs in xtask. [`Pack::read`] runs in an app on a file from disk. It takes no memory
//! of its own, and no content of the file can make it or what it returns panic.
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;

#[cfg(test)]
mod tests;

/// The edge of an icon in logical pixels. A pack has each of them at scale 1 and 2.
pub const SIZES: [u8; 3] = [16, 32, 48];
/// The longest name of an icon, in bytes.
pub const NAME_MAX: usize = 32;

const MAGIC: &[u8; 8] = b"SumiIco1";
/// The magic, the checksum of all that follows it, and the number of entries.
const HEAD: usize = 16;
/// An entry starts with what it is found by: the name filled up with zeros, the size, the scale.
const KEY: usize = NAME_MAX + 2;
/// After the key come two zeros, where the pixels start in the file, and their length.
const ENTRY: usize = KEY + 10;

/// Why a file is not taken.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Bad {
    /// It is no icon pack, or one of another version.
    Format,
    /// It is not as it was written: cut, or changed.
    Changed,
    /// Its table is not one that [`write()`] makes.
    Table,
}

/// A pack that was checked.
#[derive(Clone, Copy, Debug)]
pub struct Pack<'a> {
    file: &'a [u8],
    table: &'a [[u8; ENTRY]],
}

/// The pixels of one icon, for one size and scale.
#[derive(Clone, Copy, Debug)]
pub struct Pixels<'a> {
    edge: u32,
    data: &'a [u8],
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    let word = bytes.get(at..)?.first_chunk()?;
    Some(u32::from_le_bytes(*word))
}

/// Whether an icon can have this name: 1 to [`NAME_MAX`] of `a` to `z`, `0` to `9` and `-`.
pub fn is_name(name: &str) -> bool {
    let good = |b: u8| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-');
    (1..=NAME_MAX).contains(&name.len()) && name.bytes().all(good)
}

/// What an entry is found by. `None` if no pack can have it.
fn key(name: &str, size: u8, scale: u8) -> Option<[u8; KEY]> {
    if !is_name(name) || !SIZES.contains(&size) || !matches!(scale, 1 | 2) {
        return None;
    }
    let mut key = [0; KEY];
    key.get_mut(..NAME_MAX)?
        .get_mut(..name.len())?
        .copy_from_slice(name.as_bytes());
    key[NAME_MAX] = size;
    key[NAME_MAX + 1] = scale;
    Some(key)
}

/// The key of an entry in a file, if it is one that [`key`] makes.
fn key_of(entry: &[u8; ENTRY]) -> Option<&[u8; KEY]> {
    let found = entry.first_chunk::<KEY>()?;
    // A name of the greatest length has no zero after it.
    let name = found[..NAME_MAX].split(|b| *b == 0).next()?;
    let name = std::str::from_utf8(name).ok()?;
    (key(name, found[NAME_MAX], found[NAME_MAX + 1])? == *found).then_some(found)
}

impl<'a> Pack<'a> {
    /// Checks the whole file once: the checksum, then the table. What the pixels look like is
    /// not checked; [`Pixels::colors`] stays within them whatever they are.
    ///
    /// # Errors
    ///
    /// See [`Bad`].
    pub fn read(file: &'a [u8]) -> Result<Pack<'a>, Bad> {
        if file.get(..8) != Some(MAGIC) {
            return Err(Bad::Format);
        }
        let sum = word(file, 8).ok_or(Bad::Changed)?;
        if checksum(file.get(12..).unwrap_or_default()) != sum {
            return Err(Bad::Changed);
        }
        let table = Self::table(file).ok_or(Bad::Table)?;
        Ok(Pack { file, table })
    }

    fn table(file: &'a [u8]) -> Option<&'a [[u8; ENTRY]]> {
        let count = usize::try_from(word(file, 12)?).ok()?;
        let end = count.checked_mul(ENTRY)?.checked_add(HEAD)?;
        let (table, _) = file.get(HEAD..end)?.as_chunks();
        let mut last = None;
        for entry in table {
            let key = key_of(entry)?;
            // In order, so that `get` can halve the table, and none twice.
            if last >= Some(key) || entry.get(KEY..KEY + 2)? != [0, 0] {
                return None;
            }
            last = Some(key);
            if range(entry)?.start < end {
                return None;
            }
            file.get(range(entry)?)?;
        }
        Some(table)
    }

    /// The icon `name` at `size` logical pixels on a display of `scale`.
    pub fn get(&self, name: &str, size: u8, scale: u8) -> Option<Pixels<'a>> {
        let key = key(name, size, scale)?;
        let at = self
            .table
            .binary_search_by(|entry| entry[..KEY].cmp(&key))
            .ok()?;
        Some(Pixels {
            edge: u32::from(size) * u32::from(scale),
            data: self.file.get(range(self.table.get(at)?)?)?,
        })
    }
}

/// Where in the file the pixels of an entry are.
fn range(entry: &[u8; ENTRY]) -> Option<Range<usize>> {
    let start = usize::try_from(word(entry, KEY + 2)?).ok()?;
    let len = usize::try_from(word(entry, KEY + 6)?).ok()?;
    Some(start..start.checked_add(len)?)
}

impl<'a> Pixels<'a> {
    /// Physical pixels on each side.
    pub fn edge(&self) -> u32 {
        self.edge
    }

    /// All `edge` times `edge` pixels, row by row from the top left, as `sumi_gfx` draws them
    /// (`Format::Alpha`): `0xAARRGGBB`, with the colours already multiplied by alpha.
    pub fn colors(&self) -> Colors<'a> {
        Colors {
            data: self.data.iter(),
            left: (self.edge * self.edge) as usize,
            run: 0,
            pixel: START,
            seen: [[0; 4]; 64],
        }
    }
}

/// Red, green, blue and alpha, with the colours already multiplied by alpha.
type Pixel = [u8; 4];

// The pixels are kept in the chunks of QOI 1.0 (qoiformat.org), without its header and its end
// mark. It loses nothing, takes a third of the room, and is read in one short loop.

/// The pixel before the first.
const START: Pixel = [0, 0, 0, 255];
const DIFF: u8 = 0x40;
const LUMA: u8 = 0x80;
const RUN: u8 = 0xc0;
const RGB: u8 = 0xfe;
const RGBA: u8 = 0xff;
const RUN_MAX: u8 = 62;

/// Where a pixel is remembered, so that it can be named again.
fn slot([r, g, b, a]: Pixel) -> u8 {
    let sum = u32::from(r) * 3 + u32::from(g) * 5 + u32::from(b) * 7 + u32::from(a) * 11;
    (sum % 64) as u8
}

/// The pixels of an icon, one by one. Made by [`Pixels::colors`].
#[derive(Clone, Debug)]
pub struct Colors<'a> {
    data: std::slice::Iter<'a, u8>,
    left: usize,
    run: u8,
    pixel: Pixel,
    seen: [Pixel; 64],
}

impl Colors<'_> {
    fn byte(&mut self) -> Option<u8> {
        self.data.next().copied()
    }

    /// The pixel that the next chunk gives, or `None` where the data ends.
    fn chunk(&mut self) -> Option<Pixel> {
        let [r, g, b, a] = self.pixel;
        let first = self.byte()?;
        let low = first & 0x3f;
        Some(match first {
            RGBA => [self.byte()?, self.byte()?, self.byte()?, self.byte()?],
            RGB => [self.byte()?, self.byte()?, self.byte()?, a],
            RUN.. => {
                self.run = low;
                self.pixel
            }
            LUMA.. => {
                let second = self.byte()?;
                let green = low.wrapping_sub(32);
                let other = green.wrapping_sub(8);
                [
                    r.wrapping_add(other).wrapping_add(second >> 4),
                    g.wrapping_add(green),
                    b.wrapping_add(other).wrapping_add(second & 15),
                    a,
                ]
            }
            DIFF.. => {
                let step = |shift: u8| ((low >> shift) & 3).wrapping_sub(2);
                [
                    r.wrapping_add(step(4)),
                    g.wrapping_add(step(2)),
                    b.wrapping_add(step(0)),
                    a,
                ]
            }
            _ => *self.seen.get(usize::from(low))?,
        })
    }
}

impl Iterator for Colors<'_> {
    type Item = u32;

    fn next(&mut self) -> Option<u32> {
        self.left = self.left.checked_sub(1)?;
        if self.run > 0 {
            self.run -= 1;
        } else {
            // Data that ends early leaves the rest of the icon transparent.
            self.pixel = self.chunk().unwrap_or_default();
            if let Some(seen) = self.seen.get_mut(usize::from(slot(self.pixel))) {
                *seen = self.pixel;
            }
        }
        let [r, g, b, a] = self.pixel;
        Some(u32::from_be_bytes([a, r, g, b]))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

impl ExactSizeIterator for Colors<'_> {}

/// The chunks for some pixels: always the first kind that fits, so the same pixels give the
/// same bytes.
fn encode(pixels: &[Pixel]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut seen = [Pixel::default(); 64];
    let mut last = START;
    let mut run = 0;
    for &pixel in pixels {
        if pixel == last {
            run += 1;
            if run == RUN_MAX {
                out.push(RUN | (run - 1));
                run = 0;
            }
            continue;
        }
        if run > 0 {
            out.push(RUN | (run - 1));
            run = 0;
        }
        let at = slot(pixel);
        let [r, g, b, a] = pixel;
        let [dr, dg, db] = [0, 1, 2].map(|i| pixel[i].wrapping_sub(last[i]));
        // Each difference as the chunk has it: moved up, so that the smallest is 0.
        let small = [dr, dg, db].map(|d| d.wrapping_add(2));
        let green = dg.wrapping_add(32);
        let [red, blue] = [dr, db].map(|d| d.wrapping_sub(dg).wrapping_add(8));
        if seen[usize::from(at)] == pixel {
            out.push(at);
        } else if a != last[3] {
            out.extend([RGBA, r, g, b, a]);
        } else if small.iter().all(|d| *d < 4) {
            out.push(DIFF | small[0] << 4 | small[1] << 2 | small[2]);
        } else if green < 64 && red < 16 && blue < 16 {
            out.extend([LUMA | green, red << 4 | blue]);
        } else {
            out.extend([RGB, r, g, b]);
        }
        seen[usize::from(at)] = pixel;
        last = pixel;
    }
    if run > 0 {
        out.push(RUN | (run - 1));
    }
    out
}

/// The file for some icons: name, size, scale and pixels. A pixel is four bytes: red, green, blue
/// and alpha, with the colours already multiplied by alpha. The order of the icons changes nothing.
///
/// # Panics
///
/// If a name, size or scale is one that no pack can have, if the number of pixels is not that of
/// the size and scale, or if an icon is there twice. Only a build calls this.
pub fn write(icons: &[(String, u8, u8, Vec<u8>)]) -> Vec<u8> {
    let mut sorted = BTreeMap::new();
    for (name, size, scale, pixels) in icons {
        let what = format!("{name} at {size}, scale {scale}");
        let key = key(name, *size, *scale).unwrap_or_else(|| panic!("no pack can have {what}"));
        let edge = usize::from(*size) * usize::from(*scale);
        let (pixels, rest) = pixels.as_chunks();
        assert!(
            pixels.len() == edge * edge && rest.is_empty(),
            "{what} has not {edge} by {edge} pixels"
        );
        let before = sorted.insert(key, encode(pixels));
        assert!(before.is_none(), "{what} is there twice");
    }
    let small = |n: usize| u32::try_from(n).expect("a pack is smaller than 4 GiB");
    let mut table = small(sorted.len()).to_le_bytes().to_vec();
    let mut data: Vec<u8> = Vec::new();
    let mut kept = HashMap::new();
    for (key, pixels) in &sorted {
        // 16 at scale 2 and 32 at scale 1 are the same pixels.
        let start = *kept.entry(pixels).or_insert_with(|| {
            let start = HEAD + sorted.len() * ENTRY + data.len();
            data.extend(pixels);
            start
        });
        table.extend(key);
        table.extend([0, 0]);
        table.extend(small(start).to_le_bytes());
        table.extend(small(pixels.len()).to_le_bytes());
    }
    table.extend(data);
    let sum = checksum(&table);
    [&MAGIC[..], &sum.to_le_bytes(), &table].concat()
}

/// The CRC-32 of zlib and PNG. It finds what went wrong by accident, not on purpose.
fn checksum(bytes: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut bit = 0;
            while bit < 8 {
                c = (c >> 1) ^ (0xEDB8_8320 * (c & 1));
                bit += 1;
            }
            table[i] = c;
            i += 1;
        }
        table
    };
    !bytes.iter().fold(!0, |c, b| {
        TABLE[usize::from(c.to_le_bytes()[0] ^ b)] ^ (c >> 8)
    })
}
