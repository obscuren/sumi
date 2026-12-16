//! Bounded output. Display strings never become lookup keys.
use super::*;
pub const TEXT: usize = 65536;
pub const BINARY: usize = 4096;
pub const DIFF: usize = 1 << 20;
pub const MAX_LINES: usize = 20000;
#[derive(Clone, Debug)]
pub struct Display {
    pub lines: Vec<String>,
    pub complete: bool,
    pub binary: bool,
    pub next: u64,
}
/// Keep a literal backslash distinct from the notation for a control.
pub fn name(s: &str) -> String {
    safe(&s.replace('\\', "\\\\"))
}
pub fn safe(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_control()
            || matches!(c,'\u{ad}'|'\u{61c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}'|'\u{fff9}'..='\u{fffb}')
        {
            out.extend(c.escape_unicode())
        } else {
            out.push(c)
        }
    }
    out
}
pub fn timestamp(t: Option<u64>) -> String {
    let Some(t) = t else {
        return "time unknown".into();
    };
    let tz = std::env::var("TZ")
        .ok()
        .and_then(|s| sumi_tz::Rule::parse(&s).ok())
        .unwrap_or_else(|| sumi_tz::Rule::parse("UTC0").unwrap());
    let c = tz.calendar((t / 1_000_000_000) as i64);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        c.year, c.month, c.day, c.hour, c.minute
    )
}
fn text(b: &[u8], more: bool) -> Option<&str> {
    if b.contains(&0) {
        return None;
    }
    match std::str::from_utf8(b) {
        Ok(s) => Some(s),
        Err(e) if more && e.error_len().is_none() && e.valid_up_to() > 0 => {
            std::str::from_utf8(&b[..e.valid_up_to()]).ok()
        }
        _ => None,
    }
}
pub fn preview(bytes: &[u8], offset: u64, size: u64) -> Display {
    let b = &bytes[..bytes.len().min(TEXT)];
    if let Some(s) = text(b, offset + (b.len() as u64) < size) {
        let next = offset + s.len() as u64;
        Display {
            lines: s
                .split('\n')
                .map(|l| safe(&l.replace('\t', "    ")))
                .collect(),
            binary: false,
            next,
            complete: next >= size,
        }
    } else {
        let b = &b[..b.len().min(BINARY)];
        let next = offset + b.len() as u64;
        let lines = b
            .chunks(16)
            .enumerate()
            .map(|(i, b)| {
                let hex = b
                    .iter()
                    .map(|v| format!("{v:02x}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                let chars: String = b
                    .iter()
                    .map(|&v| {
                        if (32..127).contains(&v) {
                            char::from(v)
                        } else {
                            '.'
                        }
                    })
                    .collect();
                format!("{:08x}  {hex:47}  |{chars}|", offset + i as u64 * 16)
            })
            .collect();
        Display {
            lines,
            binary: true,
            next,
            complete: next >= size,
        }
    }
}
impl<T: Transport> Recovery<T> {
    pub fn window(
        &mut self,
        path: &str,
        current: bool,
        item: Item,
        start: u64,
        cap: usize,
    ) -> Result<Vec<u8>> {
        let total = item.size.saturating_sub(start).min(cap.min(DIFF) as u64) as usize;
        let mut bytes = Vec::with_capacity(total);
        while bytes.len() < total {
            let r = self.part(READ, path, current, start + bytes.len() as u64)?;
            if r.live != Some(item) || r.data.is_empty() {
                return Err(BUSY);
            }
            bytes.extend_from_slice(&r.data[..r.data.len().min(total - bytes.len())]);
        }
        Ok(bytes)
    }
    pub fn preview(&mut self, path: &str, item: Item, offset: u64) -> Result<Display> {
        let first = self.window(path, false, item, offset, CHUNK)?;
        if text(&first, offset + (first.len() as u64) < item.size).is_none() {
            return Ok(preview(&first, offset, item.size));
        }
        let mut all = first;
        all.extend(self.window(
            path,
            false,
            item,
            offset + all.len() as u64,
            TEXT - all.len(),
        )?);
        Ok(preview(&all, offset, item.size))
    }
    pub fn diff(&mut self, path: &str, saved: Item, live: Option<Item>) -> Result<Display> {
        let a = self.window(path, false, saved, 0, DIFF)?;
        let b = if let Some(b) = live {
            self.window(path, true, b, 0, DIFF)?
        } else {
            vec![]
        };
        Ok(diff(
            &a,
            &b,
            (saved.size, live.map_or(0, |i| i.size)),
            live.is_none(),
        ))
    }
}
// Hirschberg's split keeps only two rows and the output edits.
fn scores(a: &[&str], b: &[&str], rev: bool) -> Vec<usize> {
    let mut row = vec![0; b.len() + 1];
    for i in 0..a.len() {
        let x = a[if rev { a.len() - 1 - i } else { i }];
        let mut prev = 0;
        for j in 0..b.len() {
            let tmp = row[j + 1];
            row[j + 1] = if x == b[if rev { b.len() - 1 - j } else { j }] {
                prev + 1
            } else {
                tmp.max(row[j])
            };
            prev = tmp;
        }
    }
    row
}
fn edits<'a>(
    mut a: &[&'a str],
    mut b: &[&'a str],
    out: &mut Vec<(char, &'a str)>,
    budget: &mut usize,
) -> Option<()> {
    while !a.is_empty() && !b.is_empty() && a.first() == b.first() {
        out.push((' ', a[0]));
        a = &a[1..];
        b = &b[1..];
    }
    let mut tail = 0;
    while tail < a.len().min(b.len()) && a[a.len() - tail - 1] == b[b.len() - tail - 1] {
        tail += 1;
    }
    let (a, t) = a.split_at(a.len() - tail);
    b = &b[..b.len() - tail];
    if a.is_empty() || b.is_empty() {
        out.extend(a.iter().map(|&s| ('-', s)));
        out.extend(b.iter().map(|&s| ('+', s)));
    } else if a.len() == 1 {
        if let Some(i) = b.iter().position(|&s| s == a[0]) {
            out.extend(b[..i].iter().map(|&s| ('+', s)));
            out.push((' ', a[0]));
            out.extend(b[i + 1..].iter().map(|&s| ('+', s)));
        } else {
            out.push(('-', a[0]));
            out.extend(b.iter().map(|&s| ('+', s)));
        }
    } else {
        *budget = budget.checked_sub(a.len().checked_mul(b.len())?)?;
        let mid = a.len() / 2;
        let split = {
            let l = scores(&a[..mid], b, false);
            let r = scores(&a[mid..], b, true);
            (0..=b.len()).max_by_key(|&j| l[j] + r[b.len() - j])?
        };
        edits(&a[..mid], &b[..split], out, budget)?;
        edits(&a[mid..], &b[split..], out, budget)?;
    }
    out.extend(t.iter().map(|&s| (' ', s)));
    Some(())
}
pub fn diff(a: &[u8], b: &[u8], (na, nb): (u64, u64), absent: bool) -> Display {
    let full = a.len() as u64 == na && b.len() as u64 == nb;
    let mut d = Display {
        lines: vec![
            "--- Saved".into(),
            if absent {
                "+++ Current (deleted)".into()
            } else {
                "+++ Current".into()
            },
        ],
        next: 0,
        complete: full,
        binary: false,
    };
    let (Some(a), Some(b)) = (text(a, !full), text(b, !full)) else {
        d.binary = true;
        let first = a
            .iter()
            .zip(b)
            .position(|(x, y)| x != y)
            .or_else(|| (a.len() != b.len()).then_some(a.len().min(b.len())));
        let s = if let Some(pos) = first {
            format!("First difference at offset {pos}")
        } else if full {
            "Identical binary data".into()
        } else {
            "Comparison incomplete".into()
        };
        d.lines.push(format!("Binary {na} -> {nb} bytes. {s}"));
        return d;
    };
    let stop = |mut d: Display| {
        d.complete = false;
        d.lines
            .push("Comparison incomplete. Use ranged preview.".into());
        d
    };
    if !full || a.len() > DIFF || b.len() > DIFF {
        return stop(d);
    }
    let lines = |s: &str| s.split_inclusive('\n').take(MAX_LINES + 1).count();
    if lines(a) > MAX_LINES || lines(b) > MAX_LINES {
        return stop(d);
    }
    let mut ops = vec![];
    if edits(
        &a.split_inclusive('\n').collect::<Vec<_>>(),
        &b.split_inclusive('\n').collect::<Vec<_>>(),
        &mut ops,
        &mut 2_000_000,
    )
    .is_none()
    {
        return stop(d);
    }
    let mut ranges: Vec<(usize, usize)> = vec![];
    for (i, (mark, _)) in ops.iter().enumerate() {
        if *mark == ' ' {
            continue;
        }
        let lo = i.saturating_sub(3);
        let hi = (i + 4).min(ops.len());
        if let Some(last) = ranges.last_mut()
            && lo <= last.1
        {
            last.1 = hi
        } else {
            ranges.push((lo, hi))
        }
    }
    if ranges.is_empty() {
        d.lines.push("No content changes".into())
    }
    let mut bytes = 0;
    let mut pos = 0;
    let (mut old, mut new) = (0, 0);
    for (start, end) in ranges {
        old += start - pos;
        new += start - pos;
        let rows = &ops[start..end];
        let na = rows.iter().filter(|x| x.0 != '+').count();
        let nb = rows.iter().filter(|x| x.0 != '-').count();
        d.lines.push(format!(
            "@@ -{},{na} +{},{nb} @@",
            old + usize::from(na != 0),
            new + usize::from(nb != 0)
        ));
        for &(tag, row) in rows {
            let line = format!("{tag}{}", safe(row.trim_end_matches('\n')));
            bytes += line.len() + 32;
            if bytes > 2 * DIFF {
                return stop(d);
            }
            d.lines.push(line);
            if !row.ends_with('\n') {
                d.lines.push("\\ No newline at end of file".into())
            }
        }
        old += na;
        new += nb;
        pos = end;
    }
    d
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terminal_names_distinguish_literal_escape_notation() {
        assert_ne!(name("\n"), name(r"\u{a}"));
        assert_ne!(name("\u{202e}"), name(r"\u{202e}"));
        assert_eq!(name(r"one\two"), r"one\\two");
    }
    #[test]
    fn hostile_and_binary() {
        let text = safe("f\u{1b}]52;x\u{07}\n\u{85}\u{202e}");
        assert!(text.chars().all(|c| !c.is_control() && c != '\u{202e}'));
        let p = preview(&[0, 255, 27, 65], 32, 36);
        assert!(p.binary && p.lines[0].contains("00000020") && p.lines[0].contains("00 ff 1b 41"));
        let d = diff(&[0, 1], &[0, 2], (2, 2), false);
        assert!(d.lines.join("").contains("offset 1"));
        assert!(!diff(b"same", b"same", (5, 5), false).complete);
    }
    #[test]
    fn direction_ranges_and_newlines() {
        let d = diff(b"notes\nthree\n", b"notes\nfive\nmore", (12, 15), false);
        assert_eq!(
            d.lines,
            [
                "--- Saved",
                "+++ Current",
                "@@ -1,2 +1,3 @@",
                " notes",
                "-three",
                "+five",
                "+more",
                "\\ No newline at end of file"
            ]
        );
        let unchanged = "A\n".repeat(12);
        let d = diff(
            format!("a\n{unchanged}b\n").as_bytes(),
            format!("A\n{unchanged}B\n").as_bytes(),
            (28, 28),
            false,
        );
        assert_eq!(d.lines.iter().filter(|l| l.starts_with("@@")).count(), 2);
        assert!(diff(b"empty", b"", (5, 0), true).lines[1].contains("deleted"));
        assert!(!diff(&b"x\n".repeat(21000), b"", (42000, 0), false).complete);
        assert!(preview("wide 日本語🦉".as_bytes(), 0, 18).lines[0].contains("日本語"));
    }
}
