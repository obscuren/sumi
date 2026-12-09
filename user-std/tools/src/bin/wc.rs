//! `wc [-l -w -c] [FILE]...`: counts the lines, words and bytes of each FILE (standard input for
//! none or `-`); only those asked for, if any are. With one input the counts are written as
//! they are (`ls | wc -l` writes `5`); with several each column is lined up, the file named,
//! and a `total` line follows.

use std::io::Read;
use std::process::ExitCode;

use tools::{Out, Tool, inputs, specs};

/// Counts of one input: lines, words, bytes.
#[derive(Clone, Copy, Default)]
struct Counts([u64; 3]);

impl Counts {
    /// Counts `input`, carrying whether the last byte was inside a word in `in_word`.
    fn add(&mut self, chunk: &[u8], in_word: &mut bool) {
        self.0[2] += chunk.len() as u64;
        for &b in chunk {
            if b == b'\n' {
                self.0[0] += 1;
            }
            let space = b.is_ascii_whitespace();
            if !space && !*in_word {
                self.0[1] += 1;
            }
            *in_word = !space;
        }
    }
}

fn main() -> ExitCode {
    let args = specs::WC.args();
    let mut which = [args.has("l"), args.has("w"), args.has("c")];
    if which == [false; 3] {
        which = [true; 3];
    }
    let mut tool = Tool::new("wc");
    let files = inputs(&args.operands);
    let mut rows: Vec<(Counts, Option<&str>)> = Vec::new();
    let mut total = Counts::default();
    let mut buf = vec![0u8; 64 * 1024];
    for operand in &files {
        let Some(mut input) = tool.open(operand) else {
            continue;
        };
        let mut counts = Counts::default();
        let mut in_word = false;
        loop {
            match input.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => counts.add(&buf[..n], &mut in_word),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => {
                    tool.fail(operand, &e);
                    break;
                }
            }
        }
        for (t, c) in total.0.iter_mut().zip(counts.0) {
            *t += c;
        }
        let name = (!args.operands.is_empty()).then_some(operand.as_str());
        rows.push((counts, name));
    }
    if files.len() > 1 {
        rows.push((total, Some("total")));
    }
    let width = if files.len() > 1 {
        rows.iter()
            .flat_map(|(c, _)| c.0)
            .map(|n| n.to_string().len())
            .max()
            .unwrap_or(1)
    } else {
        0
    };
    let mut out = Out::new("wc");
    for (counts, name) in rows {
        let mut line: Vec<String> = counts
            .0
            .iter()
            .zip(which)
            .filter(|(_, on)| *on)
            .map(|(n, _)| format!("{n:>width$}"))
            .collect();
        line.extend(name.map(str::to_owned));
        out.line(line.join(" ").as_bytes());
    }
    out.flush();
    tool.status()
}
