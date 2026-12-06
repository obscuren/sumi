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
mod sched;
mod sync;
mod time;
mod user;

use arch::x86_64::{apic, gdt, idt, percpu, serial, syscall};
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
    gdt::init_ist_stacks();
    kinfo!(tag: "cpu", "NMI and #MC on guarded IST stacks");
    percpu::init_bsp();
    syscall::init();
    apic::init();
    x86_64::instructions::interrupts::enable();
    kinfo!(tag: "apic", "timer {} Hz", apic::TIMER_HZ);
    sched::init(kmain_thread)
}

/// The rest of the boot flow, as the first kernel thread (on a guarded kernel stack). When it
/// returns, only the idle thread is left.
fn kmain_thread() {
    #[cfg(feature = "ktest")]
    ktest::run(boot::cmdline());
    #[cfg(not(feature = "ktest"))]
    {
        let init = user::loader::spawn_user(user::INIT_ELF, "init")
            .unwrap_or_else(|e| panic!("init: cannot load: {e:?}"));
        let code = sched::join(init);
        kinfo!(tag: "kmain", "init: exited with {code}");
    }
}
