//! The kernel panic handler.
//!
//! A panic stops the machine: the handler disables interrupts first, so the timer can no longer
//! preempt the panicking thread, then stops every other core (`smp::stop_other_cores`, with an
//! NMI), so nothing else (user threads included) runs on a broken kernel and the report comes
//! out whole. Only then does it report (`panic_page::show`, consoles spec §8): the `PANIC:`
//! line and the page's text on serial, the text into the kept page, and the page on the screen
//! (`klog::panic_print`, which takes the log lock over from a halted holder and the framebuffer
//! back from whoever has it). Then it waits for a key, or counts down (`sumi.panic=`), and
//! restarts the machine (`panic_page::wait_and_restart`). A panic on a second core meanwhile
//! halts that core: the first panic is the one reported. A nested panic (the report itself
//! faulted) prints one line and restarts at once.

use core::panic::PanicInfo;
use core::sync::atomic::{AtomicU32, Ordering};

use x86_64::instructions::interrupts;

use crate::arch::x86_64::serial::{self, serial_println};
use crate::arch::x86_64::{cpu, smp};

/// No core is panicking.
const NONE: u32 = u32::MAX;

/// The local APIC id of the core that panicked first ([`NONE`] before). By APIC id, which
/// CPUID gives on any core at any time, even before its per-CPU data exists.
static PANICKING: AtomicU32 = AtomicU32::new(NONE);

/// Whether a core has begun a panic. From then on a lock that a halted core may hold, or hold
/// a ticket for, is only tried, never waited for (the kernel heap's: `mm::heap`).
pub fn in_progress() -> bool {
    PANICKING.load(Ordering::SeqCst) != NONE
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    interrupts::disable();
    let me = cpu::cpuid_apic_id();
    if let Err(first) = PANICKING.compare_exchange(NONE, me, Ordering::SeqCst, Ordering::SeqCst) {
        if first != me {
            // Another core panicked first: it reports, and stops this one.
            smp::halt_here();
        }
        // Printing the message may be what panicked: print nothing of it. The newline ends any
        // partly printed first message.
        serial_println!("\nPANIC (nested)");
        #[cfg(feature = "ktest")]
        crate::qemu::exit(crate::qemu::QemuExit::Failure);
        // Formatting or drawing the page failed: restart at once (consoles spec §8.2 promises
        // a restart). The first panic wrote the kept page before it drew, so a fault while
        // drawing still leaves the report for the next boot. `restart` takes no lock, maps
        // nothing and allocates nothing.
        #[cfg(not(feature = "ktest"))]
        crate::arch::x86_64::reset::restart();
    }
    let (stopped, running) = smp::stop_other_cores();
    if stopped | running != 0 {
        // A stopped core may have been in the middle of a line: start a fresh one.
        serial::write_bytes(b"\n");
    }
    serial_println!("PANIC: {info}");
    if running != 0 {
        serial_println!("panic: cores {} did not stop", smp::display_cores(running));
    }
    // Every other core confirmed it halted (or there is none): a log lock held by one of them,
    // or by this core, is never released, so the screen output may take it.
    let shown = crate::panic_page::show(info, running == 0);
    #[cfg(feature = "ktest")]
    {
        serial_println!(
            "panic: {} of {} characters on screen",
            shown.drawn.cells,
            shown.drawn.chars
        );
        smp::test_report_late_core();
        // Exits QEMU, unless the boot tests the page's wait (`sumi.panic_test_wait=1`).
        crate::ktest::on_panic(info, running == 0, shown.drawn.whole());
    }
    crate::panic_page::wait_and_restart(shown)
}

#[cfg(feature = "ktest")]
mod tests {
    use core::fmt;

    use x86_64::instructions::interrupts;

    use crate::ktest::ktest;
    use crate::sched;

    /// Displays the interrupt state at the time it is formatted, i.e. inside the panic handler.
    struct InterruptState;

    impl fmt::Display for InterruptState {
        fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str(if interrupts::are_enabled() {
                "on"
            } else {
                "off"
            })
        }
    }

    fn panic_with_interrupts_on() {
        assert!(interrupts::are_enabled());
        panic!("handler ran with interrupts {InterruptState}");
    }

    // The message is formatted lazily, each time it is printed or matched, so the expected
    // text proves interrupts are off by the time the harness checks the panic: the timer can
    // no longer preempt the panicking thread before it exits QEMU.
    ktest!(should_panic(expected = "handler ran with interrupts off") panic_disables_interrupts, {
        let t = sched::spawn_kernel(panic_with_interrupts_on, "panicker").expect("a thread");
        sched::join(t);
    });
}
