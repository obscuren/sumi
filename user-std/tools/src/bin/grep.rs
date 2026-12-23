//! `grep [-i -v -n -c -E -F -r -q] PATTERN [FILE]...`: writes the lines of each FILE (standard
//! input for none or `-`; with `-r` the current folder for none) that match PATTERN, a basic
//! regular expression (`-E`: extended; `-F`: plain text), on the `regex` crate. With several
//! files, or `-r`, each line is prefixed with its file's name.
//!
//! The expressions work on bytes (`regex::bytes`: a line that is not UTF-8 is searched all the
//! same) and know Unicode in two ways: `.` is one character, and `\w`, `\d`, `\s`
//! and `-i` go beyond ASCII (`regex`'s `unicode-perl` and `unicode-case`).
//! The other Unicode classes (`\p{L}`, scripts) are not built in: a pattern that uses one is
//! refused with the regex's own error. (The tables cost size: `grep` was 403 920 bytes
//! without any, and a session copied a program's whole image to start it before plan 7e
//! Task 3b.)
//!
//! It reads a line at a time and writes each match as it comes (`-q` ends at the first), so it
//! works on endless input.
//!
//! Exit status, as `grep`'s always is: 0 a line matched, 1 none did, 2 trouble (a bad pattern,
//! a usage error, or a file it could not read, even if another matched).

use std::path::Path;
use std::process::ExitCode;

use regex::bytes::{Regex, RegexBuilder};
use tools::{Out, Tool, specs};

/// What to write, and how.
struct Search {
    re: Regex,
    invert: bool,
    numbers: bool,
    count: bool,
    quiet: bool,
    /// Whether to name the file on each line.
    names: bool,
    /// Whether any line matched.
    matched: bool,
}

/// The extended expression of the basic one `basic`: in a basic expression `+ ? | ( ) { }` are
/// plain characters and the same with a backslash are operators; in an extended one the other
/// way round. A `*` with nothing to repeat (the expression's first character, or the first
/// after a leading `^`, a `\\(` or a `\\|`) is a plain `*` in a basic expression (POSIX).
fn extended(basic: &str) -> String {
    let mut out = String::with_capacity(basic.len());
    let mut chars = basic.chars();
    // Whether a `*` here would have nothing to repeat, and whether a `^` here anchors.
    let mut nothing_before = true;
    let mut anchor_here = true;
    while let Some(c) = chars.next() {
        let (nothing, anchor) = match c {
            '\\' => match chars.next() {
                Some(d @ ('(' | '|')) => {
                    out.push(d);
                    (true, true)
                }
                Some(d @ ('+' | '?' | ')' | '{' | '}')) => {
                    out.push(d);
                    (false, false)
                }
                Some(d) => {
                    out.push('\\');
                    out.push(d);
                    (false, false)
                }
                None => {
                    out.push_str("\\\\");
                    (false, false)
                }
            },
            '+' | '?' | '|' | '(' | ')' | '{' | '}' => {
                out.push('\\');
                out.push(c);
                (false, false)
            }
            '*' if nothing_before => {
                out.push_str("\\*");
                (false, false)
            }
            '^' if anchor_here => {
                out.push(c);
                (true, false)
            }
            _ => {
                out.push(c);
                (false, false)
            }
        };
        nothing_before = nothing;
        anchor_here = anchor;
    }
    out
}

fn main() -> ExitCode {
    let args = specs::GREP.args();
    let Some((pattern, files)) = args.operands.split_first() else {
        specs::GREP.usage_error("missing PATTERN");
    };
    let pattern = if args.has("F") {
        regex::escape(pattern)
    } else if args.has("E") {
        pattern.clone()
    } else {
        extended(pattern)
    };
    let re = match RegexBuilder::new(&pattern)
        .unicode(true)
        .case_insensitive(args.has("i"))
        .build()
    {
        Ok(re) => re,
        Err(e) => specs::GREP.usage_error_lines(&e.to_string()),
    };
    let recursive = args.has("r");
    let mut files = files.to_vec();
    if files.is_empty() {
        files.push(if recursive { ".".into() } else { "-".into() });
    }
    let mut search = Search {
        re,
        invert: args.has("v"),
        numbers: args.has("n"),
        count: args.has("c"),
        quiet: args.has("q"),
        names: files.len() > 1 || recursive,
        matched: false,
    };
    let mut tool = Tool::new("grep");
    let mut out = Out::new("grep");
    for file in &files {
        if recursive && file != "-" {
            // `grep -r x` names what it finds without the `./` of the folder it was not given.
            let shown = if args.operands.len() == 1 {
                ""
            } else {
                file.as_str()
            };
            walk(Path::new(file), shown, &mut search, &mut tool, &mut out);
        } else {
            one(file, file, &mut search, &mut tool, &mut out);
        }
    }
    out.flush();
    ExitCode::from(if tool.failed() {
        2
    } else if search.matched {
        0
    } else {
        1
    })
}

/// Searches `path`, and everything in it if it is a folder, naming lines by `shown` (its path,
/// or empty for the current folder).
fn walk(path: &Path, shown: &str, search: &mut Search, tool: &mut Tool, out: &mut Out) {
    let entries = match std::fs::metadata(path) {
        Ok(m) if m.is_dir() => std::fs::read_dir(path).and_then(|d| {
            let mut names = d
                .map(|e| e.map(|e| e.file_name()))
                .collect::<std::io::Result<Vec<_>>>()?;
            names.sort();
            Ok(names)
        }),
        Ok(_) => return one(&path.to_string_lossy(), shown, search, tool, out),
        Err(e) => Err(e),
    };
    match entries {
        Ok(names) => {
            for name in names {
                let name = name.to_string_lossy();
                let child = if shown.is_empty() {
                    name.to_string()
                } else {
                    format!("{}/{name}", shown.trim_end_matches('/'))
                };
                walk(&path.join(&*name), &child, search, tool, out);
            }
        }
        Err(e) => tool.fail(if shown.is_empty() { "." } else { shown }, &e),
    }
}

/// Searches the input `operand`, naming its lines `shown`.
fn one(operand: &str, shown: &str, search: &mut Search, tool: &mut Tool, out: &mut Out) {
    let Some(mut input) = tool.lines(operand) else {
        return;
    };
    let shown = if operand == "-" {
        "(standard input)"
    } else {
        shown
    };
    let mut count = 0u64;
    let mut number = 0u64;
    loop {
        let line = match input.next(out) {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(e) => {
                tool.fail(shown, &e);
                break;
            }
        };
        number += 1;
        if search.re.is_match(line) == search.invert {
            continue;
        }
        count += 1;
        search.matched = true;
        if search.quiet {
            out.flush();
            std::process::exit(0);
        }
        if search.count {
            continue;
        }
        if search.names {
            out.put(shown.as_bytes());
            out.put(b":");
        }
        if search.numbers {
            out.put(format!("{number}:").as_bytes());
        }
        out.line(line);
    }
    if search.count {
        if search.names {
            out.put(shown.as_bytes());
            out.put(b":");
        }
        out.line(count.to_string().as_bytes());
    }
}
