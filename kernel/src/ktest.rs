//! In-kernel test harness (feature `ktest`).
//!
//! `ktest!` places a `KTest` descriptor in the `.ktest` section; the linker script brackets that
//! section with `__ktest_start`/`__ktest_end`, which `run` walks.

use core::sync::atomic::{AtomicPtr, Ordering};

use crate::arch::x86_64::serial::serial_println;
use crate::qemu::{self, QemuExit};

pub struct KTest {
    pub name: &'static str,
    pub should_panic: bool,
    pub f: fn(),
}

/// Declares a kernel test: `ktest!(name, { .. })` or `ktest!(should_panic name, { .. })`.
macro_rules! ktest {
    (should_panic $name:ident, $body:block) => {
        $crate::ktest::ktest!(@emit $name, true, $body);
    };
    ($name:ident, $body:block) => {
        $crate::ktest::ktest!(@emit $name, false, $body);
    };
    (@emit $name:ident, $sp:expr, $body:block) => {
        const _: () = {
            fn run() $body
            #[used]
            #[unsafe(link_section = ".ktest")]
            static TEST: $crate::ktest::KTest = $crate::ktest::KTest {
                name: concat!(module_path!(), "::", stringify!($name)),
                should_panic: $sp,
                f: run,
            };
        };
    };
}
pub(crate) use ktest;

unsafe extern "C" {
    static __ktest_start: u8;
    static __ktest_end: u8;
}

fn tests() -> &'static [KTest] {
    // SAFETY: the linker places only `KTest` statics (8-byte aligned) between the two symbols.
    unsafe {
        let start = core::ptr::addr_of!(__ktest_start).cast::<KTest>();
        let end = core::ptr::addr_of!(__ktest_end).cast::<KTest>();
        core::slice::from_raw_parts(start, end.offset_from(start) as usize)
    }
}

/// The test currently executing, read by the panic handler.
static CURRENT: AtomicPtr<KTest> = AtomicPtr::new(core::ptr::null_mut());

fn run_one(t: &'static KTest) {
    CURRENT.store(t as *const KTest as *mut KTest, Ordering::SeqCst);
    (t.f)();
    CURRENT.store(core::ptr::null_mut(), Ordering::SeqCst);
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

/// Runs the tests selected by `cmdline` and exits QEMU. Never returns.
pub fn run(cmdline: &str) -> ! {
    let selected = cmdline
        .split_whitespace()
        .find_map(|w| w.strip_prefix("ktest="));
    if let Some(name) = selected {
        check_unique_names();
        let Some(t) = tests().iter().find(|t| t.name == name && t.should_panic) else {
            serial_println!("ktest: no should_panic test `{name}`");
            qemu::exit(QemuExit::Failure);
        };
        run_one(t);
        // Reaching here means a should_panic test returned normally.
        serial_println!("test {} ... FAILED (did not panic)", t.name);
        qemu::exit(QemuExit::Failure);
    }

    check_unique_names();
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
    serial_println!("ktest: {passed} passed");
    qemu::exit(QemuExit::Success)
}

/// Called by the panic handler after it printed the panic message.
pub fn on_panic() -> ! {
    let cur = CURRENT.load(Ordering::SeqCst);
    if cur.is_null() {
        serial_println!("ktest: panic outside a test");
        qemu::exit(QemuExit::Failure);
    }
    // SAFETY: CURRENT only ever holds a pointer to a `'static` KTest.
    let t = unsafe { &*cur };
    if t.should_panic {
        serial_println!("test {} ... ok (panicked as expected)", t.name);
        qemu::exit(QemuExit::Success);
    }
    serial_println!("test {} ... FAILED", t.name);
    qemu::exit(QemuExit::Failure)
}

ktest!(harness_runs, {
    assert_eq!(1 + 1, 2);
});
ktest!(should_panic harness_catches_panic, {
    panic!("expected");
});
