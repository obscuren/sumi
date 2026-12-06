#![no_std]
#![no_main]

extern crate alloc;

mod arch;
mod boot;
mod klog;
#[cfg(feature = "ktest")]
mod ktest;
mod mm;
mod panic;
mod qemu;
mod sync;
mod time;

use arch::x86_64::{apic, gdt, idt, serial};
use klog::kinfo;

/// Kernel entry point, called by Limine on the bootstrap CPU.
#[unsafe(no_mangle)]
pub extern "C" fn kmain() -> ! {
    serial::init();
    gdt::init();
    idt::init();
    assert!(boot::BASE_REVISION.is_supported());
    let (hz, from_limine) = time::init();
    klog::init();
    kinfo!(tag: "kmain", "Sumi {}", env!("CARGO_PKG_VERSION"));
    kinfo!(tag: "cpu", "GDT, TSS and IDT loaded (#DF on IST1)");
    let (mut usable, mut regions) = (0u64, 0u64);
    for e in boot::memory_map() {
        if e.kind == boot::memmap::USABLE {
            usable += e.length;
            regions += 1;
        }
    }
    kinfo!(tag: "mem", "{} MiB usable in {} regions", usable >> 20, regions);
    kinfo!(
        tag: "time",
        "TSC {} MHz ({})",
        hz / 1_000_000,
        if from_limine { "bootloader" } else { "PIT calibration" }
    );
    mm::pmm::init();
    mm::vmm::init();
    mm::heap::init();
    apic::init();
    x86_64::instructions::interrupts::enable();
    kinfo!(tag: "apic", "timer {} Hz", apic::TIMER_HZ);
    #[cfg(feature = "ktest")]
    ktest::run(boot::cmdline());
    #[cfg(not(feature = "ktest"))]
    halt_forever()
}

/// Idles with interrupts enabled; the timer wakes the CPU every tick.
#[cfg(not(feature = "ktest"))]
fn halt_forever() -> ! {
    loop {
        x86_64::instructions::hlt();
    }
}
