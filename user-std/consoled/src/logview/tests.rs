use sumi_abi::{LOG_ERROR, LOG_INFO, LOG_OK, LOG_WARN, LogRecord, LogRecordView};

use super::*;

/// One record in the kernel's wire form.
fn wire(seq: u64, pid: u64, level: u8, tag: &str, text: &str) -> Vec<u8> {
    let view = LogRecordView {
        seq,
        time_ns: 843_002_000_000 + seq,
        pid,
        app: 0,
        level,
        tag,
        text,
    };
    let mut out = vec![0u8; view.size()];
    view.encode(&mut out).unwrap();
    out
}

fn many(seqs: impl Iterator<Item = u64>, level: u8) -> Vec<u8> {
    seqs.flat_map(|s| wire(s, 5, level, "apps", "line"))
        .collect()
}

/// The text without its colour codes.
fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[test]
fn log_view_reports_gaps() {
    let mut v = LogView::new(10_000);
    let first = plain(&v.feed(&many(0..=10, LOG_INFO)));
    assert!(
        !first.contains("dropped"),
        "the first read has no gap: {first}"
    );
    let text = plain(&v.feed(&many(600..=700, LOG_INFO)));
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0].trim(), "589 lines dropped");
    assert_eq!(lines.len(), 1 + 101);
    // One line dropped says so in the singular; consecutive records say nothing.
    let text = plain(&v.feed(&many(702..=702, LOG_INFO)));
    assert_eq!(text.lines().next().unwrap().trim(), "1 line dropped");
    let text = plain(&v.feed(&many(703..=703, LOG_INFO)));
    assert_eq!(text.lines().count(), 1);
    // The gap stays in the replay, in place.
    let all = plain(&v.replay());
    assert!(all.contains("589 lines dropped"));
}

/// Sequences start at 0 (B10), so a first read that starts later missed records: after a
/// `logscreen` restart, or a boot of more than the ring's 512 records (T6-M4, spec §7.3).
#[test]
fn the_first_read_reports_a_gap() {
    let mut v = LogView::new(10_000);
    let text = plain(&v.feed(&many(600..=601, LOG_INFO)));
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0].trim(), "600 lines dropped");
    assert_eq!(lines.len(), 1 + 2);
    let mut v = LogView::new(10_000);
    let text = plain(&v.feed(&many(0..=1, LOG_INFO)));
    assert!(
        !text.contains("dropped"),
        "from 0 nothing is missed: {text}"
    );
}

#[test]
fn table_columns() {
    let mut v = LogView::new(100);
    let mut r = wire(0, 5, LOG_WARN, "apps", "echo crashed …");
    let text = v.feed(&r);
    let line = plain(&text);
    let line = line.trim_end_matches("\r\n");
    assert!(
        line.starts_with("  843.002  apps     echo crashed …"),
        "{line:?}"
    );
    assert_eq!(line.chars().count(), 74 + 4, "the word is at column 74");
    assert_eq!(line.chars().skip(74).collect::<String>(), "warn");
    // Colours: the time in ANSI 8, the word by level, a reset after each.
    assert!(text.starts_with("\x1b[90m"));
    assert!(text.contains("\x1b[33mwarn\x1b[0m"));
    r = wire(1, 5, LOG_ERROR, "apps", "boom");
    assert!(v.feed(&r).contains("\x1b[31merror\x1b[0m"));
    r = wire(2, 5, LOG_OK, "apps", "up");
    let ok = v.feed(&r);
    assert!(ok.contains("\x1b[32mok\x1b[0m"));
    assert_eq!(plain(&ok).trim_end().chars().count(), 74 + 2);
    // No status word for an info record; a message past column 74 keeps its word after a space.
    let info = plain(&v.feed(&wire(3, 5, LOG_INFO, "apps", "hello")));
    assert_eq!(info.trim_end(), "  843.002  apps     hello");
    let long = "x".repeat(100);
    let line = plain(&v.feed(&wire(4, 5, LOG_WARN, "apps", &long)));
    assert!(line.trim_end().ends_with(" warn"), "{line:?}");
    // A tag longer than eight columns pushes the message over rather than being cut.
    let line = plain(&v.feed(&wire(5, 5, LOG_INFO, "longertag", "m")));
    assert_eq!(line.trim_end(), "  843.002  longertag m");
}

#[test]
fn control_characters_never_reach_the_screen() {
    let mut v = LogView::new(100);
    let text = v.feed(&wire(0, 5, LOG_INFO, "a\x1b[2Jb", "t\x1b]0;x\x07\u{9b}ok"));
    let body = text.trim_start_matches("\x1b[90m");
    // Only our own colour codes remain: every ESC is followed by `[` and a code we wrote.
    assert_eq!(plain(&text).chars().filter(|c| c.is_control()).count(), 2); // CR LF
    assert!(!body.contains("\x1b]"));
    assert!(!body.contains('\u{9b}'));
}

#[test]
fn filter_cycles() {
    let mut v = LogView::new(100);
    assert_eq!(v.filter(), Filter::All);
    let mut bytes = Vec::new();
    for (seq, level) in [(0, LOG_INFO), (1, LOG_WARN), (2, LOG_ERROR), (3, LOG_OK)] {
        bytes.extend(wire(seq, 5, level, "apps", &format!("level {level}")));
    }
    v.feed(&bytes);
    assert_eq!(plain(&v.replay()).lines().count(), 4);
    v.cycle_filter();
    assert_eq!(v.filter(), Filter::WarnError);
    let shown = plain(&v.replay());
    assert_eq!(shown.lines().count(), 2);
    assert!(shown.contains("level 2") && shown.contains("level 3"));
    assert!(v.footer().contains("warnings and errors"));
    v.cycle_filter();
    assert_eq!(v.filter(), Filter::Error);
    assert_eq!(plain(&v.replay()).lines().count(), 1);
    assert!(v.footer().contains("errors"));
    // New records follow the filter too.
    assert_eq!(v.feed(&wire(4, 5, LOG_WARN, "apps", "w")), "");
    assert!(!v.feed(&wire(5, 5, LOG_ERROR, "apps", "e")).is_empty());
    v.cycle_filter();
    assert_eq!(v.filter(), Filter::All);
    assert!(v.footer().contains("all"));
}

#[test]
fn unseen_counts_while_not_in_front() {
    let mut v = LogView::new(100);
    // At the start the screen is not in front: boot warnings count (ruling H9).
    v.feed(&wire(1, 0, LOG_WARN, "boot", "a warning"));
    v.feed(&wire(2, 5, LOG_INFO, "apps", "info"));
    v.feed(&wire(3, 5, LOG_ERROR, "apps", "an error"));
    v.feed(&wire(4, 5, LOG_OK, "apps", "ok does not count"));
    assert_eq!(v.unseen(), 2);
    v.set_front(true);
    assert_eq!(v.unseen(), 0);
    v.feed(&wire(5, 5, LOG_WARN, "apps", "seen at once"));
    assert_eq!(v.unseen(), 0);
    v.set_front(false);
    v.feed(&wire(6, 5, LOG_WARN, "apps", "w"));
    assert_eq!(v.unseen(), 1);
    // The filter does not change the count.
    v.cycle_filter();
    v.cycle_filter();
    v.feed(&wire(7, 5, LOG_WARN, "apps", "w"));
    assert_eq!(v.unseen(), 2);
}

/// A process named like a kernel tag shows as `tag:pid` (ruling H10): the kernel's own
/// lines stay unforgeable.
#[test]
fn kernel_tag_not_forgeable() {
    let mut v = LogView::new(100);
    let kernel = plain(&v.feed(&wire(0, 0, LOG_INFO, "kmain", "booted")));
    assert!(
        kernel.starts_with("  843.002  kmain    booted"),
        "{kernel:?}"
    );
    let forged = plain(&v.feed(&wire(1, 9, LOG_INFO, "kmain", "booted")));
    assert!(
        forged.starts_with("  843.002  kmain:9  booted"),
        "{forged:?}"
    );
    // Any tag the kernel has used, not only `kmain`.
    v.feed(&wire(2, 0, LOG_OK, "mem", "heap"));
    let forged = plain(&v.feed(&wire(3, 12, LOG_INFO, "mem", "x")));
    assert!(forged.contains(" mem:12 "), "{forged:?}");
    // A process with an ordinary name shows only its tag.
    let plain_proc = plain(&v.feed(&wire(4, 12, LOG_INFO, "apps", "x")));
    assert!(plain_proc.contains("  apps     x"));
    // `kmain` is known before the kernel has logged under it.
    let mut fresh = LogView::new(100);
    let forged = plain(&fresh.feed(&wire(0, 3, LOG_INFO, "kmain", "x")));
    assert!(forged.contains("kmain:3"), "{forged:?}");
    // The replay keeps the verdict.
    assert!(plain(&v.replay()).contains("kmain:9"));
}

#[test]
fn keeps_only_the_newest_records() {
    let mut v = LogView::new(50);
    v.feed(&many(1..=200, LOG_INFO));
    assert_eq!(v.len(), 50);
    let (next, bytes) = v.read(0, 60 * 1024);
    let seqs = seqs(&bytes);
    assert_eq!(seqs.first(), Some(&151));
    assert_eq!(seqs.last(), Some(&200));
    assert_eq!(next, 201);
}

fn seqs(mut bytes: &[u8]) -> Vec<u64> {
    let mut out = Vec::new();
    while let Some((r, n)) = LogRecord::parse(bytes) {
        out.push(r.seq);
        bytes = &bytes[n..];
    }
    assert!(bytes.is_empty(), "whole records only");
    out
}

#[test]
fn serves_records_from_a_sequence_number() {
    let mut v = LogView::new(1_000);
    v.feed(&many(1..=10, LOG_INFO));
    v.feed(&many(600..=700, LOG_INFO));
    // From the middle of the first run; the gap is not a record.
    let (next, bytes) = v.read(8, 1 << 20);
    assert_eq!(
        seqs(&bytes),
        [8, 9, 10].into_iter().chain(600..=700).collect::<Vec<_>>()
    );
    assert_eq!(next, 701);
    // Nothing at or after the next: nothing, and the number stays.
    assert_eq!(v.read(701, 4096), (701, Vec::new()));
    assert_eq!(v.read(9_999, 4096), (9_999, Vec::new()));
    // `max_bytes` bounds it, in whole records, and `next_seq` follows the last one returned.
    let one = wire(1, 5, LOG_INFO, "apps", "line").len();
    let (next, bytes) = v.read(1, (3 * one + one / 2) as u32);
    assert_eq!(seqs(&bytes), [1, 2, 3]);
    assert_eq!(next, 4);
    // Too small for a record: nothing, the same number.
    assert_eq!(v.read(1, (one - 1) as u32), (1, Vec::new()));
    assert_eq!(v.read(1, 0), (1, Vec::new()));
    // At most 60 KiB whatever is asked.
    let mut big = LogView::new(5_000);
    big.feed(&many(1..=3_000, LOG_INFO));
    let (_, bytes) = big.read(0, u32::MAX);
    assert!(bytes.len() <= 60 * 1024);
    assert_eq!(seqs(&bytes).len(), 60 * 1024 / one);
}

#[test]
fn garbage_and_cut_input_do_not_break_the_view() {
    let mut v = LogView::new(100);
    let good = wire(1, 5, LOG_INFO, "apps", "hello");
    // A buffer cut anywhere yields whole records or nothing.
    for cut in 0..good.len() {
        let mut v = LogView::new(100);
        assert_eq!(v.feed(&good[..cut]), "");
        assert_eq!(v.len(), 0);
    }
    // Seeded random bytes: never a panic, never an unbounded loop.
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    for _ in 0..10_000 {
        let mut bytes = Vec::new();
        for _ in 0..(x % 200) {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            bytes.push(x as u8);
        }
        v.feed(&bytes);
    }
    assert!(v.len() <= 100);
}

#[test]
fn keys() {
    use sumi_term::keys::{Mods, usage};
    assert_eq!(key(usage::PAGE_UP, Mods::SHIFT), Some(Key::Scroll(1)));
    assert_eq!(key(usage::PAGE_DOWN, Mods::SHIFT), Some(Key::Scroll(-1)));
    assert_eq!(key(usage::END, Mods::NONE), Some(Key::Latest));
    assert_eq!(key(0x0F, Mods::NONE), Some(Key::Filter));
    // Not with other modifiers, and no other key does anything.
    assert_eq!(key(0x0F, Mods::CTRL), None);
    assert_eq!(key(usage::PAGE_UP, Mods::NONE), None);
    assert_eq!(key(0x04, Mods::NONE), None);
}

/// The text of row `row` of a terminal, without trailing blanks.
fn row_text(term: &sumi_term::screen::Terminal, row: usize) -> String {
    let text: String = (0..term.cols()).map(|c| term.cell(row, c).c).collect();
    text.trim_end().to_string()
}

/// The screen's text on a real terminal: the table in the rows above the footer, which stays
/// on the last row while more lines scroll the rest into the history.
#[test]
fn footer_stays_on_the_last_row() {
    use sumi_term::screen::Terminal;
    let mut v = LogView::new(1_000);
    let mut term = Terminal::new(100, 8, 1_000);
    term.feed(v.screen_text(8).as_bytes());
    assert_eq!(row_text(&term, 7), v.footer());
    assert_eq!(row_text(&term, 0), "");
    for seq in 0..=20 {
        let shown = v.feed(&wire(seq, 5, LOG_INFO, "apps", &format!("line {seq}")));
        term.feed(shown.as_bytes());
    }
    // The newest lines fill the rows above the footer; the footer did not move or scroll.
    assert_eq!(row_text(&term, 7), v.footer());
    assert!(
        row_text(&term, 5).ends_with("line 20"),
        "{:?}",
        row_text(&term, 5)
    );
    assert!(
        row_text(&term, 0).ends_with("line 15"),
        "{:?}",
        row_text(&term, 0)
    );
    // A rebuild under another filter shows only its records, and the footer says which.
    v.feed(&wire(21, 5, LOG_WARN, "apps", "a warning"));
    v.cycle_filter();
    term.reset();
    term.feed(v.screen_text(8).as_bytes());
    assert!(row_text(&term, 0).contains("a warning"));
    assert_eq!(row_text(&term, 1), "");
    assert!(row_text(&term, 7).contains("warnings and errors"));
    // Too small for a footer: just the lines.
    let mut tiny = Terminal::new(100, 2, 100);
    tiny.feed(v.screen_text(2).as_bytes());
    assert!(row_text(&tiny, 0).contains("a warning"));
}

/// A new attach says the screen is not in front: warnings count again until `Front`.
#[test]
fn attach_resets_front() {
    let mut v = LogView::new(100);
    v.set_front(true);
    v.feed(&wire(1, 5, LOG_WARN, "apps", "seen"));
    assert_eq!(v.unseen(), 0);
    // What `log_attached` does when `dispd` came back.
    v.set_front(false);
    v.feed(&wire(2, 5, LOG_ERROR, "apps", "dispd crashed"));
    assert_eq!(v.unseen(), 1);
    assert!(!v.is_front());
}

/// Ruling L18: the screen's row is a public, pure function (`bootlog` prints it too): without
/// colour it has no escape codes and is the screen's row less its colours; [`KernelTags`] gives
/// the screen's `tag:pid` verdict; [`gap_row`] the screen's gap line.
#[test]
fn row_is_the_screens_row() {
    let view = LogRecordView {
        seq: 0,
        time_ns: 843_002_000_000,
        pid: 5,
        app: 0,
        level: LOG_WARN,
        tag: "apps",
        text: "echo crashed",
    };
    let bare = row(&view, false, false);
    assert!(!bare.contains('\x1b'), "{bare:?}");
    assert_eq!(bare, plain(&row(&view, false, true)));
    let mut v = LogView::new(10);
    assert_eq!(
        plain(&v.feed(&wire(0, 5, LOG_WARN, "apps", "echo crashed"))),
        bare
    );
    assert!(row(&view, true, false).starts_with("  843.002  apps:5   echo crashed"));
    let mut tags = KernelTags::default();
    let mut rec = |pid, tag| tags.forged(&LogRecordView { pid, tag, ..view });
    assert!(rec(9, "kmain"));
    assert!(!rec(0, "mem"));
    assert!(rec(12, "mem"));
    assert!(!rec(12, "apps"));
    assert_eq!(gap_row(3, false), "  3 lines dropped\r\n");
    assert_eq!(plain(&gap_row(1, true)), "  1 line dropped\r\n");
}
