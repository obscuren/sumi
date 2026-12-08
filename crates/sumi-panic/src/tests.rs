use std::format;
use std::string::{String, ToString};
use std::vec;
use std::vec::Vec;

use super::*;

/// The spec's example (consoles spec §8.1), with a second record in `last log lines`.
fn spec_report(behaviour: Behaviour) -> ([RecordLine<'static>; 2], Report<'static>) {
    let records = [
        RecordLine {
            time_ns: 843_002_000_000,
            tag: "apps",
            text: "echo crashed (killed by 14); restart 2 of 5 in 200 ms",
        },
        RecordLine {
            time_ns: 846_950_123_456,
            tag: "nsd",
            text: "mount /tmp refused",
        },
    ];
    let report = Report {
        what: "page fault in kernel mode: write to 0xffff800000042a10, page not present",
        location: "kernel/src/object/port.rs:412:17",
        core: 2,
        cores: 4,
        thread: ThreadLine::Process {
            name: "nsd",
            pid: 3,
            thread: 1,
        },
        uptime_ns: 847_312_000_000,
        build: Build {
            version: "0.1.0",
            commit: "2376f42",
            date: "7 Dec 2026",
        },
        records: &[],
        behaviour,
    };
    (records, report)
}

/// The page as plain text, `columns` wide.
fn text(report: &Report, columns: usize) -> String {
    let mut buf = vec![0u8; 16 * 1024];
    let mut out = TextOut::new(&mut buf, columns);
    page(report, &mut out);
    let len = out.len();
    String::from_utf8(buf[..len].to_vec()).unwrap()
}

/// A page output that records each span with its role and whether it was on the status row.
#[derive(Default)]
struct Spans {
    spans: Vec<(Role, String, bool)>,
    lines: usize,
    in_status: bool,
    status_rows: usize,
    line_ended: bool,
}

impl PageOut for Spans {
    fn columns(&self) -> usize {
        90
    }

    /// Runs of one role on one line are kept as one span (formatting may split them).
    fn span(&mut self, role: Role, text: &str) {
        match self.spans.last_mut() {
            Some((r, t, s)) if !self.line_ended && *r == role && *s == self.in_status => {
                t.push_str(text)
            }
            _ => self.spans.push((role, text.to_string(), self.in_status)),
        }
        self.line_ended = false;
    }

    fn end_line(&mut self) {
        self.lines += 1;
        self.line_ended = true;
    }

    fn status_row(&mut self) {
        self.in_status = true;
        self.status_rows += 1;
    }
}

#[test]
fn page_matches_the_spec_text() {
    let (records, mut report) = spec_report(Behaviour::Halt);
    report.records = &records;
    let status = format!(
        "\u{25A0} Sumi \u{B7} sumi    kernel panic{}any key restarts",
        " ".repeat(90 - 29 - 16)
    );
    let expected = [
        "\u{25A0} Sumi has stopped",
        "",
        "  The kernel found an error it cannot recover from, so it stopped every core.",
        "  Nothing else runs until the machine restarts. Unsaved work is lost.",
        "",
        "  what    page fault in kernel mode: write to 0xffff800000042a10, page not present",
        "  where   kernel/src/object/port.rs:412:17",
        "  core    2 of 4        thread  nsd, pid 3, thread 1        uptime  14:07.312",
        "  build   Sumi 0.1.0 \u{B7} 2376f42 \u{B7} built 7 Dec 2026",
        "",
        "  last log lines",
        "  843.002  apps      echo crashed (killed by 14); restart 2 of 5 in 200 ms",
        "  846.950  nsd       mount /tmp refused",
        "",
        "  This report is kept in memory and shown at the next boot if the machine restarts",
        "  without losing power. Serial has the same text.",
        "",
        "  Press any key to restart.",
        status.as_str(),
    ];
    let got = text(&report, 90);
    assert_eq!(got, expected.join("\n") + "\n");
    assert_eq!(status.chars().count(), 90);
}

#[test]
fn page_spans_have_their_roles() {
    let (records, mut report) = spec_report(Behaviour::Halt);
    report.records = &records;
    let mut out = Spans::default();
    page(&report, &mut out);
    let role_of = |text: &str| {
        out.spans
            .iter()
            .find(|(_, t, _)| t.trim() == text)
            .map(|(r, _, _)| *r)
    };
    // The seal opens the title; labels are dim, values the foreground.
    assert_eq!(out.spans[0], (Role::Seal, "\u{25A0}".into(), false));
    for label in ["what", "where", "core", "build", "last log lines"] {
        assert_eq!(role_of(label), Some(Role::Dim), "{label:?}");
    }
    assert_eq!(role_of("thread"), Some(Role::Dim));
    assert_eq!(role_of("uptime"), Some(Role::Dim));
    assert_eq!(role_of("kernel/src/object/port.rs:412:17"), Some(Role::Fg));
    // A record's time is dim, like the boot log's.
    assert_eq!(role_of("843.002"), Some(Role::Dim));
    // One status row, last; its seal is the seal, its text ink on face.
    assert_eq!(out.status_rows, 1);
    let status: Vec<_> = out.spans.iter().filter(|(_, _, s)| *s).collect();
    assert_eq!(status[0].0, Role::Seal);
    assert!(
        status
            .iter()
            .all(|(r, _, _)| matches!(r, Role::Seal | Role::StatusRow | Role::ErrorOnFace))
    );
    // The body never uses the status row's roles.
    assert!(
        out.spans
            .iter()
            .filter(|(_, _, s)| !*s)
            .all(|(r, _, _)| matches!(r, Role::Seal | Role::Fg | Role::Dim))
    );
}

#[test]
fn only_the_status_row_is_red() {
    for behaviour in [Behaviour::Halt, Behaviour::Reboot { seconds: 5 }] {
        let (records, mut report) = spec_report(behaviour);
        report.records = &records;
        let mut out = Spans::default();
        page(&report, &mut out);
        let red: Vec<_> = out
            .spans
            .iter()
            .filter(|(r, _, _)| *r == Role::ErrorOnFace)
            .collect();
        assert_eq!(red.len(), 1, "{red:?}");
        assert_eq!(red[0].1, "kernel panic");
        assert!(red[0].2, "on the status row");
    }
}

#[test]
fn reboot_line_counts_down() {
    let (_, report) = spec_report(Behaviour::Reboot { seconds: 3 });
    let got = text(&report, 90);
    let lines: Vec<&str> = got.lines().collect();
    assert_eq!(
        lines[lines.len() - 2],
        "  Restarting in 3 s. Press any key to restart now."
    );
    // The status row says the same at the right.
    assert!(lines[lines.len() - 1].ends_with("any key restarts"));
    // Redrawn each second, down to 1, as the same line.
    for (seconds, line) in [
        (2, "  Restarting in 2 s. Press any key to restart now."),
        (1, "  Restarting in 1 s. Press any key to restart now."),
    ] {
        let mut buf = [0u8; 128];
        let mut out = TextOut::new(&mut buf, 90);
        restart_line(Behaviour::Reboot { seconds }, &mut out);
        let len = out.len();
        assert_eq!(core::str::from_utf8(&buf[..len]).unwrap(), line);
    }
    let mut buf = [0u8; 128];
    let mut out = TextOut::new(&mut buf, 90);
    restart_line(Behaviour::Halt, &mut out);
    let len = out.len();
    assert_eq!(
        core::str::from_utf8(&buf[..len]).unwrap(),
        "  Press any key to restart."
    );
}

#[test]
fn page_without_records_or_room() {
    let (_, mut report) = spec_report(Behaviour::Halt);
    report.thread = ThreadLine::Kernel { name: "deferred" };
    report.uptime_ns = 3_723_004_000_000;
    let got = text(&report, 40);
    assert!(!got.contains("last log lines"), "{got}");
    assert!(
        got.contains("thread  kernel thread deferred        uptime  62:03.004"),
        "{got}"
    );
    // A row too narrow for both ends keeps two spaces between them.
    let status = got.lines().last().unwrap();
    assert_eq!(
        status,
        "\u{25A0} Sumi \u{B7} sumi    kernel panic  any key restarts"
    );
}

#[test]
fn control_characters_cannot_break_a_line() {
    let (_, mut report) = spec_report(Behaviour::Halt);
    let records = [RecordLine {
        time_ns: 1_000_000,
        tag: "x\ny",
        text: "a\nb\x1b[2Jc",
    }];
    report.what = "line one\nline two\r\tend";
    report.records = &records;
    let got = text(&report, 90);
    assert!(got.contains("  what    line one line two  end\n"), "{got}");
    assert!(got.contains("    0.001  x y       a b [2Jc\n"), "{got}");
    assert!(!got.contains('\x1b'));
    assert_eq!(got.lines().count(), 18);
}

#[test]
fn text_out_keeps_whole_characters() {
    let mut buf = [0u8; 7];
    let mut out = TextOut::new(&mut buf, 80);
    out.span(Role::Fg, "ab\u{B7}cd");
    // 6 bytes; the next character does not fit, nor anything after it.
    out.span(Role::Fg, "\u{25A0}");
    out.span(Role::Fg, "e");
    let len = out.len();
    assert_eq!(&buf[..len], "ab\u{B7}cd".as_bytes());
    let mut buf = [0u8; 4];
    let mut out = TextOut::new(&mut buf, 80);
    out.span(Role::Fg, "abc");
    out.end_line();
    out.end_line();
    assert_eq!(out.len(), 4, "the newline fits, nothing after it");
}

#[test]
fn location_shortens_to_file_and_line() {
    assert_eq!(
        short_location("kernel/src/object/port.rs:412:17"),
        Some(("port.rs", "412"))
    );
    assert_eq!(short_location("main.rs:3:1"), Some(("main.rs", "3")));
    assert_eq!(short_location("no line"), None);
    assert_eq!(short_location("a.rs:x:1"), None);
    assert_eq!(short_location(""), None);
}

#[test]
fn uptime_as_minutes_and_seconds() {
    assert_eq!(MinSec(847_312_000_000).to_string(), "14:07");
    assert_eq!(MinSec(0).to_string(), "0:00");
    assert_eq!(MinSec(3_723_999_000_000).to_string(), "62:03");
}

/// The page text of the spec's report, as kept.
fn kept_text() -> String {
    let (records, mut report) = spec_report(Behaviour::Halt);
    report.records = &records;
    text(&report, 90)
}

#[test]
fn kept_record_layout_is_stable() {
    use core::mem::{offset_of, size_of};
    assert_eq!(size_of::<KeptRecord>(), KEPT_SIZE);
    assert_eq!((KEPT_SIZE, KEPT_TEXT_MAX), (4096, 4064));
    assert_eq!(
        (
            offset_of!(KeptRecord, magic),
            offset_of!(KeptRecord, boot_id),
            offset_of!(KeptRecord, uptime_ns),
            offset_of!(KeptRecord, len),
            offset_of!(KeptRecord, crc32),
            offset_of!(KeptRecord, text)
        ),
        (0, 8, 16, 24, 28, 32)
    );
    assert_eq!(KEPT_MAGIC, 0x5355_4D49_5041_4E43);
    assert_eq!(&KEPT_MAGIC.to_be_bytes(), b"SUMIPANC");
    // The image: each field where the layout says, little-endian.
    let mut page = [0xAAu8; KEPT_SIZE];
    let text = "what    x";
    assert_eq!(encode(&mut page, 7, 9, text), text.len());
    assert_eq!(page[0..8], KEPT_MAGIC.to_le_bytes());
    assert_eq!(page[8..16], 7u64.to_le_bytes());
    assert_eq!(page[16..24], 9u64.to_le_bytes());
    assert_eq!(page[24..28], (text.len() as u32).to_le_bytes());
    assert_eq!(page[28..32], crc32(text.as_bytes()).to_le_bytes());
    assert_eq!(&page[32..32 + text.len()], text.as_bytes());
    assert!(
        page[32 + text.len()..].iter().all(|&b| b == 0),
        "the rest is zero"
    );
}

#[test]
fn crc32_is_ieee() {
    assert_eq!(crc32(b""), 0);
    assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
}

#[test]
fn kept_record_round_trips() {
    let text = kept_text();
    let mut page = [0u8; KEPT_SIZE];
    assert_eq!(
        encode(&mut page, 0xB007, 847_312_000_000, &text),
        text.len()
    );
    let view = decode(&page).expect("a valid record");
    assert_eq!(view.boot_id, 0xB007);
    assert_eq!(view.uptime_ns, 847_312_000_000);
    assert_eq!(view.text, text);
    assert_eq!(
        view.field("what"),
        Some("page fault in kernel mode: write to 0xffff800000042a10, page not present")
    );
    assert_eq!(
        view.field("where"),
        Some("kernel/src/object/port.rs:412:17")
    );
    assert_eq!(view.field("nothing"), None);
    // An empty text is a record too.
    assert_eq!(encode(&mut page, 1, 2, ""), 0);
    assert_eq!(decode(&page).map(|v| v.text), Some(""));
    // A blank page and a page of garbage are not.
    assert!(decode(&[0u8; KEPT_SIZE]).is_none());
    assert!(decode(&[0xFFu8; KEPT_SIZE]).is_none());
}

#[test]
fn kept_record_cuts_a_long_text_at_a_character() {
    // 4063 bytes, then a two-byte character that would end past the text area.
    let text = "x".repeat(KEPT_TEXT_MAX - 1) + "\u{B7}" + "tail";
    let mut page = [0u8; KEPT_SIZE];
    assert_eq!(encode(&mut page, 1, 2, &text), KEPT_TEXT_MAX - 1);
    let view = decode(&page).expect("a valid record");
    assert_eq!(view.text, &text[..KEPT_TEXT_MAX - 1]);
    let exact = "y".repeat(KEPT_TEXT_MAX);
    assert_eq!(encode(&mut page, 1, 2, &exact), KEPT_TEXT_MAX);
    assert_eq!(decode(&page).map(|v| v.text.len()), Some(KEPT_TEXT_MAX));
}

#[test]
fn kept_record_rejects_bad_checksum() {
    let text = kept_text();
    let mut page = [0u8; KEPT_SIZE];
    encode(&mut page, 1, 2, &text);
    // A flipped bit in the magic, the checksum or any byte of the text.
    for at in [0, 28, 29, 31] {
        let mut bad = page;
        bad[at] ^= 1;
        assert!(decode(&bad).is_none(), "byte {at}");
    }
    for at in 32..32 + text.len() {
        let mut bad = page;
        bad[at] ^= 0x20;
        assert!(decode(&bad).is_none(), "text byte {}", at - 32);
    }
    // The ids and the uptime are not covered: a record with others still decodes.
    let mut other = page;
    other[8] ^= 1;
    other[16] ^= 1;
    assert!(decode(&other).is_some());
    // Text that is not UTF-8, even with a checksum that matches it, is refused.
    let mut bad = page;
    bad[32] = 0xFF;
    let crc = crc32(&bad[32..32 + text.len()]);
    bad[28..32].copy_from_slice(&crc.to_le_bytes());
    assert!(decode(&bad).is_none());
}

#[test]
fn kept_record_rejects_every_truncated_length() {
    let text = kept_text();
    let mut page = [0u8; KEPT_SIZE];
    encode(&mut page, 1, 2, &text);
    let real = text.len() as u32;
    // Every other length, shorter or longer, fails its checksum; past the text area it is
    // refused before the checksum is looked at.
    for len in (0..=KEPT_TEXT_MAX as u32 + 2).chain([u32::MAX, u32::MAX / 2, 1 << 16]) {
        if len == real {
            continue;
        }
        let mut bad = page;
        bad[24..28].copy_from_slice(&len.to_le_bytes());
        assert!(decode(&bad).is_none(), "len {len}");
    }
    // A length past the text area with a checksum that matches what is there.
    let mut bad = [0u8; KEPT_SIZE];
    encode(&mut bad, 1, 2, "");
    bad[24..28].copy_from_slice(&(KEPT_TEXT_MAX as u32 + 1).to_le_bytes());
    let crc = crc32(&[0u8; KEPT_TEXT_MAX + 1][..]);
    bad[28..32].copy_from_slice(&crc.to_le_bytes());
    assert!(decode(&bad).is_none());
}

/// A small seeded generator for the random test (no external crates).
struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

#[test]
fn random_kept_pages_never_panic() {
    // The kept page is whatever RAM the last boot or the firmware left: 10 000 seeded inputs,
    // a third random bytes, a third valid records with bytes bent, a third with a good magic,
    // length and checksum over random text (so `decode` gets as far as its UTF-8 check). Never
    // a panic; a record it accepts is within bounds and matches its checksum.
    let mut rng = XorShift(0x9E37_79B9_7F4A_7C15);
    let text = kept_text();
    let mut valid = [0u8; KEPT_SIZE];
    encode(&mut valid, 7, 8, &text);
    let mut accepted = 0;
    for i in 0..10_000 {
        let mut page = [0u8; KEPT_SIZE];
        match i % 3 {
            0 => page.iter_mut().for_each(|b| *b = rng.next() as u8),
            1 => {
                page = valid;
                for _ in 0..=rng.below(8) {
                    let at = rng.below(KEPT_SIZE as u64) as usize;
                    page[at] ^= 1 << rng.below(8);
                }
            }
            _ => {
                let len = rng.below(KEPT_TEXT_MAX as u64 + 1) as usize;
                for b in &mut page[32..32 + len] {
                    // Mostly ASCII, sometimes any byte, so some texts are valid UTF-8.
                    *b = if rng.below(16) == 0 {
                        rng.next() as u8
                    } else {
                        b' ' + rng.below(95) as u8
                    };
                }
                page[0..8].copy_from_slice(&KEPT_MAGIC.to_le_bytes());
                page[24..28].copy_from_slice(&(len as u32).to_le_bytes());
                let crc = crc32(&page[32..32 + len]);
                page[28..32].copy_from_slice(&crc.to_le_bytes());
            }
        }
        if let Some(view) = decode(&page) {
            accepted += 1;
            assert!(view.text.len() <= KEPT_TEXT_MAX);
            assert_eq!(
                crc32(view.text.as_bytes()).to_le_bytes(),
                page[28..32],
                "input {i}"
            );
            for label in ["what", "where", "core", "build"] {
                if let Some(value) = view.field(label) {
                    let _ = short_location(value);
                }
            }
        }
    }
    // The third kind gets through when its text is valid UTF-8: the check is reached.
    assert!(accepted > 0);
}
