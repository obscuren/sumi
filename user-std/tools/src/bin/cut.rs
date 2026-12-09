//! `cut -f LIST [-d DELIM] [FILE]...` or `cut -c LIST [FILE]...`: writes the fields (separated
//! by tabs, or DELIM) or the characters LIST names of each line of each FILE (standard input
//! for none or `-`). LIST is ranges separated by commas: `N`, `N-M`, `N-`, `-M` (1 the first).
//! A line without the delimiter is written whole.

use std::process::ExitCode;

use tools::{Out, Tool, inputs, specs};

/// The ranges of a LIST, each `first..=last` (1 the first).
struct List(Vec<(usize, usize)>);

impl List {
    /// The LIST `value`, or a usage error.
    fn parse(value: &str) -> List {
        let bad = || -> ! { specs::CUT.usage_error(&format!("invalid list: {value}")) };
        let number = |s: &str| match s.parse::<usize>() {
            Ok(n) if n > 0 => n,
            _ => bad(),
        };
        let mut ranges = Vec::new();
        for part in value.split(',') {
            let range = match part.split_once('-') {
                None => (number(part), number(part)),
                Some(("", "")) => bad(),
                Some(("", b)) => (1, number(b)),
                Some((a, "")) => (number(a), usize::MAX),
                Some((a, b)) => (number(a), number(b)),
            };
            if range.1 < range.0 {
                bad();
            }
            ranges.push(range);
        }
        List(ranges)
    }

    /// Whether it names the `n`th (1 the first).
    fn has(&self, n: usize) -> bool {
        self.0.iter().any(|&(a, b)| a <= n && n <= b)
    }
}

fn main() -> ExitCode {
    let args = specs::CUT.args();
    let (list, fields) = match (args.value("f"), args.value("c")) {
        (Some(f), None) => (List::parse(f), true),
        (None, Some(c)) => (List::parse(c), false),
        _ => specs::CUT.usage_error("give one of -f and -c"),
    };
    let delim = match args.value("d") {
        None => b'\t',
        Some(d) if d.len() == 1 => d.as_bytes()[0],
        Some(_) => specs::CUT.usage_error("the delimiter must be one byte"),
    };
    let mut tool = Tool::new("cut");
    let mut out = Out::new("cut");
    for operand in inputs(&args.operands) {
        let Some(mut input) = tool.lines(&operand) else {
            continue;
        };
        loop {
            let line = match input.next(&mut out) {
                Ok(Some(line)) => line,
                Ok(None) => break,
                Err(e) => {
                    tool.fail(&operand, &e);
                    break;
                }
            };
            if fields {
                if !line.contains(&delim) {
                    out.line(line);
                    continue;
                }
                let kept: Vec<&[u8]> = line
                    .split(|&b| b == delim)
                    .enumerate()
                    .filter(|(i, _)| list.has(i + 1))
                    .map(|(_, f)| f)
                    .collect();
                out.line(&kept.join(&delim));
            } else {
                match std::str::from_utf8(line) {
                    Ok(text) => {
                        let kept: String = text
                            .chars()
                            .enumerate()
                            .filter(|(i, _)| list.has(i + 1))
                            .map(|(_, c)| c)
                            .collect();
                        out.line(kept.as_bytes());
                    }
                    Err(_) => {
                        let kept: Vec<u8> = line
                            .iter()
                            .enumerate()
                            .filter(|(i, _)| list.has(i + 1))
                            .map(|(_, b)| *b)
                            .collect();
                        out.line(&kept);
                    }
                }
            }
        }
    }
    out.flush();
    tool.status()
}
