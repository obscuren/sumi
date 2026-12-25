//! Sumi's tools (consoles spec §14.1), one binary each (`src/bin/`):
//! - files and text: `ls`, `cat`, `head`, `tail`, `wc`, `grep`, `sort`, `uniq`, `cut`, `tr`,
//!   `tee`, `mkdir`, `rm`, `cp`, `mv`, `touch`, `chmod`;
//! - the system: `env`, `sleep`, `date`, `id`, `whoami`, `uptime`, `ps`, `clear`, `reset`,
//!   `bootlog`, `devctl`, `kura`, `shutdown`, `poweroff`, `reboot`;
//! - accounts: `passwd`, `sudo`, `useradd`, `userdel`, `usermod`;
//! - the network (phase 11 spec §5.6): `net`, `ifconfig`, `ping`, `host`, `nc`, `fetch`;
//! - a language model (assistant design §4.7): `ask`;
//! - the desktop: `open`, `tell`, `security`.
//!
//! Each is a `std` program that builds for the Mac too, where the host tests run them against
//! temporary folders. Those that need Sumi's services, as `passwd`, `devctl` and the network's
//! do, only parse their command lines there.
//!
//! This library is what they share: their command lines ([`specs`], parsed by `sumi-args`), the
//! one wording of errors ([`reason`], [`Tool::fail`]: `<tool>: <path>: <reason>`, ruling L17),
//! standard output that ends quietly when its reader is gone ([`Out`]), inputs ([`Tool::open`],
//! [`lines`]), the folder walks of `cp` and `rm` ([`copy_tree`], [`remove_tree_reporting`]),
//! `mv`'s way to another volume ([`moving`]) and the platform parts ([`platform`]: modes, owners
//! and times through `std::os::sumi` on Sumi, and `std::os::unix` on the Mac; Sumi's services),
//! and the logic of the system tools ([`system`], [`bootlog`]) and of the network's ([`net`],
//! [`ping`], [`host`], [`nc`], [`fetch`]), and of [`ask`], [`open`], [`tell`] and [`security`].
//!
//! Exit statuses: 0 done, 1 a failure the tool reported, 2 a usage error (`grep` keeps its own:
//! 0 a line matched, 1 none did, 2 trouble; and [`ping`] BSD's).

#![cfg_attr(target_os = "sumi", feature(sumi_ext))]

use std::fs;
use std::io::{self, BufRead, BufReader, BufWriter, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Every tool's command line (`sumi_args::Spec`), also read by xtask for the completion files.
pub mod specs;
pub mod power;
#[cfg(target_os = "sumi")]
mod cloning;

pub mod platform;

/// How a listing shows what a name is: marks and colours (`ls -F`, `ls --color`).
pub mod look;

pub mod bootlog;
pub mod system;

/// `ps`'s rows (phase 7.6 Task 4c): host-tested; `ps` itself asks Sumi ([`platform`]).
pub mod ps;

/// What `net` and `ifconfig` share (phase 11 milestone 4): reading addresses and changes,
/// showing `netd`'s answers, and making a change.
pub mod net;

/// `mv` to another volume.
pub mod moving;

/// `ping` (phase 11 milestone 4): its command line, its texts and its run, host-tested over a
/// seam; the echo socket on Sumi.
pub mod ping;

/// `host`'s command line and texts.
pub mod host;

/// `nc` (phase 11 milestone 4): its command line, its texts, its run and the relay, host-tested
/// over any `Read` and `Write`; the sockets are the binary's.
pub mod nc;

/// What `ping`, `nc` and `fetch` read alike: a host, a port, a time limit.
pub use sumi_http::host_port;

/// What `nc` and `fetch` share: the words for network errors, and the addresses of a name; and
/// on Sumi the connection to `netd` of `ping`, `net` and `ifconfig`.
pub mod sockets;

/// HTTP/1.1, the client's side (phase 11 milestone 4): a library of its own, as `fetch` is not
/// the only one to need it.
pub use sumi_http as http;

/// The words a tool prints for an error (ruling L17).
pub use sumi_http::reason;

/// `fetch`: its command line, its output and its run over [`http`]; the sockets are the
/// binary's.
pub mod fetch;

/// `ask`: its command line and its run over `sumi_ai`'s models; the service is the binary's.
pub mod ask;

/// `open`: its command line, its question and its texts, host-tested over a seam; the desktop
/// on Sumi.
pub mod open;

/// `tell`: its command line, its output and its texts, host-tested over a seam; the desktop on
/// Sumi.
pub mod tell;

/// `security`: its command line, its list and its texts, host-tested over a seam; the desktop
/// on Sumi.
pub mod security;

mod desktop;

/// `passwd`'s passwords read past `std`'s stdin buffer into one zeroed when dropped (final
/// review M2); host-tested.
pub mod secret;

/// What `useradd`, `userdel` and `usermod` share on Sumi: the grant from `privd` and the one
/// request sent on it.
#[cfg(target_os = "sumi")]
pub mod account;

/// Why `rm` never removes `operand`, if it doesn't: `/` (the whole tree; any number of `/`s),
/// or a path whose last name, the `/`s that end it aside, is `.` or `..` (`a/./` too, which
/// `Path::components` would read as `a`).
#[must_use]
pub fn removal_refused(operand: &str) -> Option<&'static str> {
    let trimmed = operand.trim_end_matches('/');
    if trimmed.is_empty() {
        return (!operand.is_empty()).then_some("refusing to remove /");
    }
    let last = trimmed.rsplit('/').next().unwrap_or(trimmed);
    matches!(last, "." | "..").then_some("refusing to remove . or ..")
}

/// The error a tool reports for a folder where it needs a file: Sumi has no status for it
/// (ruling L17), so the tools check first.
#[must_use]
pub fn is_a_directory() -> io::Error {
    io::Error::from(ErrorKind::IsADirectory)
}

/// A running tool: its name, and whether it has reported a failure (its exit status).
pub struct Tool {
    /// Its name, the first word of its messages.
    pub name: &'static str,
    failed: bool,
}

impl Tool {
    /// The tool `name`.
    #[must_use]
    pub fn new(name: &'static str) -> Tool {
        Tool {
            name,
            failed: false,
        }
    }

    /// Reports `<tool>: <path>: <reason>` on standard error; the tool will exit 1.
    pub fn fail(&mut self, path: impl AsRef<Path>, e: &io::Error) {
        self.say(path, &reason(e));
    }

    /// Reports `<tool>: <path>: <what>` on standard error; the tool will exit 1.
    pub fn say(&mut self, path: impl AsRef<Path>, what: &str) {
        eprintln!("{}: {}: {what}", self.name, path.as_ref().display());
        self.failed = true;
    }

    /// Whether a failure was reported.
    #[must_use]
    pub fn failed(&self) -> bool {
        self.failed
    }

    /// The exit status: 1 if a failure was reported, else 0.
    #[must_use]
    pub fn status(&self) -> ExitCode {
        ExitCode::from(u8::from(self.failed))
    }

    /// Opens the input `operand` (`-` is standard input), reporting why not: a folder is `is a
    /// directory`.
    pub fn open(&mut self, operand: &str) -> Option<Box<dyn Read>> {
        if operand == "-" {
            return Some(Box::new(io::stdin()));
        }
        let opened = fs::metadata(operand).and_then(|m| {
            if m.is_dir() {
                Err(is_a_directory())
            } else {
                fs::File::open(operand)
            }
        });
        match opened {
            Ok(f) => Some(Box::new(f)),
            Err(e) => {
                self.fail(operand, &e);
                None
            }
        }
    }

    /// The input `operand` ([`Tool::open`]), to be read a line at a time.
    pub fn lines(&mut self, operand: &str) -> Option<LineReader> {
        self.open(operand).map(LineReader::new)
    }

    /// Reads all of the input `operand` ([`Tool::open`]), reporting why not. Only for the tools
    /// that cannot write before their input ends (`sort`, `tail`): the filters read a line at a
    /// time ([`Tool::lines`]).
    pub fn read_all(&mut self, operand: &str) -> Option<Vec<u8>> {
        let mut input = self.open(operand)?;
        let mut data = Vec::new();
        match input.read_to_end(&mut data) {
            Ok(_) => Some(data),
            Err(e) => {
                self.fail(operand, &e);
                None
            }
        }
    }
}

/// Ends the tool with a usage error (exit 2) if `parsed` has operands: for the tools that take
/// none (`id`, `clear`, …).
pub fn no_operands(spec: &sumi_args::Spec, parsed: &sumi_args::Parsed) {
    if !parsed.operands.is_empty() {
        spec.usage_error("too many operands");
    }
}

/// For `devctl`, `passwd` and `sudo` on the Mac, which has none of Sumi's services: says so and
/// gives exit 3 (something failed).
#[cfg(not(target_os = "sumi"))]
#[must_use]
pub fn only_on_sumi(name: &str) -> ExitCode {
    eprintln!("{name}: only on Sumi");
    ExitCode::from(3)
}

/// The operands, or `-` (standard input) if there are none.
#[must_use]
pub fn inputs(operands: &[String]) -> Vec<String> {
    if operands.is_empty() {
        vec!["-".into()]
    } else {
        operands.to_vec()
    }
}

/// The lines of `data`, without their `\n`; a last line without one is a line too.
pub fn lines(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let empty = data.is_empty();
    let data = data.strip_suffix(b"\n").unwrap_or(data);
    data.split(|&b| b == b'\n').filter(move |_| !empty)
}

/// An input read a line at a time (plan 7e Task 5, ruling T5-I2): a filter holds one line, not
/// its whole input, so it works on endless input (`yes | grep -q y` ends) and writes each line
/// as it comes.
pub struct LineReader {
    input: BufReader<Box<dyn Read>>,
    line: Vec<u8>,
}

impl LineReader {
    /// Reads `input` a line at a time.
    #[must_use]
    pub fn new(input: Box<dyn Read>) -> LineReader {
        LineReader {
            input: BufReader::with_capacity(64 * 1024, input),
            line: Vec::new(),
        }
    }

    /// The next line, without its `\n` (a last line without one is a line too), or `None` at
    /// the end. Before each read of the input, which may wait for a writer, it flushes `out`, so
    /// what was written so far reaches the next program in a pipeline while this one waits.
    pub fn next(&mut self, out: &mut Out) -> io::Result<Option<&[u8]>> {
        self.line.clear();
        loop {
            if self.input.buffer().is_empty() {
                out.flush();
            }
            let available = match self.input.fill_buf() {
                Ok(b) => b,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            if available.is_empty() {
                return Ok((!self.line.is_empty()).then_some(self.line.as_slice()));
            }
            if let Some(i) = available.iter().position(|&b| b == b'\n') {
                self.line.extend_from_slice(&available[..i]);
                self.input.consume(i + 1);
                return Ok(Some(self.line.as_slice()));
            }
            let n = available.len();
            self.line.extend_from_slice(available);
            self.input.consume(n);
        }
    }
}

/// Standard output, buffered. A write whose reader is gone ends the tool at once, quietly,
/// with 141 (as `std` does on Sumi, and as Unix's `SIGPIPE` would); any other write error is
/// reported and ends it with 1.
pub struct Out {
    name: &'static str,
    out: BufWriter<io::Stdout>,
}

impl Out {
    /// Standard output of the tool `name`.
    #[must_use]
    pub fn new(name: &'static str) -> Out {
        Out {
            name,
            out: BufWriter::with_capacity(32 * 1024, io::stdout()),
        }
    }

    /// Writes `bytes`.
    pub fn put(&mut self, bytes: &[u8]) {
        if let Err(e) = self.out.write_all(bytes) {
            self.broken(&e);
        }
    }

    /// Writes `bytes` and a newline.
    pub fn line(&mut self, bytes: &[u8]) {
        self.put(bytes);
        self.put(b"\n");
    }

    /// Writes what is buffered.
    pub fn flush(&mut self) {
        if let Err(e) = self.out.flush() {
            self.broken(&e);
        }
    }

    fn broken(&self, e: &io::Error) -> ! {
        if e.kind() == ErrorKind::BrokenPipe {
            std::process::exit(141);
        }
        eprintln!("{}: standard output: {}", self.name, reason(e));
        std::process::exit(1);
    }
}

impl Drop for Out {
    fn drop(&mut self) {
        self.flush();
    }
}

/// `names` in columns across `width` characters, filled down first (as `ls` lists on a
/// terminal): the lines, each name padded to the widest but the last of a line.
#[must_use]
pub fn columns(names: &[&str], width: usize) -> Vec<String> {
    let cells: Vec<(String, usize)> = names
        .iter()
        .map(|n| ((*n).to_owned(), n.chars().count()))
        .collect();
    columns_of(&cells, width)
}

/// [`columns`] of cells `(text, how many characters of it are seen)`: colour codes in a text
/// take no room.
#[must_use]
pub fn columns_of(cells: &[(String, usize)], width: usize) -> Vec<String> {
    let col = cells.iter().map(|(_, seen)| *seen).max().unwrap_or(0) + 2;
    let cols = (width / col).max(1);
    let rows = cells.len().div_ceil(cols);
    (0..rows)
        .map(|r| {
            let row: Vec<&(String, usize)> = (0..cols)
                .filter_map(|c| cells.get(c * rows + r))
                .collect();
            let mut line = String::new();
            for (i, (text, seen)) in row.iter().enumerate() {
                line.push_str(text);
                if i + 1 < row.len() {
                    line.push_str(&" ".repeat(col - seen));
                }
            }
            line
        })
        .collect()
}

/// Removes `path` and, if it is a folder, everything in it (a link is removed, not followed), and
/// goes on past a failure (`rm -r`, phase 7.6 Task 6): every failure is handed to `report` with
/// its path, the rest is removed, and a folder with something left in it is not tried (its own
/// "not empty" would only repeat what was reported). Whether everything was removed.
pub fn remove_tree_reporting(path: &Path, report: &mut dyn FnMut(&Path, &io::Error)) -> bool {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) => {
            report(path, &e);
            return false;
        }
    };
    if !meta.is_dir() {
        return match fs::remove_file(path) {
            Ok(()) => true,
            Err(e) => {
                report(path, &e);
                false
            }
        };
    }
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(e) => {
            report(path, &e);
            return false;
        }
    };
    let mut all = true;
    for entry in entries {
        match entry {
            Ok(entry) => all &= remove_tree_reporting(&entry.path(), report),
            Err(e) => {
                report(path, &e);
                all = false;
            }
        }
    }
    if !all {
        return false;
    }
    match fs::remove_dir(path) {
        Ok(()) => true,
        Err(e) => {
            report(path, &e);
            false
        }
    }
}

/// Copies the file or folder `from` to `to` (a folder with everything in it; `to` is made, or
/// filled if it is a folder already).
///
/// # Errors
///
/// The first failure, with the path it happened at.
pub fn copy_tree(from: &Path, to: &Path) -> Result<(), (PathBuf, io::Error)> {
    let meta = fs::metadata(from).map_err(|e| (from.to_path_buf(), e))?;
    if !meta.is_dir() {
        #[cfg(target_os = "sumi")]
        if cloning::copy(from, to, &meta).map_err(|e| (to.to_path_buf(), e))? {
            return Ok(());
        }
        return copy_file(from, to, &meta).map_err(|e| (to.to_path_buf(), e));
    }
    match fs::create_dir(to) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists && to.is_dir() => {}
        Err(e) => return Err((to.to_path_buf(), e)),
    }
    let mut entries = Vec::new();
    for entry in fs::read_dir(from).map_err(|e| (from.to_path_buf(), e))? {
        entries.push(entry.map_err(|e| (from.to_path_buf(), e))?.file_name());
    }
    entries.sort();
    for name in entries {
        copy_tree(&from.join(&name), &to.join(&name))?;
    }
    Ok(())
}

/// Copies the file `from` with its mode to `to`. What is there already is written over in its place:
/// it keeps its owner, and a program that has it open sees the new contents.
fn copy_file(from: &Path, to: &Path, meta: &fs::Metadata) -> io::Result<()> {
    // Something without an end, like a device, is refused by `fs::copy`.
    if meta.is_file() {
        return copy_opened(fs::File::open(from)?, from, to, meta);
    }
    fs::copy(from, to).map(drop)
}

/// [`copy_file`] for the file `from`, which is open as `source`.
fn copy_opened(source: impl Read, from: &Path, to: &Path, meta: &fs::Metadata) -> io::Result<()> {
    // A new file that failed is not tried in the other way: that could leave half of it.
    copy_new(source, to, meta).unwrap_or_else(|| fs::copy(from, to).map(drop))
}

/// Copies `from` to a new file. If that fails, half a file does not stay there under its name.
/// `None`: no new file could be made, and nothing was changed.
fn copy_new(mut from: impl Read, to: &Path, meta: &fs::Metadata) -> Option<io::Result<()>> {
    let new = fs::OpenOptions::new().write(true).create_new(true).open(to);
    let mut new = new.ok()?;
    let copied = io::copy(&mut from, &mut new).and_then(|_| match platform::mode(meta) {
        // `/boot` keeps none.
        0 => Ok(()),
        _ => new.set_permissions(meta.permissions()),
    });
    if copied.is_err() {
        let _ = fs::remove_file(to);
    }
    Some(copied)
}

/// Whether `inner` is `outer` or lies inside it, comparing their full paths (`fs::canonicalize`;
/// a missing `inner` by its parent's).
#[must_use]
pub fn inside(inner: &Path, outer: &Path) -> bool {
    let full = |p: &Path| {
        fs::canonicalize(p).ok().or_else(|| {
            let parent = match p.parent() {
                Some(d) if !d.as_os_str().is_empty() => d,
                _ => Path::new("."),
            };
            Some(fs::canonicalize(parent).ok()?.join(p.file_name()?))
        })
    };
    match (full(inner), full(outer)) {
        (Some(i), Some(o)) => i.starts_with(o),
        _ => false,
    }
}

/// Where `cp` or `mv` puts `source` for the destination `dest`: inside it, under the source's
/// own name, if `dest` is a folder; else `dest` itself.
#[must_use]
pub fn target(source: &Path, dest: &Path) -> PathBuf {
    match source.file_name() {
        Some(name) if dest.is_dir() => dest.join(name),
        _ => dest.to_path_buf(),
    }
}

/// Gives `each` every one of the `sources` with its [`target`], as `cp` and `mv` go through them.
///
/// With several, `dest` has to be a folder. If it goes away meanwhile, the next one must not get its
/// name, as the one after that would take the place of it. So each goes to a name in `dest`, and
/// nothing more is done once it is no folder.
pub fn each_target(
    tool: &mut Tool,
    sources: &[String],
    dest: &Path,
    each: &mut dyn FnMut(&mut Tool, &Path, &Path),
) {
    let several = sources.len() > 1;
    for source in sources {
        let source = Path::new(source);
        if !several {
            each(tool, source, &target(source, dest));
        } else if dest.is_dir() {
            // `.` and `..` have no name to give. They mean what is in them, and `dest` is meant.
            let name = source.file_name().unwrap_or(".".as_ref());
            each(tool, source, &dest.join(name));
        } else {
            tool.say(dest, "not a directory");
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of its own in the temporary one. The test removes it.
    fn folder(name: &str) -> PathBuf {
        let folder = format!("sumi-tools-{name}-{}", std::process::id());
        let folder = std::env::temp_dir().join(folder);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    /// Else the first file would get the name of the folder, and the second one would replace it.
    #[test]
    fn a_folder_that_goes_away_gives_its_name_to_no_file() {
        let folder = folder("goes");
        let dest = folder.join("dest");
        let sources = ["x/a", "b", "c"].map(str::to_owned);
        for goes_before in [0, 1, 2] {
            fs::create_dir_all(&dest).unwrap();
            let mut tool = Tool::new("mv");
            let mut told = Vec::new();
            if goes_before == 0 {
                fs::remove_dir(&dest).unwrap();
            }
            each_target(&mut tool, &sources, &dest, &mut |_, source, to| {
                told.push((source.to_path_buf(), to.to_path_buf()));
                if told.len() == goes_before {
                    fs::remove_dir(&dest).unwrap();
                }
            });
            let all = [("x/a", "a"), ("b", "b")].map(|(at, to)| (PathBuf::from(at), dest.join(to)));
            assert_eq!(told, all[..goes_before]);
            assert!(tool.failed());
        }
        fs::remove_dir_all(&folder).unwrap();
    }

    /// Also if the folder goes right after the look at it.
    #[test]
    fn several_sources_never_get_the_name_of_the_folder() {
        let folder = folder("several");
        let sources = ["a", "..", "."].map(str::to_owned);
        let mut tool = Tool::new("cp");
        each_target(&mut tool, &sources, &folder, &mut |_, _, to| {
            assert_ne!(to.as_os_str(), folder.as_os_str());
        });
        assert!(!tool.failed());
        // One source can get it, as it always could.
        let new = folder.join("new");
        each_target(&mut tool, &sources[..1], &new, &mut |_, _, to| {
            assert_eq!(to, new)
        });
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_folder_for_a_file_has_its_word() {
        assert_eq!(reason(&is_a_directory()), "is a directory");
    }

    /// A source that fails after its first bytes.
    struct Breaks(bool);

    impl Read for Breaks {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if std::mem::replace(&mut self.0, true) {
                return Err(ErrorKind::TimedOut.into());
            }
            buf[..4].copy_from_slice(b"half");
            Ok(4)
        }
    }

    #[test]
    fn a_copy_that_fails_leaves_no_half_file() {
        let folder = folder("half");
        let (new, old) = (folder.join("new"), folder.join("old"));
        fs::write(&old, "older").unwrap();
        let meta = fs::metadata(&old).unwrap();
        // With `old` as the source a second try would go well.
        let failed = copy_opened(Breaks(false), &old, &new, &meta);
        let taken = copy_new(Breaks(false), &old, &meta);
        let left = (new.exists(), fs::read_to_string(&old).unwrap());
        fs::remove_dir_all(&folder).unwrap();
        assert_eq!(failed.unwrap_err().kind(), ErrorKind::TimedOut);
        assert!(taken.is_none());
        assert_eq!(left, (false, "older".into()));
    }

    /// Task 5 M5: `rm` refuses `/` and a last `.` or `..`, however the path ends; other paths
    /// are its to try.
    #[test]
    fn removal_refuses_the_root_and_dots() {
        for root in ["/", "//", "///"] {
            assert_eq!(
                removal_refused(root),
                Some("refusing to remove /"),
                "{root}"
            );
        }
        for dots in [
            ".", "..", "./", "a/.", "a/./", "a/.//", "a/..", "/tmp/..", "/.", "/./",
        ] {
            assert_eq!(
                removal_refused(dots),
                Some("refusing to remove . or .."),
                "{dots}"
            );
        }
        for fine in ["", "a", "a/", "/tmp", ".a", "a/..b", "a.", "/tmp/x/"] {
            assert_eq!(removal_refused(fine), None, "{fine}");
        }
    }
}
