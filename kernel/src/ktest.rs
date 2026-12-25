//! In-kernel test harness (feature `ktest`).
//!
//! `ktest!` places a `KTest` descriptor in the `.ktest` section; the linker script brackets that
//! section with `__ktest_start`/`__ktest_end`, which `run` walks.

use core::fmt::{self, Write};
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicPtr, Ordering};

use crate::arch::serial::serial_println;
use crate::qemu::{self, QemuExit};

pub struct KTest {
    pub name: &'static str,
    pub should_panic: bool,
    /// For `should_panic` tests: text the panic message must contain.
    pub expected: Option<&'static str>,
    pub f: fn(),
}

/// Declares a kernel test: `ktest!(name, { .. })`, `ktest!(should_panic name, { .. })` or
/// `ktest!(should_panic(expected = "text") name, { .. })` (the panic message must contain `text`
/// within its first [`MESSAGE_PREFIX`] bytes).
macro_rules! ktest {
    (should_panic(expected = $expected:literal) $name:ident, $body:block) => {
        $crate::ktest::ktest!(@emit $name, true, Some($expected), $body);
    };
    (should_panic $name:ident, $body:block) => {
        $crate::ktest::ktest!(@emit $name, true, None, $body);
    };
    ($name:ident, $body:block) => {
        $crate::ktest::ktest!(@emit $name, false, None, $body);
    };
    (@emit $name:ident, $sp:expr, $expected:expr, $body:block) => {
        const _: () = {
            fn run() $body
            #[used]
            #[unsafe(link_section = ".ktest")]
            static TEST: $crate::ktest::KTest = $crate::ktest::KTest {
                name: concat!(module_path!(), "::", stringify!($name)),
                should_panic: $sp,
                expected: $expected,
                f: run,
            };
        };
    };
}
pub(crate) use ktest;

// Linker symbols, never called or passed across an FFI boundary.
#[allow(improper_ctypes)]
unsafe extern "C" {
    /// The `.ktest` section, as a typed array whose length only the linker knows: it ends at
    /// `__ktest_end`.
    static __ktest_start: [KTest; 0];
    static __ktest_end: [KTest; 0];
}

fn tests() -> &'static [KTest] {
    let start = (&raw const __ktest_start).cast::<KTest>();
    // Only the end's address is used, never a pointer derived from it: the slice is built from
    // `__ktest_start` alone.
    let bytes = (&raw const __ktest_end).addr() - start.addr();
    // SAFETY: the linker places only `KTest` statics (8-byte aligned, from `ktest!`) between
    // the two symbols, so `start` begins `bytes / size_of::<KTest>()` initialised, immutable
    // `KTest`s that live for the whole run.
    unsafe { core::slice::from_raw_parts(start, bytes / size_of::<KTest>()) }
}

/// Waits (sleeping) until `job`'s usage is `expected`, at most `deadline_ns` from now, and
/// panics with the usage it saw if it is not. Only for a release that is deferred by design
/// (invariant J7 names them): an object a deferred-work thread holds for a moment while it
/// delivers to it (a port it posts a packet to, a timer it has taken to fire). The job
/// references a job's last heap page hands to the deferred-work thread change no usage;
/// [`crate::mm::heap::settle_releases`] waits for those. Everything else a process or thread
/// was charged is back when its `SIG_EXITED` is seen, so a test of that asserts at once, never
/// through this.
pub fn settle_usage(
    job: &crate::object::job::Job,
    expected: sumi_abi::JobLimits,
    deadline_ns: u64,
) {
    let start = crate::time::nanos_since_boot();
    loop {
        crate::mm::heap::settle_releases();
        let usage = job.usage();
        if usage == expected {
            return;
        }
        assert!(
            crate::time::nanos_since_boot().saturating_sub(start) < deadline_ns,
            "usage did not settle within {deadline_ns} ns: {usage:?}, expected {expected:?}"
        );
        crate::sched::sleep(1_000_000);
    }
}

/// The test currently executing, read by the panic handler.
///
/// Deliberately one global rather than per-CPU or per-thread state: the harness runs one test at
/// a time, only on the bootstrap CPU, and a panic in *any* thread (e.g. one a test spawned, as in
/// `kernel_stack_overflow`) belongs to the running test.
static CURRENT: AtomicPtr<KTest> = AtomicPtr::new(core::ptr::null_mut());

/// The tests whose kernel heap peaks (above what the kernel held as they began) were highest,
/// highest first: what the kernel reserve must cover, test by test.
static PEAKS: crate::sync::IrqSpinLock<[(&str, usize); 8]> =
    crate::sync::IrqSpinLock::new([("", 0); 8]);

fn run_one(t: &'static KTest) {
    // Jobs an earlier test let go of are dropped first (their last pages hand them to the
    // deferred-work thread), so they do not change this test's usages under it.
    crate::mm::heap::settle_releases();
    crate::mm::heap::reset_kernel_peak();
    let (base, _) = crate::mm::heap::kernel_bytes();
    CURRENT.store(t as *const KTest as *mut KTest, Ordering::SeqCst);
    (t.f)();
    CURRENT.store(core::ptr::null_mut(), Ordering::SeqCst);
    let (_, peak) = crate::mm::heap::kernel_bytes();
    let mut peaks = PEAKS.lock();
    if let Some(at) = peaks.iter().position(|&(_, p)| peak - base > p) {
        let last = peaks.len() - 1;
        peaks.copy_within(at..last, at + 1);
        peaks[at] = (t.name, peak - base);
    }
    drop(peaks);
    // A charging scope that outran its headroom is a kernel bug even when the test passed
    // (the scope failed with `NoMemory`, which a test may have expected for other reasons):
    // the count must stay 0 across the whole suite.
    let overruns = crate::mm::heap::overruns();
    if overruns != 0 {
        serial_println!(
            "test {} ... FAILED ({overruns} charging scopes outran their headroom)",
            t.name
        );
        qemu::exit(QemuExit::Failure);
    }
    // A user copy that faulted on a fill-on-touch page where it could not fill it (under a
    // lock, or with interrupts off) is a call site whose `fill_user` is missing, even when
    // the test passed: the count must stay 0 across the whole suite (invariant M8).
    let misses = crate::user::usercopy::locked_misses();
    if misses != 0 {
        serial_println!(
            "test {} ... FAILED ({misses} user copies found a fill-on-touch page not filled)",
            t.name
        );
        qemu::exit(QemuExit::Failure);
    }
}

/// Logs the kernel's own heap pages (allocated outside any charging scope), now and at most
/// since boot: what the kernel reserve must cover.
fn log_kernel_heap(when: &str) {
    let (now, peak) = crate::mm::heap::kernel_bytes();
    serial_println!(
        "ktest: kernel heap {when}: {} KiB held, at most {} KiB since boot",
        now >> 10,
        peak >> 10
    );
}

/// Fails the boot if two tests share a name (selection by name would be ambiguous).
fn check_unique_names() {
    let all = tests();
    for (i, a) in all.iter().enumerate() {
        if all[..i].iter().any(|b| b.name == a.name) {
            serial_println!("ktest: duplicate test name `{}`", a.name);
            qemu::exit(QemuExit::Failure);
        }
    }
}

/// The most runs `ktest_repeat=<n>` may ask for.
const REPEAT_MAX: u32 = 1000;

/// The value of the command-line word `<key><value>` (`key` ends in `=`), if present.
fn word<'a>(cmdline: &'a str, key: &str) -> Option<&'a str> {
    cmdline.split_whitespace().find_map(|w| w.strip_prefix(key))
}

/// The run count `ktest_repeat=<value>` asks for: 1 to [`REPEAT_MAX`].
fn repeat_count(value: &str) -> Option<u32> {
    value
        .parse::<u32>()
        .ok()
        .filter(|n| (1..=REPEAT_MAX).contains(n))
}

/// Runs the tests selected by `cmdline` and exits QEMU. Never returns.
///
/// With `ktest=<name>` only that test runs: a `should_panic` test passes in the panic handler;
/// a normal one prints its `ok` line and `ktest: 1 passed` (ruling R5). With `ktest_repeat=<n>`
/// as well (1 to [`REPEAT_MAX`]; a `should_panic` test only 1), a normal test runs `n` times in
/// this boot, each run printing its `ok` line, then `ktest: <name> passed <n> times` and
/// `ktest: <n> passed`. Otherwise every normal test runs, and the `should_panic` tests are
/// listed for the runner to boot one by one.
pub fn run(cmdline: &str) -> ! {
    let selected = word(cmdline, "ktest=");
    let repeat = word(cmdline, "ktest_repeat=");
    let runs = repeat.map(|value| {
        repeat_count(value).unwrap_or_else(|| {
            serial_println!("ktest: bad ktest_repeat value `{value}` (1 to {REPEAT_MAX})");
            qemu::exit(QemuExit::Failure)
        })
    });
    if let Some(name) = selected {
        check_unique_names();
        let Some(t) = tests().iter().find(|t| t.name == name) else {
            serial_println!("ktest: no test `{name}`");
            qemu::exit(QemuExit::Failure);
        };
        if t.should_panic {
            if let Some(n) = runs.filter(|&n| n != 1) {
                serial_println!(
                    "ktest: `{}` is a should_panic test and ends the boot: ktest_repeat={n} refused",
                    t.name
                );
                qemu::exit(QemuExit::Failure);
            }
            run_one(t);
            // Reaching here means a should_panic test returned normally.
            serial_println!("test {} ... FAILED (did not panic)", t.name);
            qemu::exit(QemuExit::Failure);
        }
        let n = runs.unwrap_or(1);
        for _ in 0..n {
            run_one(t);
            serial_println!("test {} ... ok", t.name);
        }
        if runs.is_some() {
            serial_println!("ktest: {} passed {n} times", t.name);
        }
        serial_println!("ktest: {n} passed");
        qemu::exit(QemuExit::Success);
    }
    if let Some(value) = repeat {
        serial_println!("ktest: ktest_repeat={value} needs ktest=<name>");
        qemu::exit(QemuExit::Failure);
    }

    check_unique_names();
    log_kernel_heap("before the tests");
    let should_panic = tests().iter().filter(|t| t.should_panic).count();
    serial_println!("ktest: should_panic_count {should_panic}");

    for t in tests().iter().filter(|t| t.should_panic) {
        serial_println!("ktest: should_panic {}", t.name);
    }
    let mut passed = 0;
    for t in tests().iter().filter(|t| !t.should_panic) {
        run_one(t);
        serial_println!("test {} ... ok", t.name);
        passed += 1;
    }
    log_kernel_heap("after the tests");
    for (name, peak) in PEAKS.lock().iter().filter(|(_, p)| *p > 0) {
        serial_println!("ktest: kernel heap peak {} KiB in {name}", peak >> 10);
    }
    serial_println!("ktest: {passed} passed");
    qemu::exit(QemuExit::Success)
}

/// How much of a panic message an `expected` string is matched against.
pub const MESSAGE_PREFIX: usize = 256;

/// Keeps the first [`MESSAGE_PREFIX`] bytes written to it (no allocation: the panic may have
/// happened inside the allocator).
struct Prefix {
    buf: [u8; MESSAGE_PREFIX],
    len: usize,
}

impl Write for Prefix {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let n = s.len().min(MESSAGE_PREFIX - self.len);
        self.buf[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

fn message_contains(info: &PanicInfo, needle: &str) -> bool {
    let mut p = Prefix {
        buf: [0; MESSAGE_PREFIX],
        len: 0,
    };
    let _ = write!(p, "{}", info.message());
    contains(&p.buf[..p.len], needle.as_bytes())
}

/// Whether `needle` occurs in `haystack`. Runs in the panic handler, so it must not panic.
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    needle.is_empty() || haystack.windows(needle.len()).any(|w| w == needle)
}

/// The command-line word with which a panic goes on to its page's wait and restart instead of
/// ending the boot ([`on_panic`]): for the panic page's boots (`panic_halt`, `panic_reboot`).
const PANIC_TEST_WAIT: &str = "sumi.panic_test_wait=1";

/// Whether this boot tests the panic page's wait ([`PANIC_TEST_WAIT`]).
pub fn panic_test_wait() -> bool {
    crate::boot::cmdline()
        .split_whitespace()
        .any(|w| w == PANIC_TEST_WAIT)
}

/// Called by the panic handler after it reported the panic; `others_stopped` says whether
/// every other core stopped first, and `on_screen` whether the whole page was drawn on the
/// framebuffer (a `should_panic` test fails if either is false). Ends the boot, unless it
/// tests the panic page's wait ([`PANIC_TEST_WAIT`]): then, if every other core stopped and
/// the page was drawn whole, it returns, and the panic goes on to wait and restart; otherwise
/// it fails the boot.
pub fn on_panic(info: &PanicInfo, others_stopped: bool, on_screen: bool) {
    if panic_test_wait() {
        if !(others_stopped && on_screen) {
            serial_println!(
                "ktest: the panic page FAILED (other cores stopped: {others_stopped}, page drawn whole: {on_screen})"
            );
            qemu::exit(QemuExit::Failure);
        }
        serial_println!("ktest: {PANIC_TEST_WAIT}: the panic goes on to wait and restart");
        return;
    }
    let cur = CURRENT.load(Ordering::SeqCst);
    if cur.is_null() {
        serial_println!("ktest: panic outside a test");
        qemu::exit(QemuExit::Failure);
    }
    // SAFETY: CURRENT only ever holds a pointer to a `'static` KTest.
    let t = unsafe { &*cur };
    if t.should_panic {
        if let Some(expected) = t.expected
            && !message_contains(info, expected)
        {
            serial_println!(
                "test {} ... FAILED (panic message lacks `{expected}`)",
                t.name
            );
            qemu::exit(QemuExit::Failure);
        }
        if !others_stopped {
            serial_println!("test {} ... FAILED (other cores still running)", t.name);
            qemu::exit(QemuExit::Failure);
        }
        if !on_screen {
            serial_println!("test {} ... FAILED (panic not on screen)", t.name);
            qemu::exit(QemuExit::Failure);
        }
        serial_println!("test {} ... ok (panicked as expected)", t.name);
        qemu::exit(QemuExit::Success);
    }
    serial_println!("test {} ... FAILED", t.name);
    qemu::exit(QemuExit::Failure)
}

ktest!(harness_runs, {
    // `black_box`, so the assertion is not two constants clippy calls identical.
    assert_eq!(core::hint::black_box(1) + 1, 2);
});
ktest!(should_panic harness_catches_panic, {
    panic!("expected");
});
ktest!(repeat_counts_are_1_to_1000, {
    assert_eq!(repeat_count("1"), Some(1));
    assert_eq!(repeat_count("1000"), Some(1000));
    assert_eq!(repeat_count("0"), None);
    assert_eq!(repeat_count("1001"), None);
    assert_eq!(repeat_count("-1"), None);
    assert_eq!(repeat_count("x"), None);
    assert_eq!(repeat_count(""), None);
    assert_eq!(word("a ktest=x ktest_repeat=5", "ktest="), Some("x"));
    assert_eq!(word("a ktest=x ktest_repeat=5", "ktest_repeat="), Some("5"));
    assert_eq!(word("ktest_repeat=5", "ktest="), None);
});
ktest!(contains_accepts_any_needle, {
    assert!(contains(b"error code 0x1", b"code 0x1"));
    assert!(!contains(b"code", b"code 0x1"));
    assert!(!contains(b"", b"x"));
    // An empty needle is in everything (and must not panic: `windows(0)` would).
    assert!(contains(b"abc", b""));
    assert!(contains(b"", b""));
});
