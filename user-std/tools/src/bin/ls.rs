//! `ls [-a -l -1 -d] [FILE]...`: lists each FILE, and the entries of each folder (the current
//! folder if none), in byte order of their names: the files given first, then each folder,
//! under a `folder:` header when there are several. `-a` shows names that start with `.`;
//! `-d` lists folders themselves; `-l` shows each one's mode, owner and group (names from
//! `/svc/accounts` on Sumi, numbers on the Mac), size and time of the last change (UTC; `-` if
//! its server keeps none, as `/boot` does). On a terminal the names go in columns, unless
//! `-1`; anywhere else one a line.

use std::fs::Metadata;
use std::io::IsTerminal;
use std::path::Path;
use std::process::ExitCode;

use tools::platform::{self, Names};
use tools::{Out, Tool, columns, specs};

/// How to list.
struct Listing {
    long: bool,
    columns: Option<usize>,
    names: Names,
}

fn main() -> ExitCode {
    let args = specs::LS.args();
    let mut tool = Tool::new("ls");
    let mut operands = args.operands.clone();
    if operands.is_empty() {
        operands.push(".".into());
    }
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    for operand in &operands {
        match std::fs::metadata(operand) {
            Ok(m) if m.is_dir() && !args.has("d") => dirs.push(operand.clone()),
            Ok(m) => files.push((operand.clone(), Some(m))),
            Err(e) => tool.fail(operand, &e),
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    dirs.sort();
    let columns = (!args.has("1") && std::io::stdout().is_terminal()).then(|| {
        std::env::var("COLUMNS")
            .ok()
            .and_then(|c| c.parse().ok())
            .unwrap_or(80)
    });
    let mut listing = Listing {
        long: args.has("l"),
        columns,
        names: Names::new(),
    };
    let mut out = Out::new("ls");
    let mut printed = !files.is_empty();
    listing.block(&mut out, &files);
    let headers = operands.len() > 1;
    for dir in &dirs {
        let entries = match entries(Path::new(dir), args.has("a"), listing.long) {
            Ok(e) => e,
            Err(e) => {
                tool.fail(dir, &e);
                continue;
            }
        };
        if printed {
            out.put(b"\n");
        }
        if headers {
            out.put(format!("{dir}:\n").as_bytes());
        }
        listing.block(&mut out, &entries);
        printed = true;
    }
    out.flush();
    tool.status()
}

/// The entries of the folder `dir` in order, with their metadata if `long` (`None` if it could
/// not be had); names starting with `.` only if `all`.
fn entries(dir: &Path, all: bool, long: bool) -> std::io::Result<Vec<(String, Option<Metadata>)>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if all || !name.starts_with('.') {
            names.push(name);
        }
    }
    names.sort();
    Ok(names
        .into_iter()
        .map(|name| {
            let meta = long
                .then(|| std::fs::symlink_metadata(dir.join(&name)).ok())
                .flatten();
            (name, meta)
        })
        .collect())
}

impl Listing {
    /// Writes `entries`: long rows, columns, or one a line.
    fn block(&mut self, out: &mut Out, entries: &[(String, Option<Metadata>)]) {
        if self.long {
            self.long_rows(out, entries);
        } else if let Some(width) = self.columns {
            let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
            for line in columns(&names, width) {
                out.line(line.as_bytes());
            }
        } else {
            for (name, _) in entries {
                out.line(name.as_bytes());
            }
        }
    }

    /// `drwxr-xr-x  owner  group  size  2026-12-09 14:03  name`, the columns lined up.
    fn long_rows(&mut self, out: &mut Out, entries: &[(String, Option<Metadata>)]) {
        let rows: Vec<[String; 6]> = entries
            .iter()
            .map(|(name, meta)| match meta {
                Some(m) => [
                    mode_text(m),
                    self.names.user(platform::uid(m)).to_owned(),
                    self.names.group(platform::gid(m)).to_owned(),
                    m.len().to_string(),
                    time_text(platform::mtime_ns(m)),
                    name.clone(),
                ],
                None => [
                    "?".repeat(10),
                    "?".into(),
                    "?".into(),
                    "?".into(),
                    "?".into(),
                    name.clone(),
                ],
            })
            .collect();
        let width = |i: usize| rows.iter().map(|r| r[i].chars().count()).max().unwrap_or(0);
        let (w1, w2, w3, w4) = (width(1), width(2), width(3), width(4));
        for [mode, user, group, size, time, name] in rows {
            out.line(
                format!("{mode} {user:<w1$} {group:<w2$} {size:>w3$} {time:<w4$} {name}")
                    .as_bytes(),
            );
        }
    }
}

/// `drwxr-xr-x`: the kind, then read, write and run for the owner, the group and others (`t`
/// for others' run with the sticky bit).
fn mode_text(m: &Metadata) -> String {
    let mode = platform::mode(m);
    let mut s = String::from(if m.is_dir() { "d" } else { "-" });
    for (shift, letters) in [(6, "rwx"), (3, "rwx"), (0, "rwx")] {
        for (i, letter) in letters.chars().enumerate() {
            let on = mode >> (shift + 2 - i) & 1 == 1;
            s.push(if on { letter } else { '-' });
        }
    }
    if mode & 0o1000 != 0 {
        let run = s.pop() == Some('x');
        s.push(if run { 't' } else { 'T' });
    }
    s
}

/// `2026-12-09 14:03` (UTC) for `ns` nanoseconds since 1970; `-` for 0 (none kept).
fn time_text(ns: u64) -> String {
    if ns == 0 {
        return "-".into();
    }
    let secs = ns / 1_000_000_000;
    let (days, rest) = (secs / 86_400, secs % 86_400);
    let (y, m, d) = civil(days);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}",
        rest / 3600,
        rest % 3600 / 60
    )
}

/// The date `days` days after 1970-01-01 (Howard Hinnant's `civil_from_days`).
fn civil(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + u64::from(m <= 2), m, d)
}
