//! `head [-n NUM] [-c NUM] [FILE]...`: writes the first 10 lines (or NUM lines, or NUM bytes)
//! of each FILE (standard input for none or `-`), with a `==> FILE <==` header before each when
//! there are several. It reads no more than it writes, give or take a buffer, and stops: a
//! writer before it in a pipeline then ends (its next write fails).

use std::io::Read;
use std::process::ExitCode;

use tools::{Out, Tool, inputs, specs};

/// How much to write: lines or bytes.
#[derive(Clone, Copy)]
enum Count {
    Lines(u64),
    Bytes(u64),
}

/// The number `value` of the flag, or a usage error.
fn number(value: &str) -> u64 {
    value
        .parse()
        .unwrap_or_else(|_| specs::HEAD.usage_error(&format!("invalid number: {value}")))
}

fn main() -> ExitCode {
    let args = specs::HEAD.args();
    let count = match (args.value("c"), args.value("n")) {
        (Some(c), _) => Count::Bytes(number(c)),
        (None, Some(n)) => Count::Lines(number(n)),
        (None, None) => Count::Lines(10),
    };
    let mut tool = Tool::new("head");
    let mut out = Out::new("head");
    let files = inputs(&args.operands);
    for (i, operand) in files.iter().enumerate() {
        let Some(mut input) = tool.open(operand) else {
            continue;
        };
        if files.len() > 1 {
            let gap = if i == 0 { "" } else { "\n" };
            out.put(format!("{gap}==> {operand} <==\n").as_bytes());
        }
        if let Err(e) = copy(&mut *input, &mut out, count) {
            tool.fail(operand, &e);
        }
    }
    out.flush();
    tool.status()
}

/// Copies the first `count` of `input` to `out`.
fn copy(input: &mut dyn Read, out: &mut Out, count: Count) -> std::io::Result<()> {
    let mut left = match count {
        Count::Lines(n) | Count::Bytes(n) => n,
    };
    let mut buf = vec![0u8; 32 * 1024];
    while left > 0 {
        let n = match input.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        let chunk = &buf[..n];
        let take = match count {
            Count::Bytes(_) => usize::try_from(left).map_or(n, |l| l.min(n)),
            Count::Lines(_) => {
                let mut end = n;
                for (i, _) in chunk.iter().enumerate().filter(|(_, b)| **b == b'\n') {
                    left -= 1;
                    if left == 0 {
                        end = i + 1;
                        break;
                    }
                }
                end
            }
        };
        if let Count::Bytes(_) = count {
            left -= take as u64;
        }
        out.put(&chunk[..take]);
    }
    Ok(())
}
