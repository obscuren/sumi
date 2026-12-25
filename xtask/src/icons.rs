//! Makes the icon pack of an app from PNG files. An app does not read PNG and makes no picture
//! smaller: `sumi_icons` gives it each icon at the sizes it draws.
//!
//! The only PNG read here is the kind that `resources/icons` has: square, 8 bits each of red,
//! green, blue and alpha, not interlaced. Any other is an error. The CRC of each chunk and the
//! Adler-32 of the pixels are checked, so a file that is read wrongly does not pass.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use sumi_icons::SIZES;
use sumi_kurafs::crc32::crc32;

/// The widest PNG taken. One of this width takes 16 MiB to read.
const WIDEST: usize = 2048;

/// The pack with the icons that the file `list` names: `sumi_icons::Pack` reads it.
///
/// Each line of the list is the name of an icon and its PNG file, or three files, one for each of
/// `SIZES`. A path starts at the folder `root`. Empty lines and those that start with `#` say
/// nothing. A comment cannot follow a pair on its line.
///
/// # Errors
///
/// A line of another form, a name used twice or not possible in a pack, a file that cannot be
/// read, or a picture of another kind or with fewer pixels than its largest size at scale 2. The
/// text names the line or the file.
pub fn pack(root: &Path, list: &Path) -> Result<Vec<u8>, String> {
    let text = std::fs::read_to_string(list).map_err(|e| format!("{}: {e}", list.display()))?;
    let mut names = BTreeSet::new();
    let mut pictures = BTreeMap::new();
    let mut icons = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let at = format!("{}:{}", list.display(), i + 1);
        let (name, files) = match line.split_whitespace().collect::<Vec<_>>()[..] {
            [name, file] => (name, [file; SIZES.len()]),
            [name, small, middle, large] => (name, [small, middle, large]),
            _ => return Err(format!("{at}: not a name and one or three files: {line}")),
        };
        if !sumi_icons::is_name(name) {
            return Err(format!("{at}: {name:?} cannot be the name of an icon"));
        }
        if !names.insert(name) {
            return Err(format!("{at}: {name} is there twice"));
        }
        for (size, file) in SIZES.into_iter().zip(files) {
            let picture = match pictures.entry(file) {
                Entry::Occupied(known) => known.into_mut(),
                Entry::Vacant(new) => new.insert(Picture::open(&root.join(file))?),
            };
            let least = usize::from(size) * 2;
            if picture.edge < least {
                return Err(format!(
                    "{at}: {file} has {0} by {0} pixels; {size} at scale 2 takes {least}",
                    picture.edge
                ));
            }
            for scale in [1, 2] {
                let pixels = picture.smaller(usize::from(size) * usize::from(scale));
                icons.push((name.to_string(), size, scale, pixels));
            }
        }
    }
    Ok(sumi_icons::write(&icons))
}

const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// A square picture, four bytes a pixel: red, green, blue, alpha.
struct Picture {
    edge: usize,
    pixels: Vec<u8>,
}

impl Picture {
    fn open(path: &Path) -> Result<Self, String> {
        std::fs::read(path)
            .map_err(|e| e.to_string())
            .and_then(|png| Self::read(&png))
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    fn read(png: &[u8]) -> Result<Self, String> {
        let mut rest = png.strip_prefix(SIGNATURE).ok_or("not a PNG file")?;
        let mut edge = None;
        let mut data = Vec::new();
        loop {
            let (kind, body);
            (kind, body, rest) = chunk(rest)?;
            match (kind, edge) {
                (b"IHDR", None) => edge = Some(edge_of(body)?),
                (b"IDAT", Some(_)) => data.extend(body),
                (b"IEND", Some(_)) if rest.is_empty() => break,
                // These change what the colours mean.
                (b"iCCP" | b"cICP" | b"gAMA" | b"cHRM", _) => {
                    return Err("has a colour profile; save it as plain sRGB".into());
                }
                // A small first letter: a reader may pass over the chunk.
                ([b'a'..=b'z', ..], Some(_)) => {}
                _ => return Err(format!("chunk {} is not expected", kind.escape_ascii())),
            }
        }
        let edge = edge.ok_or("has no size")?;
        let rows = unzip(&data, edge * (1 + edge * 4))?;
        Ok(Self {
            edge,
            pixels: unfilter(&rows, edge * 4)?,
        })
    }

    /// The picture at `to` pixels, with the colours multiplied by alpha as a pack has them. Each
    /// new pixel is the average of the area it covers. The colours are averaged after they are
    /// multiplied, so a transparent pixel gives no colour, and no edge gets a dark rim.
    fn smaller(&self, to: usize) -> Vec<u8> {
        // First each row alone, then the rows: sums of [alpha, red, green, blue], which grow by
        // the old edge in each of the two steps.
        let parts = parts(self.edge, to);
        let mut rows = Vec::with_capacity(self.edge * to);
        for row in self.pixels.chunks_exact(self.edge * 4) {
            for part in &parts {
                let mut sum = [0u64; 4];
                for &(x, weight) in part {
                    let p = &row[x * 4..x * 4 + 4];
                    let alpha = u64::from(p[3]) * weight;
                    sum[0] += alpha;
                    for (sum, color) in sum[1..].iter_mut().zip(p) {
                        *sum += u64::from(*color) * alpha;
                    }
                }
                rows.push(sum);
            }
        }
        let area = (self.edge * self.edge) as u64;
        let round = |sum: u64, by: u64| ((sum + by / 2) / by) as u8;
        let mut out = Vec::with_capacity(to * to * 4);
        for part in &parts {
            for x in 0..to {
                let mut sum = [0u64; 4];
                for &(y, weight) in part {
                    for (sum, row) in sum.iter_mut().zip(rows[y * to + x]) {
                        *sum += row * weight;
                    }
                }
                let [alpha, colors @ ..] = sum;
                out.extend(colors.map(|c| round(c, area * 255)));
                out.push(round(alpha, area));
            }
        }
        out
    }
}

/// For each of `to` new pixels in a line the old ones it covers, of `from`, and how much of
/// each. An old pixel is `to` wide and a new one `from`, so that all are whole numbers.
fn parts(from: usize, to: usize) -> Vec<Vec<(usize, u64)>> {
    (0..to)
        .map(|new| {
            let (start, end) = (new * from, (new + 1) * from);
            (start / to..end.div_ceil(to))
                .map(|old| {
                    let covered = end.min((old + 1) * to) - start.max(old * to);
                    (old, covered as u64)
                })
                .collect()
        })
        .collect()
}

/// The kind of a chunk, what is in it, and what comes after it.
type Chunk<'a> = (&'a [u8; 4], &'a [u8], &'a [u8]);

/// The first chunk of `png`.
fn chunk(png: &[u8]) -> Result<Chunk<'_>, String> {
    let split = || {
        let (len, rest) = png.split_first_chunk()?;
        let (body, rest) = rest.split_at_checked(u32::from_be_bytes(*len) as usize + 4)?;
        let (sum, rest) = rest.split_first_chunk()?;
        let (kind, data) = body.split_first_chunk()?;
        Some((kind, data, rest, crc32(body) == u32::from_be_bytes(*sum)))
    };
    match split() {
        Some((kind, data, rest, true)) => Ok((kind, data, rest)),
        Some((kind, ..)) => Err(format!(
            "chunk {} has a wrong checksum",
            kind.escape_ascii()
        )),
        None => Err("is cut short".into()),
    }
}

/// The width of a picture from its first chunk, if it is of the one kind that is read.
fn edge_of(head: &[u8]) -> Result<usize, String> {
    let (width, rest) = head.split_first_chunk().ok_or("has no size")?;
    let (height, kind) = rest.split_first_chunk().ok_or("has no size")?;
    let [width, height] = [width, height].map(|n| u32::from_be_bytes(*n) as usize);
    if width != height || !(1..=WIDEST).contains(&width) {
        return Err(format!(
            "{width} by {height} pixels; must be square and at most {WIDEST}"
        ));
    }
    // Depth, colour type, compression, filters, interlacing.
    if kind != [8, 6, 0, 0, 0] {
        return Err("must have 8 bits each of red, green, blue and alpha, not interlaced".into());
    }
    Ok(width)
}

/// Takes back the filter of each row: its first byte says how the others were guessed from those
/// one pixel to the left, above, and above that one.
fn unfilter(rows: &[u8], width: usize) -> Result<Vec<u8>, String> {
    let mut out: Vec<u8> = Vec::with_capacity(rows.len());
    let mut above = vec![0; width];
    for row in rows.chunks_exact(width + 1) {
        let mut line = row[1..].to_vec();
        for x in 0..width {
            let (left, corner) = match x.checked_sub(4) {
                Some(before) => (line[before], above[before]),
                None => (0, 0),
            };
            let guess = match row[0] {
                0 => 0,
                1 => left,
                2 => above[x],
                3 => left.midpoint(above[x]),
                4 => paeth(left, above[x], corner),
                kind => return Err(format!("has a row with the unknown filter {kind}")),
            };
            line[x] = line[x].wrapping_add(guess);
        }
        out.extend(&line);
        above = line;
    }
    Ok(out)
}

/// The one of the three that is nearest to `left + up - corner`.
fn paeth(left: u8, up: u8, corner: u8) -> u8 {
    let [a, b, c] = [left, up, corner].map(i16::from);
    let (to_left, to_up, to_corner) = ((b - c).abs(), (a - c).abs(), (a + b - c - c).abs());
    if to_left <= to_up && to_left <= to_corner {
        left
    } else if to_up <= to_corner {
        up
    } else {
        corner
    }
}

/// The bytes that `data`, a zlib stream (RFC 1950), stands for. There must be `size` of them.
fn unzip(data: &[u8], size: usize) -> Result<Vec<u8>, String> {
    let head = data.first_chunk().ok_or("is cut short")?;
    // Deflate, a window of at most 32 KiB, no dictionary, and the check of these two bytes.
    if head[0] & 15 != 8 || head[0] >> 4 > 7 || head[1] & 0x20 != 0 {
        return Err("is packed in an unknown way".into());
    }
    if u16::from_be_bytes(*head) % 31 != 0 {
        return Err("has a damaged start of its pixels".into());
    }
    let mut bits = Bits { data, at: 16 };
    let mut out = Vec::with_capacity(size);
    inflate(&mut bits, &mut out, size)?;
    if out.len() != size {
        return Err(format!("has {} bytes of pixels, not {size}", out.len()));
    }
    let sum = data.get(bits.at.div_ceil(8)..).unwrap_or_default();
    if sum != adler32(&out).to_be_bytes() {
        return Err("has pixels with a wrong checksum".into());
    }
    Ok(out)
}

fn adler32(data: &[u8]) -> u32 {
    let (a, b) = data.iter().fold((1, 0), |(a, b), byte| {
        let a = (a + u32::from(*byte)) % 65521;
        (a, (b + a) % 65521)
    });
    b << 16 | a
}

/// Reads bits, the lowest of each byte first.
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn bit(&mut self) -> Result<usize, String> {
        let byte = self.data.get(self.at / 8).ok_or("is cut short")?;
        let bit = byte >> (self.at % 8) & 1;
        self.at += 1;
        Ok(bit.into())
    }

    /// A number of `n` bits, the lowest first.
    fn number(&mut self, n: usize) -> Result<usize, String> {
        (0..n).try_fold(0, |number, i| Ok(number | self.bit()? << i))
    }
}

/// A Huffman code (RFC 1951, 3.2.2). The codes of one length are numbers that follow each other,
/// so it is enough to know how many symbols each length has, and the symbols in order.
struct Code {
    count: [usize; 16],
    symbols: Vec<usize>,
}

impl Code {
    /// The code in which symbol `i` has `lengths[i]` bits; 0 means that it is not used.
    fn new(lengths: &[usize]) -> Result<Self, String> {
        let mut count = [0; 16];
        let mut symbols = Vec::new();
        let mut free = 1;
        for (length, count) in count.iter_mut().enumerate().skip(1) {
            let same = (0..lengths.len()).filter(|i| lengths[*i] == length);
            let before = symbols.len();
            symbols.extend(same);
            *count = symbols.len() - before;
            free = (free * 2usize)
                .checked_sub(*count)
                .ok_or("has a code with too many symbols")?;
        }
        Ok(Self { count, symbols })
    }

    fn symbol(&self, bits: &mut Bits<'_>) -> Result<usize, String> {
        let (mut code, mut first, mut index) = (0, 0, 0);
        for count in &self.count[1..] {
            code = code * 2 + bits.bit()?;
            first *= 2;
            if code < first + count {
                return Ok(self.symbols[index + code - first]);
            }
            first += count;
            index += count;
        }
        Err("has a code that stands for nothing".into())
    }
}

/// Unpacks all blocks (RFC 1951) to at most `size` bytes.
fn inflate(bits: &mut Bits<'_>, out: &mut Vec<u8>, size: usize) -> Result<(), String> {
    loop {
        let last = bits.bit()? == 1;
        match bits.number(2)? {
            0 => {
                bits.at = bits.at.next_multiple_of(8);
                let (len, not) = (bits.number(16)?, bits.number(16)?);
                if len != !not & 0xffff {
                    return Err("has a block with a damaged length".into());
                }
                let start = bits.at / 8;
                let block = bits.data.get(start..start + len).ok_or("is cut short")?;
                out.extend(block);
                bits.at += len * 8;
                if out.len() > size {
                    return Err(too_much(size));
                }
            }
            1 => {
                let mut lengths = [8; 288];
                lengths[144..256].fill(9);
                lengths[256..280].fill(7);
                symbols(
                    bits,
                    out,
                    size,
                    &Code::new(&lengths)?,
                    &Code::new(&[5; 30])?,
                )?;
            }
            2 => {
                let (literals, distances) = codes(bits)?;
                symbols(bits, out, size, &literals, &distances)?;
            }
            _ => return Err("has a block of an unknown kind".into()),
        }
        if last {
            return Ok(());
        }
    }
}

fn too_much(size: usize) -> String {
    format!("has more than {size} bytes of pixels")
}

/// The two codes at the start of a block that brings its own (RFC 1951, 3.2.7).
fn codes(bits: &mut Bits<'_>) -> Result<(Code, Code), String> {
    const ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let literals = bits.number(5)? + 257;
    let distances = bits.number(5)? + 1;
    let mut lengths = [0; 19];
    for at in &ORDER[..bits.number(4)? + 4] {
        lengths[*at] = bits.number(3)?;
    }
    let code = Code::new(&lengths)?;
    let mut lengths = Vec::new();
    while lengths.len() < literals + distances {
        let (length, times) = match code.symbol(bits)? {
            16 => {
                let last = *lengths.last().ok_or("repeats a length before the first")?;
                (last, bits.number(2)? + 3)
            }
            17 => (0, bits.number(3)? + 3),
            18 => (0, bits.number(7)? + 11),
            length => (length, 1),
        };
        lengths.extend(std::iter::repeat_n(length, times));
    }
    if lengths.len() > literals + distances {
        return Err("has a code with too many lengths".into());
    }
    let (literals, distances) = lengths.split_at(literals);
    Ok((Code::new(literals)?, Code::new(distances)?))
}

/// One block of symbols: bytes, and pieces to repeat from what is there already.
fn symbols(
    bits: &mut Bits<'_>,
    out: &mut Vec<u8>,
    size: usize,
    literals: &Code,
    distances: &Code,
) -> Result<(), String> {
    loop {
        let len = match literals.symbol(bits)? {
            byte @ 0..256 => {
                out.push(byte as u8);
                0
            }
            256 => return Ok(()),
            // Four symbols for each number of further bits, but the first eight have none.
            short @ 257..265 => short - 254,
            285 => 258,
            long @ 265..285 => {
                let (more, step) = ((long - 261) / 4, (long - 261) % 4);
                ((4 + step) << more) + 3 + bits.number(more)?
            }
            _ => return Err("has a length that does not exist".into()),
        };
        if out.len() + len > size {
            return Err(too_much(size));
        }
        if len == 0 {
            continue;
        }
        // Two symbols for each number of further bits, but the first four have none.
        let distance = match distances.symbol(bits)? {
            near @ 0..4 => near + 1,
            far @ 4..30 => {
                let (more, step) = (far / 2 - 1, far % 2);
                ((2 + step) << more) + 1 + bits.number(more)?
            }
            _ => return Err("has a distance that does not exist".into()),
        };
        let from = out
            .len()
            .checked_sub(distance)
            .ok_or("repeats what was never there")?;
        // One by one, as a piece may repeat what it has just made.
        for at in from..from + len {
            out.push(out[at]);
        }
    }
}

#[cfg(test)]
mod tests;
