//! `tail [-n NUM] [-c NUM] [FILE]...`: writes the last 10 lines (or NUM lines, or NUM bytes)
//! of each FILE (standard input for none or `-`); `+NUM` writes from line or byte NUM on. A
//! `==> FILE <==` header comes before each when there are several. No `-f`. It holds each
//! input whole before it writes (so it never ends on endless input).

use std::process::ExitCode;

use tools::{Out, Tool, inputs, specs};

/// What to write.
#[derive(Clone, Copy)]
enum Part {
    /// The last so many lines.
    LastLines(usize),
    /// The lines from this one (1 the first) on.
    FromLine(usize),
    /// The last so many bytes.
    LastBytes(usize),
    /// The bytes from this one (1 the first) on.
    FromByte(usize),
}

/// The number `value` (`NUM` or `+NUM`): whether it had a `+`, and the number; or a usage error.
fn number(value: &str) -> (bool, usize) {
    let (plus, digits) = match value.strip_prefix('+') {
        Some(d) => (true, d),
        None => (false, value),
    };
    match digits.parse() {
        Ok(n) => (plus, n),
        Err(_) => specs::TAIL.usage_error(&format!("invalid number: {value}")),
    }
}

fn main() -> ExitCode {
    let args = specs::TAIL.args();
    let part = match (args.value("c"), args.value("n")) {
        (Some(c), _) => match number(c) {
            (true, n) => Part::FromByte(n),
            (false, n) => Part::LastBytes(n),
        },
        (None, Some(n)) => match number(n) {
            (true, n) => Part::FromLine(n),
            (false, n) => Part::LastLines(n),
        },
        (None, None) => Part::LastLines(10),
    };
    let mut tool = Tool::new("tail");
    let mut out = Out::new("tail");
    let files = inputs(&args.operands);
    for (i, operand) in files.iter().enumerate() {
        let Some(data) = tool.read_all(operand) else {
            continue;
        };
        if files.len() > 1 {
            let gap = if i == 0 { "" } else { "\n" };
            out.put(format!("{gap}==> {operand} <==\n").as_bytes());
        }
        out.put(&data[start(&data, part)..]);
    }
    out.flush();
    tool.status()
}

/// Where in `data` the part to write starts.
fn start(data: &[u8], part: Part) -> usize {
    let len = data.len();
    match part {
        Part::LastBytes(n) => len.saturating_sub(n),
        Part::FromByte(n) => n.saturating_sub(1).min(len),
        Part::FromLine(n) => {
            // After the (n - 1)th newline.
            let mut at = 0;
            for _ in 1..n {
                match data[at..].iter().position(|&b| b == b'\n') {
                    Some(i) => at += i + 1,
                    None => return len,
                }
            }
            at
        }
        Part::LastLines(0) => len,
        Part::LastLines(n) => {
            // A last line's newline ends it, so it is not counted as the start of another.
            let body = data.strip_suffix(b"\n").unwrap_or(data);
            let mut seen = 0;
            for (i, &b) in body.iter().enumerate().rev() {
                if b == b'\n' {
                    seen += 1;
                    if seen == n {
                        return i + 1;
                    }
                }
            }
            0
        }
    }
}
