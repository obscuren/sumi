//! The login and fude boots' eyes in the sessions (plan 7d Task 4). Nothing in a session holds
//! a log handle (invariant A4), so `sessiontest` appends what it answers to
//! `/tmp/sessiontest.<user>.out` (ruling K22), and this service, started by `init` with a log
//! handle and a view of `/boot`, `/tmp` and `/svc/log`, logs each new line of those files as
//! `checker  <line>` (it looks every 200 ms). Every other `/tmp/*.out` (what a command typed
//! into Fude wrote, plan 7e ruling L24) is logged as `checker  <file>: <line>`; a file that no
//! longer starts with what was read (`>` truncated it and wrote it again) is read again from
//! its start.
//!
//! On a line `logcheck` it reads the system log from `/svc/log` (served by the log screen, which
//! keeps the boot's records): if no record is tagged `sessiontest`, `fakelogin` or
//! `loginprobe` (no program of a session reached the log: spec §21 "F12 sees a system log line
//! and not a session's"), it logs `no session records`, else `FAILED: a record of <tag>`; and
//! the same read must hold `logind`'s `test logged in` line (the read sees the log), else it
//! logs `log incomplete`. Both `FAILED` and `log incomplete` are fail-on lines of the boot.
//!
//! At start it logs where it was placed (`loaded at 0x… stack 0x… heap 0x…`: phase 7.5b Task 3,
//! for the check that two boots place it apart), then reads the boot module's installation pin
//! (`/boot/etc/install.pin`, KuraFS 6M-1b) with `sumi_install::Pin::decode`, which takes only
//! the three lines xtask writes: `install pin parses: arch <name>`, or `FAILED: install pin: …`
//! if it is missing or anything else.
//!
//! Exit codes: 1 the log handle is missing.

use std::collections::BTreeMap;
use std::process::ExitCode;
use std::time::Duration;

use sumi_abi::LogRecord;
use sumi_proto::header::Header;
use sumi_proto::log::{Read as LogRead, ReadReply};
use sumi_rt::supervise::StatusName;
use sumi_rt::{Handle, bootstrap, call, deadline_after, debug_format, handle_close, ns};

const SECOND: u64 = 1_000_000_000;
const POLL: Duration = Duration::from_millis(200);
const LOG: &str = "/svc/log";
/// The tags no record may have: the programs of the login boot's sessions.
const SESSION_TAGS: &[&str] = &["sessiontest", "fakelogin", "loginprobe"];

/// Reads the whole system log the log screen keeps: the records, as `(tag, text)`.
fn read_log() -> Result<Vec<(String, String)>, String> {
    let view = ns::root().ok_or("no namespace")?;
    let opened = ns::open_wait(view, LOG, 0, deadline_after(10 * SECOND));
    let _ = handle_close(view);
    let (conn, _) = opened.map_err(|s| format!("{LOG}: {}", StatusName(s)))?;
    let mut records = Vec::new();
    let mut from = 0;
    let read = (|| loop {
        let mut request = vec![0u8; 64];
        let n = LogRead {
            from_seq: from,
            max_bytes: 60 * 1024,
        }
        .encode(&mut request)
        .map_err(|s| format!("Read: {}", StatusName(s)))?;
        request.truncate(n);
        let mut reply = vec![0u8; sumi_abi::MSG_MAX_BYTES];
        let info = call(
            conn,
            &mut request,
            &[],
            &mut reply,
            &mut [],
            deadline_after(10 * SECOND),
        )
        .map_err(|e| format!("{LOG}: {e:?}"))?;
        reply.truncate(info.bytes as usize);
        let got = ReadReply::decode(&reply).map_err(|_| {
            let status = Header::decode(&reply).map_or_else(|s| s, |h| h.status);
            format!("Read answered {}", StatusName(status))
        })?;
        let mut rest = got.records;
        let mut last = None;
        while let Some((record, size)) = LogRecord::parse(rest) {
            records.push((record.tag.to_string(), record.text.to_string()));
            last = Some(record.seq);
            rest = &rest[size..];
        }
        match last {
            Some(seq) => from = seq + 1,
            None => return Ok::<(), String>(()),
        }
    })();
    let _ = handle_close(conn);
    read.map(|()| records)
}

/// `logcheck`.
fn log_check(log: Handle) {
    let records = match read_log() {
        Ok(r) => r,
        Err(why) => {
            let _ = debug_format(log, format_args!("FAILED: {why}"));
            return;
        }
    };
    match records
        .iter()
        .find(|(tag, _)| SESSION_TAGS.contains(&tag.as_str()))
    {
        Some((tag, text)) => {
            let _ = debug_format(log, format_args!("FAILED: a record of {tag}: {text}"));
        }
        None => {
            let _ = debug_format(log, format_args!("no session records"));
        }
    }
    if !records
        .iter()
        .any(|(tag, text)| tag == "logind" && text.contains("test logged in"))
    {
        let _ = debug_format(log, format_args!("log incomplete"));
    }
}

/// The out files in /tmp: what was read of each (`seen`), and its last line while unfinished.
fn poll(
    log: Handle,
    seen: &mut BTreeMap<String, Vec<u8>>,
    pending: &mut BTreeMap<String, Vec<u8>>,
) {
    let Ok(entries) = std::fs::read_dir("/tmp") else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".out") {
            continue;
        }
        // `sessiontest`'s lines as they are (7d's boot expects them so), others named.
        let prefix = if name.starts_with("sessiontest.") {
            String::new()
        } else {
            format!("{name}: ")
        };
        // The whole file each time (they are small): one that no longer starts with what was
        // read was truncated and written again (`>`), even to the same length or longer, and
        // its lines are new.
        let Ok(content) = std::fs::read(format!("/tmp/{name}")) else {
            continue;
        };
        let before = seen.entry(name.clone()).or_default();
        if !content.starts_with(before) {
            before.clear();
            pending.remove(&name);
        }
        let new = content[before.len()..].to_vec();
        *before = content;
        let partial = pending.entry(name).or_default();
        partial.extend_from_slice(&new);
        while let Some(end) = partial.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = partial.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line[..end]).into_owned();
            let _ = debug_format(log, format_args!("{prefix}{line}"));
            if prefix.is_empty() && line == "logcheck" {
                log_check(log);
            }
        }
    }
}

/// Logs where this program was placed, once (phase 7.5b Task 3, invariant M9): its image (the
/// file's own header, `__ehdr_start`, at the base the kernel chose), its main stack (the page of
/// a local) and its heap (the page of a block from it), as
/// `loaded at 0x<image> stack 0x<page> heap 0x<page>`. Every one is at a random place, so
/// `cargo xtask test` checks that no two of the login image's boots logged the same
/// (`addresses_differ_across_boots`). Only this test program says where it is: the kernel logs
/// no address.
fn log_addresses(log: Handle) {
    unsafe extern "C" {
        /// The file's ELF header, the first byte of its image (the linker defines it).
        static __ehdr_start: u8;
    }
    const PAGE: usize = !0xfff;
    let image = (&raw const __ehdr_start).addr();
    let local = 0u8;
    let stack = std::hint::black_box(&local) as *const u8 as usize & PAGE;
    let block = Box::new(0u64);
    let heap = std::hint::black_box(&*block) as *const u64 as usize & PAGE;
    let _ = debug_format(
        log,
        format_args!("loaded at {image:#x} stack {stack:#x} heap {heap:#x}"),
    );
}

/// The boot module's installation pin (KuraFS 6M-1b; invariant K-R1): logs whether
/// `/boot/etc/install.pin` is there and parses strictly. The rescue storage
/// service uses the same decoder before examining installation media.
fn log_install_pin(log: Handle) {
    let path = format!("/boot/{}", sumi_install::PIN_PATH);
    match std::fs::read(&path) {
        Ok(bytes) => match sumi_install::Pin::decode(&bytes) {
            Ok(pin) => {
                let _ = debug_format(
                    log,
                    format_args!("install pin parses: arch {}", pin.arch.name()),
                );
            }
            Err(e) => {
                let _ = debug_format(log, format_args!("FAILED: install pin: {path}: {e:?}"));
            }
        },
        Err(e) => {
            let _ = debug_format(log, format_args!("FAILED: install pin: {path}: {e}"));
        }
    }
}

fn main() -> ExitCode {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return ExitCode::from(1);
    };
    log_addresses(log);
    log_install_pin(log);
    let mut seen = BTreeMap::new();
    let mut pending = BTreeMap::new();
    loop {
        poll(log, &mut seen, &mut pending);
        std::thread::sleep(POLL);
    }
}
