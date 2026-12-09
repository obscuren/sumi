//! `tr SET1 SET2`, `tr -d SET1`, `tr -s SET1 [SET2]`, `tr -ds SET1 SET2`: copies standard input
//! to standard output, changing each byte of SET1 to the byte at its place in SET2 (SET2's last
//! repeated if it is shorter), deleting SET1's bytes (`-d`), and writing a run of one byte of
//! the last SET given once (`-s`). A SET is bytes, ranges `a-z`, the escapes `\n \t \r \\`, and
//! the classes `[:alpha:] [:digit:] [:lower:] [:upper:] [:space:] [:alnum:] [:punct:]`.

use std::io::Read;
use std::process::ExitCode;

use tools::{Out, Tool, specs};

/// The bytes of the SET `text`, in order, or a usage error.
fn set(text: &str) -> Vec<u8> {
    type Test = fn(&u8) -> bool;
    const CLASSES: [(&str, Test); 7] = [
        ("[:alpha:]", u8::is_ascii_alphabetic),
        ("[:digit:]", u8::is_ascii_digit),
        ("[:lower:]", u8::is_ascii_lowercase),
        ("[:upper:]", u8::is_ascii_uppercase),
        ("[:space:]", u8::is_ascii_whitespace),
        ("[:alnum:]", u8::is_ascii_alphanumeric),
        ("[:punct:]", u8::is_ascii_punctuation),
    ];
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    // One byte at `i`, an escape taken as what it stands for; and where the next starts.
    let one = |i: usize| -> (u8, usize) {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            let b = match bytes[i + 1] {
                b'n' => b'\n',
                b't' => b'\t',
                b'r' => b'\r',
                other => other,
            };
            (b, i + 2)
        } else {
            (bytes[i], i + 1)
        }
    };
    while i < bytes.len() {
        if let Some((name, test)) = CLASSES
            .iter()
            .find(|(n, _)| bytes[i..].starts_with(n.as_bytes()))
        {
            out.extend((0..=255u8).filter(test));
            i += name.len();
            continue;
        }
        let (b, next) = one(i);
        if next + 1 < bytes.len() && bytes[next] == b'-' {
            let (end, after) = one(next + 1);
            if end < b {
                specs::TR.usage_error(&format!("range {}-{} is backwards", b as char, end as char));
            }
            out.extend(b..=end);
            i = after;
        } else {
            out.push(b);
            i = next;
        }
    }
    out
}

fn main() -> ExitCode {
    let args = specs::TR.args();
    let (delete, squeeze) = (args.has("d"), args.has("s"));
    let (set1, set2) = match args.operands.as_slice() {
        [] => specs::TR.usage_error("missing SET1"),
        [a] => (set(a), None),
        [a, b] => (set(a), Some(set(b))),
        _ => specs::TR.usage_error("too many operands"),
    };
    let translate = !delete && set2.is_some();
    if !delete && !squeeze && set2.is_none() {
        specs::TR.usage_error("missing SET2");
    }
    if delete && !squeeze && set2.is_some() {
        specs::TR.usage_error("-d takes one SET without -s");
    }
    if delete && squeeze && set2.is_none() {
        specs::TR.usage_error("-ds takes two SETs");
    }
    if translate && set2.as_ref().is_some_and(Vec::is_empty) {
        specs::TR.usage_error("SET2 is empty");
    }
    // What each byte becomes (`None`: deleted), and which bytes are squeezed.
    let mut map: Vec<Option<u8>> = (0..=255u8).map(Some).collect();
    if delete {
        for &b in &set1 {
            map[usize::from(b)] = None;
        }
    } else if let Some(to) = set2.as_ref().filter(|_| translate) {
        for (i, &b) in set1.iter().enumerate() {
            map[usize::from(b)] = Some(to[i.min(to.len() - 1)]);
        }
    }
    let mut squeezed = [false; 256];
    if squeeze {
        for &b in set2.as_ref().unwrap_or(&set1) {
            squeezed[usize::from(b)] = true;
        }
    }
    let mut tool = Tool::new("tr");
    let mut out = Out::new("tr");
    let mut input = std::io::stdin().lock();
    let mut buf = vec![0u8; 64 * 1024];
    let mut done = Vec::with_capacity(buf.len());
    let mut last: Option<u8> = None;
    loop {
        let n = match input.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                tool.fail("standard input", &e);
                break;
            }
        };
        done.clear();
        for &b in &buf[..n] {
            let Some(c) = map[usize::from(b)] else {
                continue;
            };
            if squeezed[usize::from(c)] && last == Some(c) {
                continue;
            }
            last = Some(c);
            done.push(c);
        }
        // Passed on at once: the next read may wait for its writer.
        out.put(&done);
        out.flush();
    }
    out.flush();
    tool.status()
}
