//! `uniq [-c -d] [INPUT [OUTPUT]]`: writes INPUT (standard input for none or `-`) to OUTPUT
//! (standard output for none) with each run of equal lines written once; `-c` prefixes each
//! with the length of its run, `-d` writes only runs longer than one line.

use std::io::Write;
use std::process::ExitCode;

use tools::{Out, Tool, lines, specs};

fn main() -> ExitCode {
    let args = specs::UNIQ.args();
    let (input, output) = match args.operands.as_slice() {
        [] => ("-", None),
        [i] => (i.as_str(), None),
        [i, o] => (i.as_str(), Some(o.as_str())),
        _ => specs::UNIQ.usage_error("too many operands"),
    };
    let mut tool = Tool::new("uniq");
    let Some(data) = tool.read_all(input) else {
        return tool.status();
    };
    let mut text = Vec::new();
    let mut run: Option<(&[u8], u64)> = None;
    let emit = |line: &[u8], n: u64, text: &mut Vec<u8>| {
        if args.has("d") && n < 2 {
            return;
        }
        if args.has("c") {
            text.extend_from_slice(format!("{n:>7} ").as_bytes());
        }
        text.extend_from_slice(line);
        text.push(b'\n');
    };
    for line in lines(&data) {
        run = match run {
            Some((last, n)) if last == line => Some((last, n + 1)),
            Some((last, n)) => {
                emit(last, n, &mut text);
                Some((line, 1))
            }
            None => Some((line, 1)),
        };
    }
    if let Some((last, n)) = run {
        emit(last, n, &mut text);
    }
    match output {
        None => {
            let mut out = Out::new("uniq");
            out.put(&text);
            out.flush();
        }
        Some(path) => {
            if let Err(e) = std::fs::File::create(path).and_then(|mut f| f.write_all(&text)) {
                tool.fail(path, &e);
            }
        }
    }
    tool.status()
}
