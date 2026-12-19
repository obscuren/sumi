//! EL1 bring-up for QEMU virt, shared by system and test boots.
use crate::boot;
use core::{
    arch::asm,
    fmt::{self, Write},
};

#[cfg(arm_boot_check)]
mod checks;
pub mod clock;
pub(crate) mod context;
pub mod display;
mod dtb;
pub mod entropy;
pub(crate) mod gic;
pub mod interrupts;
pub(crate) mod its;
pub mod lines;
pub(crate) mod paging;
pub mod pci;
pub mod percpu;
pub mod power;
pub(crate) mod smp;
pub mod stack_pages;
pub mod syscall;
pub mod uaccess;
pub(crate) mod uart;
mod user;
#[path = "../vectors.rs"]
pub mod vectors;

/// Physical addresses in virt's 48-bit translation regime.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PhysAddr(u64);

impl PhysAddr {
    pub const fn zero() -> Self {
        Self(0)
    }

    pub fn new(value: u64) -> Self {
        assert!(value < 1 << 48);
        Self(value)
    }

    pub fn as_u64(self) -> u64 {
        self.0
    }
}

pub(crate) struct Console;
impl Write for Console {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for byte in text.bytes() {
            uart::put(byte);
        }
        Ok(())
    }
}

#[cfg(arm_boot_check)]
fn power_off() -> ! {
    power::shutdown(false)
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
    interrupts::disable();
    if crate::panic::PANICKING.swap(true, core::sync::atomic::Ordering::AcqRel) {
        power::halt();
    }
    let _ = writeln!(Console, "\nARM panic: {info}");
    #[cfg(arm_boot_check)]
    {
        power_off()
    }
    #[cfg(not(arm_boot_check))]
    {
        let stopped = gic::stop_others();
        let shown = crate::panic_page::show(info, stopped);
        #[cfg(feature = "ktest")]
        crate::ktest::on_panic(info, stopped, shown.drawn.whole());
        crate::panic_page::wait_and_restart(shown)
    }
}

const _: () = assert!(boot::MP_INFO_EXTRA_ARGUMENT == 32);

#[unsafe(no_mangle)]
pub extern "C" fn kmain() -> ! {
    // SAFETY: Limine enters on the bootstrap processor with an EL1 stack.
    unsafe {
        paging::init();
    }
    let el: u64;
    let (hz, _) = crate::time::init();
    percpu::init(0);
    unsafe {
        asm!("mrs {}, CurrentEL", out(reg) el);
    }
    writeln!(Console, "\nSumi aarch64 EL{} counter={hz}", el >> 2).unwrap();
    assert_eq!(el, 4);
    assert_ne!(hz, 0);
    assert!(boot::BASE_REVISION.is_supported());
    boot::init();
    let tree = boot::take_device_tree().expect("Limine DTB");
    let board = dtb::discover(tree).expect("unsupported virt device tree");
    writeln!(Console, "DTB {board:?}").unwrap();
    // This first-stage table maps only the low-memory virt profile.
    assert_eq!(board.uart, uart::UART as u64);
    assert_eq!(board.gic, gic::DIST as u64);
    assert_eq!(board.redistributors, gic::REDIST as u64);
    assert_eq!(board.timer, gic::TIMER as u32);
    assert_eq!(board.ecam, pci::ECAM as u64);
    if let Some(rtc) = board.rtc {
        clock::set_rtc(rtc);
    }
    let usable: u64 = boot::memory_map()
        .iter()
        .filter(|e| e.kind == boot::memmap::USABLE)
        .map(|e| e.length)
        .sum();
    assert!(usable > 0);
    #[cfg(not(arm_boot_check))]
    let fb = initialize_display(board.ecam as usize);
    #[cfg(not(arm_boot_check))]
    crate::panic_page::init();
    let free = crate::mm::pmm::init(crate::panic_page::kept_page());
    #[cfg(arm_boot_check)]
    {
        let frame = crate::mm::pmm::alloc_frame().expect("PMM round trip");
        assert_eq!(crate::mm::pmm::free_frames(), free - 1);
        crate::mm::pmm::free_frame(frame);
        assert_eq!(crate::mm::pmm::free_frames(), free);
    }
    writeln!(Console, "PMM: {free} free frames").unwrap();
    #[cfg(arm_boot_check)]
    let fb = initialize_display(board.ecam as usize);
    crate::mm::heap::init();
    crate::mm::vmm::init();
    let seed = board.seed_offset.map(|(at, len)| &mut tree[at..at + len]);
    #[cfg(not(arm_boot_check))]
    crate::random::init(seed);
    #[cfg(arm_boot_check)]
    {
        let used = crate::mm::heap::kernel_bytes().0;
        {
            let mut bytes = alloc::vec![0u8; 65537];
            for (i, byte) in bytes.iter_mut().enumerate() {
                *byte = i as u8;
            }
            assert!(bytes.iter().enumerate().all(|(i, b)| *b == i as u8));
            assert!(crate::mm::heap::kernel_bytes().0 >= used + bytes.len());
        }
        assert_eq!(crate::mm::heap::kernel_bytes().0, used);
        writeln!(Console, "heap: shared allocator round trip passed").unwrap();
        let previous = crate::log_ring::published();
        crate::random::init(seed);
        if let Some((at, len)) = board.seed_offset {
            assert!(tree[at..at + len].iter().all(|&b| b == 0));
        }
        assert_eq!(crate::log_ring::published(), previous + 1);
        let mut verified = false;
        crate::log_ring::last_records_unlocked(1, |record| {
            assert_eq!(record.tag, "random");
            assert!(matches!(
                record.level,
                sumi_abi::LOG_OK | sumi_abi::LOG_WARN
            ));
            verified = true;
        });
        assert!(verified);
        writeln!(Console, "log: framebuffer and ring passed").unwrap();
        let mut first = [0; sumi_abi::RANDOM_GET_MAX];
        let mut second = [0; sumi_abi::RANDOM_GET_MAX];
        crate::random::fill(&mut first);
        crate::random::fill(&mut second);
        assert!(first != second);
        crate::random::wipe(&mut first);
        crate::random::wipe(&mut second);
        assert!(first.iter().chain(&second).all(|b| *b == 0));
        writeln!(Console, "ChaCha20: generation and erasure passed").unwrap();
    }
    let mp = boot::mp().expect("MP response");
    assert_eq!(
        mp.cpus.iter().filter(|c| c.mpidr == mp.bsp_mpidr).count(),
        1
    );
    // SAFETY: only the BSP handles interrupts during this boot phase.
    unsafe {
        user::install_vectors();
        gic::init(hz);
    }
    if board.its.is_some() {
        its::init(gic::bsp_redistributor());
        writeln!(Console, "GICv3 ITS: PCI MSI-X enabled").unwrap();
    }
    // SAFETY: the single bootstrap entry owns the complete CPU list.
    unsafe {
        smp::start(mp);
    }
    #[cfg(arm_boot_check)]
    {
        gic::check_ipi(mp.cpus.len());
        writeln!(
            Console,
            "GICv3: {} secondary CPUs acknowledged",
            mp.cpus.len() - 1
        )
        .unwrap();
        gic::check(hz, mp.cpus.len());
        // SAFETY: the timer test has masked interrupts and the APs are parked.
        unsafe {
            context::check();
            stack_pages::check_reuse();
        }
        writeln!(Console, "context: 64 stack switches with FP and TLS checks").unwrap();
        writeln!(
            Console,
            "GICv3: 3 timer interrupts on each of {} CPUs",
            mp.cpus.len()
        )
        .unwrap();
        let module = boot::modules().next().expect("initrd");
        assert!(module.path.ends_with("/boot/sumi.initrd"));
        let archive = sumi_initrd::Archive::new(module.bytes);
        assert_eq!(archive.find("etc/arch"), Some(&b"aarch64"[..]));
    }
    writeln!(
        Console,
        "RAM={usable} CPUs={} display={}x{}",
        mp.cpus.len(),
        fb.width,
        fb.height
    )
    .unwrap();
    #[cfg(arm_boot_check)]
    assert_eq!(boot::cmdline(), "arm-boot-check");
    // The boot check returns no boot memory: its root job is made here.
    #[cfg(arm_boot_check)]
    {
        let root = crate::object::job::Job::init_root().limits();
        crate::klog::kok!(tag: "job", "root job: {} MiB kernel heap, {} frames",
            root.kernel_bytes >> 20, root.frames);
    }
    crate::object::authority::init();
    #[cfg(arm_boot_check)]
    {
        crate::sched::init(checks::run)
    }
    #[cfg(not(arm_boot_check))]
    {
        crate::sched::init(system)
    }
}

#[cfg(not(arm_boot_check))]
fn system() {
    gic::start_periodic();
    smp::start_schedulers();
    crate::mm::boot_memory::reclaim();
    crate::init_root_job();
    #[cfg(feature = "ktest")]
    crate::ktest::run(boot::cmdline());
    #[cfg(not(feature = "ktest"))]
    {
        let init = crate::start_init();
        let result = init.wait_exit();
        crate::klog::kinfo!(tag:"kmain","init: ended with {result:?}");
    }
}

pub mod tlb;
pub mod vm;

fn initialize_display(ecam: usize) -> boot::Framebuffer {
    let fb = display::init(ecam);
    assert!(fb.validate());
    // SAFETY: exclusive display BAR, permanently mapped in the MMIO window.
    unsafe { crate::klog::init_with(Some(&fb), paging::MMIO as u64) };
    assert!(crate::klog::kept_framebuffer().is_some());
    fb
}
