//! Escape-sequence strings (OSC, DCS, APC, SOS, PM) are capped: a program printing endless
//! bytes after `ESC ]` must not grow the console's heap (review finding, plan 7c Task 3).
//! One test function: the counting allocator is global, so phases run one after another.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use sumi_term::screen::Terminal;

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: forwards to `System`, only counting sizes on the side.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(l.size(), Relaxed) + l.size();
        PEAK.fetch_max(live, Relaxed);
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size(), Relaxed);
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        // Grows are counted before the move, as the copy briefly holds both.
        let live = LIVE.fetch_add(new, Relaxed) + new;
        PEAK.fetch_max(live, Relaxed);
        LIVE.fetch_sub(l.size(), Relaxed);
        unsafe { System.realloc(p, l, new) }
    }
}

#[global_allocator]
static A: Counting = Counting;

/// The counters are global: the tests of this file take turns.
static TURN: Mutex<()> = Mutex::new(());

const CAP_SLACK: usize = 256 * 1024;

fn row0(t: &Terminal) -> String {
    (0..t.cols())
        .map(|c| t.cell(0, c).c)
        .collect::<String>()
        .trim_end()
        .to_string()
}

/// Feeds `prefix`, `total` bytes of `fill` in 64 KiB chunks, then `suffix`; returns the
/// peak heap growth over the start of the call.
fn flood(t: &mut Terminal, prefix: &[u8], fill: u8, total: usize, suffix: &[u8]) -> usize {
    let base = LIVE.load(Relaxed);
    PEAK.store(base, Relaxed);
    t.feed(prefix);
    let chunk = vec![fill; 64 * 1024];
    let mut left = total;
    while left > 0 {
        let n = left.min(chunk.len());
        t.feed(&chunk[..n]);
        left -= n;
    }
    t.feed(suffix);
    PEAK.load(Relaxed).saturating_sub(base)
}

fn works_afterwards(t: &mut Terminal) {
    t.feed(b"\x1b[2J\x1b[Hok");
    assert_eq!(row0(t), "ok");
    t.feed(b"\x1b]11;?\x07");
    let r = String::from_utf8(t.take_replies()).unwrap();
    assert!(r.starts_with("\x1b]11;rgb:"), "{r:?}");
}

#[test]
fn strings_are_capped() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = Terminal::new(80, 24, 100);
    t.damage();
    let mib16 = 16 << 20;
    // A 16 MiB window title, ended by BEL and by ST.
    assert!(
        flood(&mut t, b"\x1b]0;", b'a', mib16, b"\x07") < CAP_SLACK,
        "title/BEL"
    );
    works_afterwards(&mut t);
    assert!(
        flood(&mut t, b"\x1b]2;", b'a', mib16, b"\x1b\\") < CAP_SLACK,
        "title/ST"
    );
    works_afterwards(&mut t);
    // 8 MiB OSC 8 hyperlink target, then text under it.
    assert!(
        flood(&mut t, b"\x1b]8;;", b'u', 8 << 20, b"\x1b\\") < CAP_SLACK,
        "osc 8"
    );
    t.feed(b"link\x1b]8;;\x1b\\");
    t.feed(b"\x1b[2J\x1b[H");
    works_afterwards(&mut t);
    // DCS, APC, SOS, PM.
    for (open, name) in [
        (&b"\x1bP1$r"[..], "dcs"),
        (b"\x1b_", "apc"),
        (b"\x1bX", "sos"),
        (b"\x1b^", "pm"),
    ] {
        assert!(
            flood(&mut t, open, b'z', 4 << 20, b"\x1b\\") < CAP_SLACK,
            "{name}"
        );
        works_afterwards(&mut t);
    }
    // An OSC that never ends is ended by CAN, and by the next escape sequence.
    assert!(
        flood(&mut t, b"\x1b]0;", b'a', mib16, b"\x18") < CAP_SLACK,
        "CAN"
    );
    works_afterwards(&mut t);
    assert!(
        flood(&mut t, b"\x1b]0;", b'a', mib16, b"\x1b[31m") < CAP_SLACK,
        "CSI"
    );
    works_afterwards(&mut t);
}

#[test]
fn short_strings_still_work_and_long_ones_are_cut() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = Terminal::new(80, 24, 100);
    t.feed(b"\x1b]11;rgb:10/20/30\x07\x1b]11;?\x07");
    let r = String::from_utf8(t.take_replies()).unwrap();
    assert!(r.starts_with("\x1b]11;rgb:1010/2020/3030"), "{r:?}");
    // A string past the parser's buffer is cut there (vte keeps its first 1024 bytes); none
    // of it is printed and the terminal goes on.
    let mut long = b"\x1b]0;".to_vec();
    long.extend(std::iter::repeat_n(b'x', 5000));
    long.push(7);
    t.feed(&long);
    assert_eq!(row0(&t), "", "none of it was printed");
    works_afterwards(&mut t);
}

#[test]
fn a_string_split_across_feeds() {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = Terminal::new(80, 24, 100);
    // Over the cap, cut in the middle, with the ST's ESC at the end of one call and its
    // backslash at the start of the next.
    t.feed(b"\x1b]0;");
    t.feed(&vec![b'a'; 3000]);
    t.feed(&vec![b'a'; 3000]);
    t.feed(b"\x1b");
    t.feed(b"\\ok");
    assert_eq!(row0(&t), "ok");
    // The same, a short one split inside the introducer.
    t.feed(b"\x1b");
    t.feed(b"]11;?");
    t.feed(b"\x07");
    assert!(!t.take_replies().is_empty());
    // An ESC inside a dropped string that does not make an ST starts the next sequence.
    t.feed(b"\x1b]0;");
    t.feed(&vec![b'a'; 5000]);
    t.feed(b"\x1b[1;1Hxy");
    assert_eq!(row0(&t), "xyk".replace('k', ""));
}
