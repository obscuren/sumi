//! The Sumi kernel: [`kmain`] brings up the bootstrap core (descriptor tables, memory, time,
//! interrupts, the I/O APICs from ACPI, the hardware authority, the scheduler), then
//! [`kmain_thread`] starts the other cores and either runs the kernel tests (feature `ktest`) or
//! starts `init` from the initial ramdisk with the root job and the authorities (design
//! spec §8.1, §8.2) and waits for it, which never ends.
#![no_std]
#![no_main]

extern crate alloc;

mod arch;
mod boot;
mod klog;
#[cfg(feature = "ktest")]
mod ktest;
mod log_ring;
mod mm;
mod object;
mod panic;
mod panic_page;
mod qemu;
mod random;
mod sched;
mod sync;
mod time;
mod user;

use arch::x86_64::{acpi, apic, cpu, gdt, idt, serial, smp};
use klog::{kinfo, kok};
use object::job::Job;

/// Kernel entry point, called by Limine on the bootstrap CPU.
#[unsafe(no_mangle)]
pub extern "C" fn kmain() -> ! {
    serial::init();
    gdt::init_boot();
    idt::load();
    assert!(boot::BASE_REVISION.is_supported());
    let (hz, from_limine) = time::init();
    klog::init();
    // Before anything else logs: a report kept from the last boot is the boot log's second
    // line (after `fb`), and the kept page must be known before the frame allocator exists.
    panic_page::init();
    kok!(tag: "cpu", "GDT, TSS and IDT loaded (#DF on IST1)");
    let (mut usable, mut regions) = (0u64, 0u64);
    for e in boot::memory_map() {
        if e.kind == boot::memmap::USABLE {
            usable += e.length;
            regions += 1;
        }
    }
    kinfo!(tag: "mem", "{} MiB usable in {} regions", usable >> 20, regions);
    kok!(
        tag: "time",
        "TSC {} MHz ({})",
        hz / 1_000_000,
        if from_limine { "bootloader" } else { "PIT calibration" }
    );
    random::init();
    mm::pmm::init();
    mm::vmm::init();
    mm::heap::init();
    assert!(
        cpu::init_core(0, cpu::cpuid_apic_id()),
        "core 0 cannot run threads"
    );
    apic::init();
    acpi::init();
    object::irq::init();
    x86_64::instructions::interrupts::enable();
    kok!(tag: "apic", "timer {} Hz", apic::TIMER_HZ);
    let root = Job::init_root().limits();
    kok!(
        tag: "job",
        "root job: {} MiB kernel heap, {} frames",
        root.kernel_bytes >> 20,
        root.frames
    );
    object::authority::init();
    sched::init(kmain_thread)
}

/// The rest of the boot flow, as the first kernel thread (on a guarded kernel stack): starts the
/// other cores, then the tests or `init` (from the ramdisk). When it returns, only the
/// idle threads are left.
fn kmain_thread() {
    smp::start_aps();
    #[cfg(feature = "ktest")]
    ktest::run(boot::cmdline());
    #[cfg(not(feature = "ktest"))]
    {
        let (initrd, archive) = user::initrd();
        let init = archive
            .find("bin/init")
            .unwrap_or_else(|| panic!("initrd has no bin/init"));
        let files = archive
            .entries()
            .map_while(Result::ok)
            .filter(|e| e.kind == sumi_initrd::EntryKind::File)
            .count();
        kok!(
            tag: "initrd",
            "{} files, {} KiB",
            files,
            archive.bytes().len().div_ceil(1024)
        );
        let sysimage = user::sysimage();
        // Both modules are used in place (phase 7.8 Task 1): no job pays for their pages, so
        // the root job's usage here, before `init`, stays 0 (before Task 1 it was the two
        // copies, exactly these page counts). Their size shows in the root job's cap instead
        // (`root job: … N frames` above); what the boot and the sessions use, `init` logs
        // later (`root job uses <u> of its <l> frames, <f> free`).
        kok!(
            tag: "job",
            "boot modules in place: ramdisk {} pages, image {} pages, paid by no job ({} used)",
            initrd.page_count(),
            sysimage.page_count(),
            Job::root().usage().frames
        );
        // Init gets the debug log, the root job, the authorities and the ramdisk (spec §8.2).
        let (handles, names) = user::init_bootstrap(initrd, sysimage);
        let (_, init) = user::process::spawn(
            &Job::root(),
            init,
            "init",
            user::identity::Identity::ROOT,
            handles,
            &names,
        )
        .unwrap_or_else(|e| panic!("init: cannot load: {e:?}"));
        let status = init.wait_exit();
        match status {
            sched::ExitStatus::Exited(code) => kinfo!(tag: "kmain", "init: exited with {code}"),
            killed => kinfo!(tag: "kmain", "init: ended with {killed:?}"),
        }
    }
}
