//! `ls [-a -l -1 -d -F] [--color=WHEN] [FILE]...`: lists each FILE, and the entries of each folder (the current
//! folder if none), in byte order of their names: the files given first, then each folder,
//! under a `folder:` header when there are several. `-a` shows names that start with `.`;
//! `-d` lists folders themselves; `-l` shows each one's mode, owner and group (names from
//! `/svc/accounts` on Sumi, numbers on the Mac), size and time of the last change (in the zone of `TZ`, else the system's: UTC if neither says; `-` if
//! its server keeps none, as `/boot` does). On a terminal the names go in columns, unless
//! `-1`; anywhere else one a line.
//!
//! Bare unless asked: `-F` puts a mark after each name for its kind (`/` a folder, `*` a
//! program, `=` a service, `@` a link, `|` a named pipe), and `--color` colours the name by it
//! (`auto`: on a terminal without `NO_COLOR`), as `LS_COLORS` says ([`tools::look`]). Fude's
//! wrapper (`/sys/share/fude/functions/ls`) asks for both on a terminal. Only `-l` and these
//! two look each entry up.

use std::fs::Metadata;
use std::io::IsTerminal;
use std::path::Path;
use std::process::ExitCode;

use tools::look::{self, Colours, When};
use tools::platform::{self, Names};
use tools::{Out, Tool, columns_of, specs};

/// How to list.
struct Listing {
    long: bool,
    columns: Option<usize>,
    /// Whether to mark each name's kind (`-F`).
    marks: bool,
    /// The colours, if names are coloured.
    colours: Option<Colours>,
    names: Names,
    /// The zone the times are shown in (read only for a long listing).
    zone: sumi_tz::Rule,
}

fn main() -> ExitCode {
    let args = specs::LS.args();
    let when = args.value("color").map_or(When::Never, |word| {
        When::parse(word)
            .unwrap_or_else(|| specs::LS.usage_error("--color takes auto, always or never"))
    });
    let terminal = std::io::stdout().is_terminal();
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
    let columns = (!args.has("1") && terminal).then(|| {
        std::env::var("COLUMNS")
            .ok()
            .and_then(|c| c.parse().ok())
            .unwrap_or(80)
    });
    let mut listing = Listing {
        long: args.has("l"),
        columns,
        marks: args.has("F"),
        colours: when
            .on(terminal, std::env::var_os("NO_COLOR").as_deref())
            .then(|| Colours::new(std::env::var("LS_COLORS").ok().as_deref())),
        names: Names::new(),
        zone: if args.has("l") {
            tools::system::local_zone()
        } else {
            sumi_tz::Rule::UTC
        },
    };
    let mut out = Out::new("ls");
    let mut printed = !files.is_empty();
    listing.block(&mut out, &files);
    let headers = operands.len() > 1;
    for dir in &dirs {
        let entries = match entries(Path::new(dir), args.has("a"), listing.looks_up()) {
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

/// The entries of the folder `dir` in order, with their metadata if `look_up` (`None` if it
/// could not be had); names starting with `.` only if `all`.
fn entries(
    dir: &Path,
    all: bool,
    look_up: bool,
) -> std::io::Result<Vec<(String, Option<Metadata>)>> {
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
            let meta = look_up
                .then(|| std::fs::symlink_metadata(dir.join(&name)).ok())
                .flatten();
            (name, meta)
        })
        .collect())
}

impl Listing {
    /// Whether an entry's metadata is needed to show it.
    fn looks_up(&self) -> bool {
        self.long || self.marks || self.colours.is_some()
    }

    /// `name` as shown, with its colour and mark, and how many characters of that are seen.
    /// Without metadata, the name alone.
    fn shown(&self, name: &str, meta: Option<&Metadata>) -> (String, usize) {
        let mut text = name.to_owned();
        let mut seen = name.chars().count();
        if let Some(kind) = meta.map(look::kind) {
            if let Some(code) = self.colours.as_ref().and_then(|c| c.code(kind, name)) {
                text = format!("\x1b[{code}m{name}\x1b[0m");
            }
            // `ls -dF docs/`: the name has its mark.
            if self.marks
                && !name.ends_with('/')
                && let Some(mark) = kind.mark()
            {
                text.push(mark);
                seen += 1;
            }
        }
        (text, seen)
    }

    /// Writes `entries`: long rows, columns, or one a line.
    fn block(&mut self, out: &mut Out, entries: &[(String, Option<Metadata>)]) {
        if self.long {
            self.long_rows(out, entries);
        } else if let Some(width) = self.columns {
            let cells: Vec<(String, usize)> = entries
                .iter()
                .map(|(name, meta)| self.shown(name, meta.as_ref()))
                .collect();
            for line in columns_of(&cells, width) {
                out.line(line.as_bytes());
            }
        } else {
            for (name, meta) in entries {
                out.line(self.shown(name, meta.as_ref()).0.as_bytes());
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
                    tools::system::ls_time(platform::mtime_ns(m), &self.zone),
                    self.shown(name, Some(m)).0,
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
