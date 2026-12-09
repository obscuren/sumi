//! `sort [-r -n -u -k N[,M]] [FILE]...`: writes the lines of all FILEs (standard input for none
//! or `-`) in byte order, or by the number at the start of each (`-n`: none is 0), comparing
//! fields N to M (to the end of the line without M; fields are separated by blanks) with `-k`.
//! Lines whose keys compare equal are ordered by the whole line (bytes) as a last resort, so
//! only lines equal in full keep the order they came in; `-u` keeps only the first of lines
//! equal by the comparison alone. It holds its whole input before it writes.

use std::cmp::Ordering;
use std::process::ExitCode;

use tools::{Out, Tool, inputs, lines, specs};

/// Fields `first..=last` (1 the first; `last` `None`: to the end).
#[derive(Clone, Copy)]
struct Key {
    first: usize,
    last: Option<usize>,
}

impl Key {
    /// `N` or `N,M`, or a usage error.
    fn parse(value: &str) -> Key {
        let field = |s: &str| match s.parse::<usize>() {
            Ok(n) if n > 0 => n,
            _ => specs::SORT.usage_error(&format!("invalid key: {value}")),
        };
        let (first, last) = match value.split_once(',') {
            Some((a, b)) => (field(a), Some(field(b))),
            None => (field(value), None),
        };
        if last.is_some_and(|l| l < first) {
            specs::SORT.usage_error(&format!("invalid key: {value}"));
        }
        Key { first, last }
    }

    /// The part of `line` it names (empty if the line has fewer fields).
    fn of<'a>(&self, line: &'a [u8]) -> &'a [u8] {
        // The start and end of each field: a run of non-blanks.
        let mut fields = Vec::new();
        let mut at = 0;
        while at < line.len() {
            while at < line.len() && is_blank(line[at]) {
                at += 1;
            }
            let start = at;
            while at < line.len() && !is_blank(line[at]) {
                at += 1;
            }
            if start < at {
                fields.push((start, at));
            }
        }
        let Some(&(start, _)) = fields.get(self.first - 1) else {
            return &[];
        };
        let end = match self.last {
            Some(l) => fields
                .get(l - 1)
                .or(fields.last())
                .map_or(line.len(), |f| f.1),
            None => line.len(),
        };
        &line[start..end]
    }
}

/// The part of `line` that is compared: `key`'s, or the whole line.
fn part(key: Option<Key>, line: &[u8]) -> &[u8] {
    match key {
        Some(k) => k.of(line),
        None => line,
    }
}

fn is_blank(b: u8) -> bool {
    b == b' ' || b == b'\t'
}

/// The number at the start of `s` (after blanks): `-`, digits, `.` and digits; 0 for none.
fn number(s: &[u8]) -> f64 {
    let s = &s[s.iter().take_while(|b| is_blank(**b)).count()..];
    let mut end = usize::from(s.first() == Some(&b'-'));
    end += s[end..].iter().take_while(|b| b.is_ascii_digit()).count();
    if s.get(end) == Some(&b'.') {
        end += 1 + s[end + 1..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
    }
    std::str::from_utf8(&s[..end])
        .ok()
        .and_then(|t| t.parse().ok())
        .unwrap_or(0.0)
}

fn main() -> ExitCode {
    let args = specs::SORT.args();
    let key = args.value("k").map(Key::parse);
    let (numeric, unique, reverse) = (args.has("n"), args.has("u"), args.has("r"));
    let mut tool = Tool::new("sort");
    let mut data = Vec::new();
    for operand in inputs(&args.operands) {
        if let Some(d) = tool.read_all(&operand) {
            data.push(d);
        }
    }
    let mut all: Vec<&[u8]> = data.iter().flat_map(|d| lines(d)).collect();
    let compare = |a: &[u8], b: &[u8]| -> Ordering {
        let (ka, kb) = (part(key, a), part(key, b));
        let by_key = if numeric {
            number(ka).total_cmp(&number(kb))
        } else {
            ka.cmp(kb)
        };
        if unique {
            by_key
        } else {
            by_key.then_with(|| a.cmp(b))
        }
    };
    all.sort_by(|a, b| {
        let o = compare(a, b);
        if reverse { o.reverse() } else { o }
    });
    if unique {
        all.dedup_by(|later, kept| compare(kept, later) == Ordering::Equal);
    }
    let mut out = Out::new("sort");
    for line in all {
        out.line(line);
    }
    out.flush();
    tool.status()
}
