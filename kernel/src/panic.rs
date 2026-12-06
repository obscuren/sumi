//! The kernel panic handler.
//!
//! A panic stops the machine: the handler disables interrupts first, so the timer can no longer
//! preempt the panicking thread and nothing else (user threads included) runs on a broken
//! kernel. (SMP, phase 5, must also stop the other CPUs.)

use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering};

use x86_64::instructions::interrupts;

use crate::arch::x86_64::serial::serial_println;

/// Set by the first panic; a panic while it is handled is reported and stops at once.
static PANICKING: AtomicBool = AtomicBool::new(false);

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    interrupts::disable();
    if PANICKING.swap(true, Ordering::SeqCst) {
        // Printing the message may be what panicked: print nothing of it. The newline ends any
        // partly printed first message.
        serial_println!("\nPANIC (nested)");
        #[cfg(feature = "ktest")]
        crate::qemu::exit(crate::qemu::QemuExit::Failure);
        #[cfg(not(feature = "ktest"))]
        halt();
    }
    serial_println!("PANIC: {info}");
    crate::klog::panic_print(format_args!("PANIC: {info}"));
    #[cfg(feature = "ktest")]
    crate::ktest::on_panic(info);
    #[cfg(not(feature = "ktest"))]
    halt();
}

/// Halts this CPU for good (interrupts are off; the loop resumes after an NMI).
#[cfg(not(feature = "ktest"))]
fn halt() -> ! {
    loop {
        x86_64::instructions::hlt();
    }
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
