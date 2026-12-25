//! The Sumi kernel: [`kmain`] copies what it needs of the bootloader's responses
//! (`boot::init`) and brings up the bootstrap core (descriptor tables, memory, time,
//! interrupts, the I/O APICs from ACPI, the hardware authority, the scheduler), then
//! [`kmain_thread`] starts the other cores, returns the bootloader's memory
//! (`mm::boot_memory`), makes the root job, and either runs the kernel tests (feature `ktest`)
//! or starts `init` from the initial ramdisk with the root job and the authorities (design
//! spec §8.1, §8.2) and waits for it, which never ends.
#![no_std]
#![no_main]

mod arch;
#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
mod boot;
extern crate alloc;

#[cfg_attr(arm_boot_check, allow(dead_code, unused_macros))]
mod klog;
#[cfg(feature = "ktest")]
mod ktest;
#[cfg_attr(arm_boot_check, allow(dead_code))]
mod log_ring;
mod mm;
#[cfg_attr(arm_boot_check, allow(unused_imports))]
mod object;
#[cfg(target_arch = "aarch64")]
mod panic {
    use core::sync::atomic::{AtomicBool, Ordering};
    pub static PANICKING: AtomicBool = AtomicBool::new(false);
    pub fn in_progress() -> bool {
        PANICKING.load(Ordering::Acquire)
    }
}
#[cfg(target_arch = "x86_64")]
mod panic;
#[cfg_attr(arm_boot_check, allow(dead_code))]
mod panic_page;
mod placement;
#[cfg(any(target_arch = "x86_64", feature = "ktest"))]
mod qemu;
mod random;
#[cfg_attr(arm_boot_check, allow(dead_code, unused_imports))]
mod sched;
mod sync;
mod time;
#[cfg_attr(arm_boot_check, allow(dead_code, unused_imports))]
mod user;
#[cfg(target_arch = "x86_64")]
use arch::{acpi, apic, cpu, gdt, idt, serial, smp};
#[cfg(target_arch = "x86_64")]
use klog::{kinfo, kok, kwarn};
#[cfg(target_arch = "x86_64")]
use sumi_calibrate::Basis;

/// Kernel entry point, called by Limine on the bootstrap CPU.
#[unsafe(no_mangle)]
#[cfg(target_arch = "x86_64")]
pub extern "C" fn kmain() -> ! {
    serial::init();
    gdt::init_boot();
    idt::load();
    assert!(boot::BASE_REVISION.is_supported());
    boot::init();
    let (hz, basis) = time::init();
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
    report_clock(hz, basis);
    random::init(None);
    let free = mm::pmm::init(panic_page::kept_page());
    kok!(tag: "pmm", "{} MiB free", (free as u64 * sumi_pmm::FRAME_SIZE) >> 20);
    mm::vmm::init();
    mm::heap::init();
    assert!(
        cpu::init_core(0, cpu::cpuid_apic_id()),
        "core 0 cannot run threads"
    );
    apic::init();
    acpi::init();
    object::irq::init();
    crate::arch::interrupts::enable();
    kok!(tag: "apic", "timer {} Hz", apic::TIMER_HZ);
    object::authority::init();
    sched::init(kmain_thread)
}

/// Logs the clock's rate, as a warning if nothing vouches for it: then every time that the kernel
/// or a program measures can be wrong until the machine is switched off.
#[cfg(target_arch = "x86_64")]
fn report_clock(hz: u64, basis: Basis) {
    let mhz = hz / 1_000_000;
    match basis {
        Basis::Bootloader => kok!(tag: "time", "TSC {mhz} MHz (bootloader)"),
        Basis::Measured => kok!(tag: "time", "TSC {mhz} MHz (PIT calibration)"),
        Basis::BootloaderAlone => kwarn!(
            tag: "time",
            "TSC {mhz} MHz (bootloader; the PIT cannot confirm it): the clock may be wrong"
        ),
        Basis::Overruled { told } => kwarn!(
            tag: "time",
            "TSC {mhz} MHz (PIT calibration; the bootloader said {})",
            told / 1_000_000
        ),
        Basis::Unsure { told: None } => kwarn!(
            tag: "time",
            "TSC {mhz} MHz (PIT calibration, but its rounds do not agree): the clock may be wrong"
        ),
        Basis::Unsure { told: Some(told) } => kwarn!(
            tag: "time",
            "TSC {mhz} MHz (PIT calibration, but its rounds do not agree; the bootloader said {}): \
             the clock may be wrong",
            told / 1_000_000
        ),
        Basis::Guess => kwarn!(
            tag: "time",
            "TSC {mhz} MHz (a guess: nothing usable from the PIT or the bootloader): the clock is wrong"
        ),
    }
}

/// The rest of the boot flow, as the first kernel thread (on a guarded kernel stack): starts the
/// other cores, returns the bootloader's memory, makes the root job, then runs the tests or
/// `init` (from the ramdisk). When it returns, only the idle threads are left.
#[cfg(target_arch = "x86_64")]
fn kmain_thread() {
    smp::start_aps();
    mm::boot_memory::reclaim();
    init_root_job();
    #[cfg(feature = "ktest")]
    ktest::run(boot::cmdline());
    #[cfg(not(feature = "ktest"))]
    {
        let init = start_init();
        let status = init.wait_exit();
        match status {
            sched::ExitStatus::Exited(code) => kinfo!(tag: "kmain", "init: exited with {code}"),
            killed => kinfo!(tag: "kmain", "init: ended with {killed:?}"),
        }
    }
}

/// Makes the root job, once the bootloader's memory is back (its frame cap counts it), and logs
/// its caps (`root job: 56 MiB kernel heap, N frames`, the line xtask's floors read).
#[cfg_attr(arm_boot_check, allow(dead_code))]
fn init_root_job() {
    let root = object::job::Job::init_root().limits();
    klog::kok!(
        tag: "job",
        "root job: {} MiB kernel heap, {} frames",
        root.kernel_bytes >> 20,
        root.frames
    );
}

/// Launch the system's first process using the same handles on both architectures.
#[cfg(not(feature = "ktest"))]
fn start_init() -> alloc::sync::Arc<user::process::Process> {
    use klog::kok;
    use object::job::Job;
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
    // The boot module is used in place (phase 7.8 Task 1): no job pays for its pages, so
    // the root job's usage here, before `init`, stays 0 (before Task 1 it was the copy,
    // exactly this page count). Its size shows in the root job's cap instead (`root job:
    // … N frames` above); what the boot and the sessions use, `init` logs later (`root job
    // uses <u> of its <l> frames, <f> free`). The ramdisk is the one module since the
    // system image retired (phase 10 stage 4, Task 10).
    kok!(
        tag: "job",
        "boot modules in place: ramdisk {} pages, paid by no job ({} used)",
        initrd.page_count(),
        Job::root().usage().frames
    );
    // Init gets the debug log, the root job, the authorities and the ramdisk (spec §8.2).
    let (handles, names) = user::init_bootstrap(initrd);
    let (_, init) = user::process::spawn(
        &Job::root(),
        init,
        "init",
        user::identity::Identity::ROOT,
        handles,
        &names,
    )
    .unwrap_or_else(|e| panic!("init: cannot load: {e:?}"));
    init
}
