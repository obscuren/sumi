//! What the tools' host tests share: a temporary folder, and running a tool in it.

#![allow(dead_code)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

/// A folder of its own for a test, removed when dropped.
pub struct Dir(PathBuf);

impl Dir {
    /// A new, empty folder.
    pub fn new() -> Dir {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        // Relaxed: only the numbers' uniqueness matters.
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sumi-tools-{}-{n}-{}",
            std::process::id(),
            std::thread::current()
                .name()
                .unwrap_or("t")
                .replace("::", "-")
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Dir(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Writes the file `name` (making its folders).
    pub fn file(&self, name: &str, contents: &str) -> PathBuf {
        let path = self.0.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, contents).unwrap();
        path
    }

    /// Makes the folder `name` (and its parents).
    pub fn folder(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    /// The contents of the file `name`.
    pub fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.0.join(name)).unwrap()
    }

    pub fn exists(&self, name: &str) -> bool {
        self.0.join(name).symlink_metadata().is_ok()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What a tool did.
#[derive(Debug)]
pub struct Ran {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Runs the tool `bin` with `args` in the folder `dir`, `stdin` as its input.
pub fn run(bin: &str, dir: &Dir, args: &[&str], stdin: &str) -> Ran {
    let mut child = Command::new(bin)
        .args(args)
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let data = stdin.as_bytes().to_vec();
    let writer = std::thread::spawn(move || {
        let _ = input.write_all(&data);
    });
    let out = child.wait_with_output().unwrap();
    writer.join().unwrap();
    Ran {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

/// Runs `bin` and expects exit 0 and nothing on stderr; its stdout.
pub fn ok(bin: &str, dir: &Dir, args: &[&str], stdin: &str) -> String {
    let r = run(bin, dir, args, stdin);
    assert_eq!((r.code, r.stderr.as_str()), (0, ""), "{args:?}: {r:?}");
    r.stdout
}

/// Every tool answers `--help` with its usage on stdout and exit 0, and a flag it does not
/// know with a usage error: exit 2 and its usage line on stderr.
pub fn help_and_usage(bin: &str, name: &str) {
    let dir = Dir::new();
    let help = ok(bin, &dir, &["--help"], "");
    assert!(help.starts_with(&format!("Usage: {name} ")), "{help}");
    let r = run(bin, &dir, &["--no-such-flag"], "");
    assert_eq!(r.code, 2, "{r:?}");
    assert!(
        r.stderr.starts_with(&format!(
            "{name}: unknown option --no-such-flag\nUsage: {name} "
        )),
        "{r:?}"
    );
    assert_eq!(r.stdout, "");
}

/// Starts `bin` with `args`, writes `first` to its standard input and keeps that open: the
/// first line it writes (without its `\n`), if one comes within 5 s, before its input ends. (A
/// filter that holds its output until the end of its input gives `None`.)
#[allow(dead_code)]
pub fn first_line_while_open(bin: &str, args: &[&str], first: &str) -> Option<String> {
    use std::io::BufRead;
    let mut child = Command::new(bin)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(first.as_bytes()).unwrap();
    stdin.flush().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = std::io::BufReader::new(stdout).read_line(&mut line);
        let _ = tx.send(line);
    });
    let got = rx.recv_timeout(std::time::Duration::from_secs(5)).ok();
    // Only now does the input end.
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    got.map(|l| l.trim_end_matches('\n').to_owned())
}

/// Starts `bin` with `args` and writes `line` to its standard input again and again, without
/// end (as `yes` does): its exit code, if it ends by itself within 5 s.
#[allow(dead_code)]
pub fn code_on_endless_input(bin: &str, args: &[&str], line: &str) -> Option<i32> {
    let mut child = Command::new(bin)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let chunk = line.repeat(1024);
    std::thread::spawn(move || while stdin.write_all(chunk.as_bytes()).is_ok() {});
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_secs(5) {
        if let Some(status) = child.try_wait().unwrap() {
            return status.code();
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}
