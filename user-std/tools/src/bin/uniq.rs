//! `uniq [-c -d] [INPUT [OUTPUT]]`: writes INPUT (standard input for none or `-`) to OUTPUT
//! (standard output for none) with each run of equal lines written once; `-c` prefixes each
//! with the length of its run, `-d` writes only runs longer than one line. It reads a line at a
//! time and writes each run when the next line differs.

use std::io::Write;
use std::process::ExitCode;

use tools::{Out, Tool, specs};

fn main() -> ExitCode {
    let args = specs::UNIQ.args();
    let (operand, output) = match args.operands.as_slice() {
        [] => ("-", None),
        [i] => (i.as_str(), None),
        [i, o] => (i.as_str(), Some(o.as_str())),
        _ => specs::UNIQ.usage_error("too many operands"),
    };
    let mut tool = Tool::new("uniq");
    let Some(mut input) = tool.lines(operand) else {
        return tool.status();
    };
    // Standard output, or OUTPUT (created before the input is read, as `uniq` does).
    let mut out = Out::new("uniq");
    let mut file = match output {
        None => None,
        Some(path) => match std::fs::File::create(path) {
            Ok(f) => Some((path, std::io::BufWriter::new(f))),
            Err(e) => {
                tool.fail(path, &e);
                return tool.status();
            }
        },
    };
    let (dups, counts) = (args.has("d"), args.has("c"));
    // The run so far: its line and its length.
    let mut last: Vec<u8> = Vec::new();
    let mut run = 0u64;
    let mut text = Vec::new();
    loop {
        let line = match input.next(&mut out) {
            Ok(line) => line,
            Err(e) => {
                tool.fail(operand, &e);
                None
            }
        };
        if let Some(line) = line
            && run > 0
            && line == last.as_slice()
        {
            run += 1;
            continue;
        }
        // The run ends: write it.
        if run > 0 && !(dups && run < 2) {
            text.clear();
            if counts {
                text.extend_from_slice(format!("{run:>7} ").as_bytes());
            }
            text.extend_from_slice(&last);
            text.push(b'\n');
            match &mut file {
                None => out.put(&text),
                Some((path, f)) => {
                    if let Err(e) = f.write_all(&text) {
                        tool.fail(path, &e);
                        return tool.status();
                    }
                }
            }
        }
        let Some(line) = line else {
            break;
        };
        last.clear();
        last.extend_from_slice(line);
        run = 1;
    }
    if let Some((path, mut f)) = file
        && let Err(e) = f.flush()
    {
        tool.fail(path, &e);
    }
    out.flush();
    tool.status()
}
