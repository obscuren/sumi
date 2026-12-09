//! `bootlog`: the log's table, filtered (the records come from `/svc/log`, only on Sumi).

mod common;
use common::{Dir, run};
use sumi_abi::{LOG_ERROR, LOG_INFO, LOG_OK, LOG_WARN, LogRecordView};
use tools::bootlog::{BootLog, Level, panic_text};

const BOOTLOG: &str = env!("CARGO_BIN_EXE_bootlog");

/// Records `seqs` in the kernel's wire form, one of each level in turn (`info`, `ok`, `warn`,
/// `error`), text `record <seq>`.
fn records(seqs: impl Iterator<Item = u64>) -> Vec<u8> {
    let mut out = Vec::new();
    for seq in seqs {
        let level = [LOG_INFO, LOG_OK, LOG_WARN, LOG_ERROR][(seq % 4) as usize];
        let text = format!("record {seq}");
        let view = LogRecordView {
            seq,
            time_ns: 1_500_000_000 + seq,
            pid: 4,
            app: 0,
            level,
            tag: "logind",
            text: &text,
        };
        let at = out.len();
        out.resize(at + view.size(), 0);
        view.encode(&mut out[at..]).unwrap();
    }
    out
}

#[test]
fn bootlog_help_and_usage() {
    common::help_and_usage(BOOTLOG, "bootlog");
    let r = run(BOOTLOG, &Dir::new(), &["--level", "info"], "");
    assert_eq!(r.code, 2, "{r:?}");
    assert!(
        r.stderr.starts_with("bootlog: --level is warn or error\n"),
        "{r:?}"
    );
    let r = run(BOOTLOG, &Dir::new(), &["--since", "x"], "");
    assert_eq!(r.code, 2, "{r:?}");
    assert!(
        r.stderr
            .starts_with("bootlog: --since needs a sequence number\n"),
        "{r:?}"
    );
}

/// Ruling L18: the screen's rows, ended by `\n` (so `grep ' ok$'` matches the `ok` rows);
/// `--level warn` keeps `warn` and `error` and never `ok` (whose number is above `warn`'s),
/// `--level error` only `error`; no colour codes unless asked.
#[test]
fn bootlog_filters_level() {
    let bytes = records(0..8);
    let all = BootLog::new(Level::All, 0, false).rows(&bytes);
    let lines: Vec<&str> = all.lines().collect();
    assert_eq!(lines.len(), 8, "{all}");
    assert!(!all.contains('\r') && !all.contains('\x1b'), "{all:?}");
    assert!(
        lines[0].starts_with("    1.500  logind   record 0"),
        "{all}"
    );
    assert_eq!(lines.iter().filter(|l| l.ends_with(" ok")).count(), 2);
    assert!(
        lines[2].ends_with(" warn") && lines[3].ends_with(" error"),
        "{all}"
    );
    let warn = BootLog::new(Level::Warn, 0, false).rows(&bytes);
    let texts: Vec<&str> = warn.lines().collect();
    assert_eq!(texts.len(), 4, "{warn}");
    assert!(
        texts
            .iter()
            .all(|l| l.ends_with(" warn") || l.ends_with(" error"))
    );
    assert!(!texts.iter().any(|l| l.ends_with(" ok")));
    let error = BootLog::new(Level::Error, 0, false).rows(&bytes);
    assert_eq!(error.lines().count(), 2, "{error}");
    assert!(error.lines().all(|l| l.ends_with(" error")));
    // In colour the words are the screen's.
    let colour = BootLog::new(Level::Error, 0, true).rows(&bytes);
    assert!(colour.contains("\x1b[31merror\x1b[0m\n"), "{colour:?}");
    assert_eq!(Level::parse("warn"), Some(Level::Warn));
    assert_eq!(Level::parse("error"), Some(Level::Error));
    assert_eq!(Level::parse("ok"), None);
}

/// Records the log no longer holds show as the screen shows them, whatever the level; read in
/// parts, the rows are the same; `--since` starts there.
#[test]
fn bootlog_gaps_parts_and_since() {
    let mut log = BootLog::new(Level::Warn, 0, false);
    let first = log.rows(&records(4..8));
    assert_eq!(first.lines().next(), Some("  4 lines dropped"), "{first}");
    let next = log.rows(&records(8..12));
    assert_eq!(next.lines().count(), 2, "{next}");
    let later = log.rows(&records(20..24));
    assert_eq!(later.lines().next(), Some("  8 lines dropped"), "{later}");
    let mut since = BootLog::new(Level::All, 6, false);
    assert_eq!(since.rows(&records(6..8)).lines().count(), 2);
    // A process logging under a kernel tag shows as `tag:pid`, as on the screen.
    let mut tags = BootLog::new(Level::All, 0, false);
    let kmain = LogRecordView {
        seq: 0,
        time_ns: 0,
        pid: 9,
        app: 0,
        level: LOG_INFO,
        tag: "kmain",
        text: "x",
    };
    let mut buf = vec![0u8; kmain.size()];
    kmain.encode(&mut buf).unwrap();
    assert!(tags.rows(&buf).contains("kmain:9"));
}

/// Ruling L19: no report says so; a report of the kept area's whole size says it was cut.
#[test]
fn bootlog_panic_report() {
    assert_eq!(panic_text(""), "no panic report\n");
    assert_eq!(panic_text("what  boom\n"), "what  boom\n");
    assert_eq!(panic_text("no newline"), "no newline\n");
    let full = "x".repeat(sumi_abi::PANIC_REPORT_MAX);
    let text = panic_text(&full);
    assert!(
        text.ends_with("\nbootlog: the kept report was cut at 4064 bytes\n"),
        "{}",
        &text[text.len() - 80..]
    );
}
