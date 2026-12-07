//! Launches the Sumi image in QEMU.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const OVMF_CODE: &str = "/opt/homebrew/share/qemu/edk2-x86_64-code.fd";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Serial on the terminal, display window open.
    Interactive,
    /// No display; used by the kernel test harness.
    Test,
}

/// Exit code QEMU reports when the kernel wrote `QemuExit::Success` to the debug-exit port.
const EXIT_SUCCESS: i32 = 33;

/// Result of a QEMU run. In `Interactive` mode `success` is true on exit code 0 or when the
/// timeout killed it; in `Test` mode only on exit code 33 (a timeout is a failure).
pub struct Status {
    pub success: bool,
    /// QEMU's real exit code (33/35 from the kernel's debug-exit); `None` if killed by the timeout.
    pub code: Option<i32>,
    /// Everything the kernel printed to the serial port (captured in `Test` mode only).
    pub output: String,
}

/// The number of cores QEMU gives the machine, but for the single-core test boot.
pub const CORES: u32 = 4;

/// The QEMU command shared by every mode (machine, serial, firmware, the ESP and the virtio
/// disk), for a machine with `cores` cores.
fn base_command(root: &Path, cores: u32) -> Command {
    let mut cmd = Command::new("qemu-system-x86_64");
    cmd.current_dir(root)
        .args([
            "-machine",
            "q35",
            "-cpu",
            "max",
            "-m",
            "512M",
            "-smp",
            &cores.to_string(),
            // Multi-threaded TCG: the vCPUs run truly in parallel on host threads, so races
            // between cores can show.
            "-accel",
            "tcg,thread=multi",
            "-no-reboot",
        ])
        .args(["-serial", "stdio"])
        .args(["-device", "isa-debug-exit,iobase=0xf4,iosize=0x04"])
        .args([
            "-drive",
            &format!("if=pflash,format=raw,readonly=on,file={OVMF_CODE}"),
        ])
        .args([
            "-drive",
            "if=pflash,format=raw,file=target/sumi/ovmf-vars.fd",
        ])
        // The ESP as an IDE disk that the firmware boots first, and the virtio disk always at
        // 00:03.0, without the legacy interface (modern virtio only).
        .args([
            "-drive",
            "if=none,id=esp,format=raw,file=fat:rw:target/sumi/esp",
        ])
        .args(["-device", "ide-hd,drive=esp,bootindex=0"])
        .args([
            "-drive",
            &format!("if=none,id=disk0,format=raw,file={DISK_IMAGE}"),
        ])
        .args([
            "-device",
            "virtio-blk-pci,drive=disk0,disable-legacy=on,addr=0x3",
        ]);
    cmd
}

/// The QEMU command for a boot check: [`base_command`] on `cores` cores, without a display.
pub fn headless_command(root: &Path, cores: u32) -> Command {
    let mut cmd = base_command(root, cores);
    cmd.args(["-display", "none"]);
    cmd
}

/// The virtio disk's image, relative to the workspace root (see `main::write_disk`).
pub const DISK_IMAGE: &str = "target/sumi/disk.img";

/// Boots headless with a QEMU monitor, waits `after` seconds, saves a PNG screendump of the
/// display to `out` and quits QEMU.
pub fn screenshot(root: &Path, out: &Path, after: u64) -> Result<(), String> {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;

    let out = if out.is_absolute() {
        out.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| e.to_string())?
            .join(out)
    };
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let _ = std::fs::remove_file(&out);
    let sock = root.join("target/sumi/monitor.sock");
    let _ = std::fs::remove_file(&sock);

    let mut cmd = base_command(root, CORES);
    cmd.args(["-display", "none"])
        .arg("-monitor")
        .arg(format!("unix:{},server,nowait", sock.display()))
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to start qemu: {e}"))?;
    let result = (|| {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut mon = loop {
            match UnixStream::connect(&sock) {
                Ok(s) => break s,
                Err(e) if Instant::now() >= deadline => {
                    return Err(format!("cannot connect to the QEMU monitor: {e}"));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        };
        mon.set_read_timeout(Some(Duration::from_millis(200)))
            .map_err(|e| e.to_string())?;
        std::thread::sleep(Duration::from_secs(after));
        mon.write_all(format!("screendump {} -f png\n", out.display()).as_bytes())
            .map_err(|e| e.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut sink = [0u8; 4096];
        while !out.exists() || std::fs::metadata(&out).map_or(true, |m| m.len() == 0) {
            let _ = mon.read(&mut sink); // drain monitor output; also paces the loop
            if Instant::now() >= deadline {
                return Err("screendump produced no file".into());
            }
        }
        // Give QEMU a moment to finish writing before quitting.
        std::thread::sleep(Duration::from_millis(500));
        let _ = mon.write_all(b"quit\n");
        Ok(())
    })();
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_file(&sock);
    result
}

pub fn run(
    root: &Path,
    mode: Mode,
    headless: bool,
    timeout: Option<u64>,
    cores: u32,
) -> Result<Status, String> {
    let mut cmd = base_command(root, cores);
    if mode == Mode::Test || headless {
        cmd.args(["-display", "none"]);
    }
    if mode == Mode::Test {
        cmd.stdin(Stdio::null()).stdout(Stdio::piped());
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to start qemu: {e}"))?;
    // Echo serial output as it arrives while keeping a copy for the caller.
    let reader = child.stdout.take().map(|out| {
        std::thread::spawn(move || {
            let mut captured = String::new();
            for line in BufReader::new(out).split(b'\n').map_while(Result::ok) {
                let line = String::from_utf8_lossy(&line).trim_end().to_owned();
                println!("{line}");
                captured.push_str(&line);
                captured.push('\n');
            }
            captured
        })
    });
    let finish = |reader: Option<std::thread::JoinHandle<String>>| {
        reader
            .map(|r| r.join().unwrap_or_default())
            .unwrap_or_default()
    };
    let deadline = timeout.map(|s| Instant::now() + Duration::from_secs(s));
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            let code = status.code();
            let success = if mode == Mode::Test {
                code == Some(EXIT_SUCCESS)
            } else {
                status.success()
            };
            return Ok(Status {
                success,
                code,
                output: finish(reader),
            });
        }
        if deadline.is_some_and(|d| Instant::now() >= d) {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(Status {
                success: mode != Mode::Test,
                code: None,
                output: finish(reader),
            });
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// One step of a boot check's script ([`run_until`]).
#[derive(Clone, Copy, Debug)]
pub enum Step<'a> {
    /// Wait for a log line with this tag (empty: any) whose message contains `text`.
    Expect { tag: &'a str, text: &'a str },
}

/// How many serial lines a failed boot check quotes.
const QUOTED_LINES: usize = 40;

/// How long a failed boot check keeps reading serial output for its quote.
const AFTER_FAILURE: Duration = Duration::from_secs(1);

/// Appends `line` to the last [`QUOTED_LINES`] lines.
fn keep(last: &mut VecDeque<String>, line: String) {
    if last.len() == QUOTED_LINES {
        last.pop_front();
    }
    last.push_back(line);
}

/// Removes ANSI escape sequences (`ESC [ … final byte`, and any other `ESC x` pair).
pub fn strip_ansi(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        if chars.next() == Some('[') {
            // Parameters and intermediates, up to the final byte (`@` to `~`).
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
        }
    }
    out
}

/// Splits a kernel log line (ANSI already stripped) into its tag and message: the line starts
/// with the seconds since boot (`  0.003`), then the tag, then the message (pre-flight F30).
/// `None` for any other line: the banner, the ktest harness, the panic report.
pub fn split_line(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start();
    let (time, rest) = line.split_once(' ')?;
    let (secs, millis) = time.split_once('.')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(secs) || !digits(millis) {
        return None;
    }
    let rest = rest.trim_start();
    let (tag, message) = rest.split_once(' ').unwrap_or((rest, ""));
    (!tag.is_empty()).then(|| (tag, message.trim()))
}

/// Whether the line matches `(tag, text)`: a log line with that tag (an empty tag: any) whose
/// message contains `text`. With an empty tag, a line that is not a log line matches on its
/// whole text.
fn matches(line: &str, tag: &str, text: &str) -> bool {
    match split_line(line) {
        Some((t, message)) => (tag.is_empty() || t == tag) && message.contains(text),
        None => tag.is_empty() && line.contains(text),
    }
}

/// Where a script stands after a line.
#[derive(Debug, PartialEq, Eq)]
enum Progress {
    Waiting,
    Done,
    Failed(String),
}

/// Walks a boot check's script over serial lines (the pure part of [`run_until`]).
struct Script<'a> {
    steps: &'a [Step<'a>],
    next: usize,
    fail_on: &'a [(&'a str, &'a str)],
}

impl<'a> Script<'a> {
    fn new(steps: &'a [Step<'a>], fail_on: &'a [(&'a str, &'a str)]) -> Self {
        Self {
            steps,
            next: 0,
            fail_on,
        }
    }

    /// Feeds one serial line (ANSI stripped).
    fn feed(&mut self, line: &str) -> Progress {
        if line.trim_start().starts_with("PANIC") {
            return Progress::Failed(format!("kernel panic: {}", line.trim()));
        }
        if let Some((tag, text)) = self
            .fail_on
            .iter()
            .find(|(tag, text)| matches(line, tag, text))
        {
            return Progress::Failed(format!("line matched ({tag:?}, {text:?}): {}", line.trim()));
        }
        if let Some(Step::Expect { tag, text }) = self.steps.get(self.next)
            && matches(line, tag, text)
        {
            self.next += 1;
        }
        self.progress()
    }

    fn progress(&self) -> Progress {
        if self.next == self.steps.len() {
            Progress::Done
        } else {
            Progress::Waiting
        }
    }

    /// The step the script waits for, for an error.
    fn waiting_for(&self) -> String {
        match self.steps.get(self.next) {
            Some(step) => format!("step {} {step:?}", self.next + 1),
            None => "nothing".into(),
        }
    }
}

/// Runs a boot check: starts `cmd` (a QEMU command, e.g. [`headless_command`]), streams its
/// serial output line by line (echoed, ANSI stripped for matching), and walks `script` in
/// order. Fails at once on a `PANIC` line or a line matching any `fail_on` `(tag, text)`, if
/// QEMU exits first, or after `timeout`; the error names the step it was waiting for and
/// quotes the last 40 lines. QEMU is killed when done.
pub fn run_until(
    mut cmd: Command,
    script: &[Step],
    fail_on: &[(&str, &str)],
    timeout: Duration,
) -> Result<(), String> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to start qemu: {e}"))?;
    let out = child.stdout.take().ok_or("qemu has no stdout")?;
    let (tx, rx) = mpsc::channel();
    // Ends when QEMU's stdout closes (it exited or was killed).
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(out).split(b'\n').map_while(Result::ok) {
            let line = String::from_utf8_lossy(&line).trim_end().to_owned();
            println!("{line}");
            if tx.send(strip_ansi(&line)).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + timeout;
    let mut script = Script::new(script, fail_on);
    let mut last: VecDeque<String> = VecDeque::with_capacity(QUOTED_LINES);
    let result = loop {
        if script.progress() == Progress::Done {
            break Ok(());
        }
        let left = deadline.saturating_duration_since(Instant::now());
        let line = match rx.recv_timeout(left) {
            Ok(line) => line,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                break Err(format!("timed out after {}s", timeout.as_secs()));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break Err("QEMU exited".into()),
        };
        let progress = script.feed(&line);
        keep(&mut last, line);
        if let Progress::Failed(why) = progress {
            // What follows a failure (a panic's message is on the next line) belongs in the
            // quote: keep reading for a moment.
            let until = Instant::now() + AFTER_FAILURE;
            while let Ok(line) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
                keep(&mut last, line);
            }
            break Err(why);
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    let _ = reader.join();
    result.map_err(|why| {
        let quoted: Vec<&str> = last.iter().map(String::as_str).collect();
        format!(
            "{why}, waiting for {}; the last {} lines:\n{}",
            script.waiting_for(),
            quoted.len(),
            quoted.join("\n")
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ansi_codes_are_stripped() {
        assert_eq!(
            strip_ansi("\x1b[90m  0.003\x1b[0m  heap     16 MiB  \x1b[32mok\x1b[0m"),
            "  0.003  heap     16 MiB  ok"
        );
        assert_eq!(
            strip_ansi("\x1b[38;2;200;30;40m\u{25A0}\x1b[0m Sumi"),
            "\u{25A0} Sumi"
        );
        assert_eq!(strip_ansi("plain"), "plain");
        assert_eq!(strip_ansi("cut \x1b["), "cut ");
    }

    #[test]
    fn log_lines_split_into_tag_and_message() {
        assert_eq!(
            split_line("  0.003  heap     16 MiB at 0xffffe00000000000          ok"),
            Some(("heap", "16 MiB at 0xffffe00000000000          ok"))
        );
        assert_eq!(
            split_line("123.456  mizu     hello from userspace"),
            Some(("mizu", "hello from userspace"))
        );
        assert_eq!(split_line("  1.000  kmain"), Some(("kmain", "")));
        assert_eq!(
            split_line("\u{25A0} Sumi 0.1.0  x86_64"),
            None,
            "the banner"
        );
        assert_eq!(split_line(""), None);
        assert_eq!(split_line("PANIC: boom"), None);
        assert_eq!(split_line("test a::b ... ok"), None);
        assert_eq!(split_line("1.2.3  tag  x"), None);
    }

    const SCRIPT: &[Step] = &[
        Step::Expect {
            tag: "initrd",
            text: "files",
        },
        Step::Expect {
            tag: "mizu",
            text: "hello",
        },
    ];

    #[test]
    fn script_walks_in_order() {
        let mut s = Script::new(SCRIPT, &[]);
        assert_eq!(
            s.feed("  0.100  mizu     hello"),
            Progress::Waiting,
            "not yet"
        );
        assert_eq!(
            s.feed("  0.200  echo     initrd files"),
            Progress::Waiting,
            "wrong tag"
        );
        assert_eq!(
            s.feed("  0.300  initrd   3 files, 9 KiB  ok"),
            Progress::Waiting
        );
        assert!(s.waiting_for().starts_with("step 2"));
        assert_eq!(
            s.feed("  0.400  mizu     hello from userspace"),
            Progress::Done
        );
    }

    #[test]
    fn script_fails_on_panic_and_fail_on() {
        let mut s = Script::new(SCRIPT, &[]);
        assert!(matches!(
            s.feed("PANIC: oops at x.rs:1"),
            Progress::Failed(_)
        ));
        let fail_on: &[(&str, &str)] = &[("kmain", "ended with"), ("", "still holds")];
        let mut s = Script::new(SCRIPT, fail_on);
        assert_eq!(
            s.feed("  1.000  kmain    mizu: exited with 0"),
            Progress::Waiting
        );
        assert!(matches!(
            s.feed("  1.000  kmain    mizu: ended with Killed"),
            Progress::Failed(_)
        ));
        let mut s = Script::new(SCRIPT, fail_on);
        assert!(matches!(
            s.feed("  1.000  bunchin  job still holds 3 pages"),
            Progress::Failed(_)
        ));
    }
}
