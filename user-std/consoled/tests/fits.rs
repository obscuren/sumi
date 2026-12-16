//! The shipped configurations hold their consoles (the final fix wave, ruled (b)): every
//! `consoled` in `services.conf` (the normal boot, 1280×800), the consoles boot's
//! `consoles.conf` and the login boot's `login.conf` (both 1920×1200), each with its second
//! stage where it has one (phase 10 stage 4: the consoles are there), has a `frames` cap that
//! holds what it makes at start at that screen (measured: the glyph cache, the terminal with its parser, the message buffer), the
//! `scrollback` budget of the `console.conf` the same image carries, what grows once it runs,
//! the log screen's records, and the program itself; and the consoles' supervisor holds its
//! five. So the start-time check (`fitting_budget`) never has to cut the shipped budget.
//! Measured with `consoled`'s counting allocator, alone in this binary.

use consoled::heap::{self, Counting};
use consoled::jobs::{
    BASE_KERNEL_BYTES, FULL_KERNEL_BYTES, JOB_KERNEL_BYTES, MAX_JOBS, PENDING_MAX,
};
use consoled::screen::{
    GROWTH_BYTES, LOG_RECORDS_BYTES, PROGRAM_BYTES, RowCells, grid, history_lines,
};
use sumi_config::Amount;
use sumi_term::screen::Terminal;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const PAGE: u64 = 4096;
/// `dispd`'s status row: a screen is the display less this.
const BAR: u32 = sumi_style::BAR_HEIGHT_PX as u32;

/// The heap a console holds at start on a `w`×`h` display, with `budget` of history.
fn at_start(w: u32, h: u32, budget: usize) -> usize {
    let before = heap::live();
    let font = include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf");
    let format = sumi_blit::Format {
        red_shift: 16,
        green_shift: 8,
        blue_shift: 0,
    };
    let glyphs = sumi_glyphs::GlyphCache::new(font, sumi_style::FONT_MONO_PX, format);
    let (cols, rows) = grid(w, h - BAR, glyphs.cell_size());
    let term = Terminal::new(cols, rows, history_lines(cols, rows, budget));
    let buf = vec![0u8; sumi_abi::MSG_MAX_BYTES];
    let _ = RowCells::new(cols);
    let bytes = heap::live() - before;
    drop((glyphs, term, buf));
    bytes
}

/// The shipped configuration's two stages (phase 10 stage 4): the consoles are in the second,
/// `/sys/etc/services.conf`, and the log screen in the first.
const SHIPPED: (&str, &str) = (
    include_str!("../../../user/conf/services.conf"),
    include_str!("../../../user/conf/services-system.conf"),
);

/// The desktop boot's two stages, as [`SHIPPED`].
const DESKTOP: (&str, &str) = (
    include_str!("../../../user/testconf/desktop.conf"),
    include_str!("../../../user/testconf/desktop-system.conf"),
);

const LOGIN: (&str, &str) = (
    include_str!("../../../user/testconf/login.conf"),
    include_str!("../../../user/testconf/login-system.conf"),
);

/// `first` and its second stage `second` (empty for a configuration of one stage), checked as
/// one and merged, the first stage's nodes first.
fn both(first: &str, second: &str) -> sumi_config::Config {
    let (first, second) = sumi_config::two_stage(first, second).unwrap();
    sumi_config::Config {
        nodes: first.nodes.into_iter().chain(second.nodes).collect(),
    }
}

#[test]
fn shipped_configs_hold_their_consoles() {
    for (name, (first, second), console, (w, h)) in [
        (
            "services.conf",
            SHIPPED,
            include_str!("../../../user/conf/console.conf"),
            (1280, 800),
        ),
        (
            "consoles.conf",
            (include_str!("../../../user/testconf/consoles.conf"), ""),
            include_str!("../../../user/testconf/console.conf"),
            (1920, 1200),
        ),
        (
            "desktop.conf",
            DESKTOP,
            include_str!("../../../user/testconf/console.conf"),
            (1920, 1200),
        ),
        (
            "login.conf",
            LOGIN,
            include_str!("../../../user/testconf/console.conf"),
            (1920, 1200),
        ),
    ] {
        // The shipped file says `timezone = host`, which xtask resolves for an image.
        let console = sumi_config::console::resolve_host(console, "UTC0");
        let (settings, errors) = sumi_config::console::parse(&console);
        assert_eq!(errors, vec![], "{name}'s console.conf");
        let budget = settings.scrollback;
        let start = at_start(w, h, budget);
        let config = both(first, second);
        let mut consoles = 0;
        let mut seen = 0;
        for node in &config.nodes {
            if node.program.as_deref() != Some("/boot/bin/consoled") {
                continue;
            }
            seen += 1;
            let log = node.args == ["log"];
            let records = if log { LOG_RECORDS_BYTES } else { 0 };
            let need = (start + budget + GROWTH_BYTES + records + PROGRAM_BYTES) as u64;
            let Some(Amount::Exact(frames)) = node.limits.frames else {
                panic!("{name}: {} has no frames cap of its own", node.name);
            };
            println!(
                "{name} {}: needs {} frames ({start} bytes at start), cap {frames}",
                node.name,
                need.div_ceil(PAGE)
            );
            assert!(
                need.div_ceil(PAGE) <= frames,
                "{name}: {} needs {need} bytes, its cap is {frames} frames",
                node.name
            );
            if !log {
                consoles += frames;
            }
        }
        assert_eq!(seen, 6, "{name}: five consoles and the log screen");
        let supervisor = config.nodes.iter().find(|n| n.name == "consoles").unwrap();
        let Some(Amount::Exact(cap)) = supervisor.limits.frames else {
            panic!("{name}: the consoles' supervisor has no frames cap");
        };
        assert!(cap >= consoles, "{name}: the supervisor holds its consoles");
    }
}

/// The kernel memory of the consoles (final review I-1, invariant D13): in each shipped
/// configuration every console has a `kernel_bytes` cap of its own, which holds the console
/// with [`MAX_JOBS`] jobs open, so that the job count refuses a job (`BUSY` to a
/// sub-session, which leaves [`SESSION_0_ROOM`](consoled::jobs::SESSION_0_ROOM) free) and
/// never the memory; and the consoles' supervisor holds its five consoles, each at its cap
/// and each full, beside the megabyte a supervisor keeps for itself. So what one console's
/// jobs take, no other console lacks.
#[test]
fn shipped_configs_hold_their_consoles_jobs() {
    const MIB: u64 = 1 << 20;
    // Four streams of two 64 KiB rings each (stdin, a new one after Ctrl+D, stdout, stderr:
    // phase 7.6 spec §5.5.1) and 14 pages for 64 connections and the small objects: 16 jobs
    // and the console itself are a little under 9 MiB (measured on a boot, Task 5a: 16 jobs
    // with a waiting stdin, a kept read end and 64 connections each, 9 293 824 bytes, on a
    // base of 102 592).
    assert_eq!(JOB_KERNEL_BYTES, 581_632);
    assert_eq!(BASE_KERNEL_BYTES, 102_592);
    assert!(MAX_JOBS as u64 * JOB_KERNEL_BYTES >= 9_293_824);
    assert_eq!((MAX_JOBS, FULL_KERNEL_BYTES), (16, 9_408_704));
    // What the cap holds: one new stdin waiting a job. The others a job may queue (ruling
    // 76-T5a-eof, up to `PENDING_MAX`), an `OpenInput` stream, streams programs took and
    // kept, and the messages queued on its channels come from the room the jobs leave (the
    // cap's slack, less than one stream, and what jobs with fewer connections do not use);
    // past it the kernel says `NoMemory` and Ctrl+D is as before 7.6.
    const STREAM: u64 = 2 * sumi_abi::STREAM_CAPACITY as u64;
    let slack = FULL_KERNEL_BYTES.div_ceil(MIB) * MIB - FULL_KERNEL_BYTES;
    assert!(slack < STREAM, "{slack}");
    assert_eq!(PENDING_MAX, 4);
    for (name, (first, second)) in [
        ("services.conf", SHIPPED),
        (
            "consoles.conf",
            (include_str!("../../../user/testconf/consoles.conf"), ""),
        ),
        (
            "desktop.conf",
            DESKTOP,
        ),
        ("login.conf", LOGIN),
    ] {
        let config = both(first, second);
        let mut caps = Vec::new();
        for node in &config.nodes {
            let console = node.program.as_deref() == Some("/boot/bin/consoled");
            if !console || node.args == ["log"] {
                continue;
            }
            assert_eq!(
                node.parent.as_deref(),
                Some("consoles"),
                "{name}: {}",
                node.name
            );
            let Some(Amount::Exact(cap)) = node.limits.kernel_bytes else {
                panic!("{name}: {} has no kernel_bytes cap of its own", node.name);
            };
            println!(
                "{name} {}: {MAX_JOBS} jobs need {FULL_KERNEL_BYTES} kernel bytes, cap {cap}",
                node.name
            );
            assert!(
                cap >= FULL_KERNEL_BYTES,
                "{name}: {}'s cap of {cap} kernel bytes does not hold {MAX_JOBS} jobs",
                node.name
            );
            // No more than the next whole megabyte: a cap far above what the jobs need
            // would only let one console's clients take more of the machine.
            assert_eq!(
                cap,
                FULL_KERNEL_BYTES.div_ceil(MIB) * MIB,
                "{name}: {}",
                node.name
            );
            caps.push(cap);
        }
        assert_eq!(caps.len(), 5, "{name}: five consoles");
        let supervisor = config.nodes.iter().find(|n| n.name == "consoles").unwrap();
        let Some(Amount::Exact(cap)) = supervisor.limits.kernel_bytes else {
            panic!("{name}: the consoles' supervisor has no kernel_bytes cap");
        };
        let all: u64 = caps.iter().sum();
        assert!(
            cap >= all,
            "{name}: the supervisor's {cap} kernel bytes do not hold its consoles' caps ({all})"
        );
        assert!(
            cap >= 5 * FULL_KERNEL_BYTES + sumi_config::SELF_RESERVE_KERNEL_BYTES,
            "{name}: the supervisor's {cap} kernel bytes do not hold five full consoles and itself"
        );
    }
}
