//! EL0 exceptions and the Sumi SVC calling convention.
#[cfg(arm_boot_check)]
use super::Console;
use super::interrupts;
use crate::sched;
#[cfg(arm_boot_check)]
use crate::{
    object::job::Job,
    sched::ExitStatus,
    user::{identity::Identity, process},
};
use core::arch::{asm, global_asm};
#[cfg(arm_boot_check)]
use core::{
    fmt::Write,
    sync::atomic::{AtomicUsize, Ordering},
};

#[cfg(arm_boot_check)]
static FILLS: AtomicUsize = AtomicUsize::new(0);
#[cfg(arm_boot_check)]
static NULL: AtomicUsize = AtomicUsize::new(0);
#[cfg(arm_boot_check)]
static SEALED: AtomicUsize = AtomicUsize::new(0);
const PAGE_FAULT: u32 = 14;

#[cfg(arm_boot_check)]
pub fn check(archive: &sumi_initrd::Archive<'_>) {
    let job = Job::root();
    crate::mm::kstack::free(crate::mm::kstack::alloc().unwrap());
    let free = crate::mm::pmm::free_frames();
    for (name, expected) in [
        ("interp_stub", ExitStatus::Exited(70)),
        ("fault_null", ExitStatus::Killed { vector: PAGE_FAULT }),
        ("relro_write", ExitStatus::Killed { vector: PAGE_FAULT }),
        ("exit_zero", ExitStatus::Exited(0)),
    ] {
        let before = job.usage();
        let path = alloc::format!("bin/{name}");
        writeln!(Console, "entering EL0 {name}").unwrap();
        PROTECTED.store(0, Ordering::Relaxed);
        let (_, child) = process::spawn(
            &job,
            archive.find(&path).unwrap(),
            name,
            Identity::ROOT,
            alloc::vec![],
            b"",
        )
        .expect("launch fixture");
        let outcome = child.wait_exit();
        drop(child);
        assert_eq!(outcome, expected);
        assert_eq!(before, job.usage());
        assert_eq!(free, crate::mm::pmm::free_frames());
        let protected = PROTECTED.load(Ordering::Relaxed);
        match name {
            "fault_null" => {
                assert_eq!(NULL.swap(0, Ordering::Relaxed), 1);
                writeln!(Console, "EL0 {name}: translation fault at 0")
            }
            "relro_write" => {
                assert_eq!(SEALED.swap(0, Ordering::Relaxed), 1);
                writeln!(Console, "EL0 {name}: write permission fault in RELRO")
            }
            "interp_stub" => writeln!(Console, "EL0 {name}: exit=70"),
            _ => {
                assert!(protected > 0);
                writeln!(Console, "EL0 {name}: RELRO={protected} exit=0")
            }
        }
        .unwrap();
    }
    let fills = FILLS.load(Ordering::Relaxed);
    assert!(fills > 0);
    writeln!(Console, "EL0 demand faults: {fills}, all charges returned").unwrap();
}

/// # Safety
/// Run once per core before enabling IRQs. Limine enters with SP_EL0.
pub unsafe fn install_vectors() {
    unsafe extern "C" {
        static vectors: u8;
    }
    unsafe {
        // Every CPU may restore a user SIMD context before its first ERET.
        asm!("msr cpacr_el1, {}", "isb",in(reg)0x300000u64);
        asm!("mov x9, sp","msr spsel, #1","mov sp, x9",
            "msr vbar_el1, {vectors}", "isb",
            vectors=in(reg) &raw const vectors,out("x9") _,options(nostack));
    }
}

/// Saved before any Rust call, including an IRQ nested inside a syscall.
/// ESR and FAR are diagnostic snapshots, meaningful only for applicable faults.
#[repr(C, align(16))]
struct TrapFrame {
    x: [u64; 31],
    sp_el0: u64,
    pc: u64,
    state: u64,
    syndrome: u64,
    fault_address: u64,
}
const _: () = {
    assert!(size_of::<TrapFrame>() == 288);
    assert!(core::mem::offset_of!(TrapFrame, sp_el0) == 248);
    assert!(core::mem::offset_of!(TrapFrame, syndrome) == 272);
};

global_asm!(r#"
.balign 2048
.global vectors
vectors:
.rept 4
    b {fatal}
    .balign 128
.endr
    b 5f
    .balign 128
    b 3f
    .balign 128
.rept 2
    b {fatal}
    .balign 128
.endr
    b 2f
    .balign 128
    b 3f
    .balign 128
.rept 6
    b {fatal}
    .balign 128
.endr
.macro save_trap
    sub sp,sp,#288
    .irp n,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30
    str x\n,[sp,#(8*\n)]
    .endr
    mrs x0,sp_el0
    mrs x1,elr_el1
    mrs x2,spsr_el1
    mrs x3,esr_el1
    mrs x4,far_el1
    str x0,[sp,#248]
    stp x1,x2,[sp,#256]
    stp x3,x4,[sp,#272]
    mov x0,sp
.endm
// Do not touch the faulting EL1 stack until we know that the access did
// not hit its guard. TPIDRRO_EL0 is reserved (zero at EL0), TPIDR_EL0 is TLS.
5:
    msr tpidrro_el0,x0
    mrs x0,esr_el1
    lsr x0,x0,#26
    cmp x0,#0x25
    b.ne 6f
    mrs x0,far_el1
    asr x0,x0,#43
    cmn x0,#3
    b.eq 7f
6:
    mrs x0,tpidrro_el0
    msr tpidrro_el0,xzr
    b 2f
7:
    mrs x0,tpidr_el1
    adrp x1,emergency_stacks
    add x1,x1,:lo12:emergency_stacks
    add x0,x0,#1
    add x1,x1,x0,lsl #15
    mov sp,x1
    b {overflow}
.pushsection .bss.emergency_stacks,"aw",%nobits
.balign 16
emergency_stacks:
    .skip 32768 * {max_cpus}
.popsection
2:
    save_trap
    bl {dispatch}
    b 4f
3:
    save_trap
    bl {irq}
4:
    msr daifset,#0xf
    ldr x0,[sp,#248]
    ldp x1,x2,[sp,#256]
    msr sp_el0,x0
    msr elr_el1,x1
    msr spsr_el1,x2
    .irp n,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30
    ldr x\n,[sp,#(8*\n)]
    .endr
    add sp,sp,#288
    eret
.purgem save_trap
"#,fatal=sym fatal,dispatch=sym dispatch,irq=sym irq,overflow=sym overflow,max_cpus=const super::percpu::MAX_CPUS);

extern "C" fn overflow() -> ! {
    panic!("kernel stack guard fault")
}

// Check suspension and cancellation even for an EL0 loop that never traps.
// An interrupt nested inside EL1 must resume its interrupted kernel work.
extern "C" fn irq(frame: &TrapFrame) {
    super::gic::handle();
    sched::preempt_if_asked();
    if frame.state & 0x1f == 0 {
        sched::stop_if_suspended();
        sched::exit_if_killed();
    }
}

extern "C" fn fatal() -> ! {
    let (esr, elr, far): (u64, u64, u64);
    unsafe {
        asm!("mrs {},esr_el1","mrs {},elr_el1","mrs {},far_el1",out(reg)esr,out(reg)elr,out(reg)far);
    }
    panic!("ESR={esr:x} PC={elr:x} FAR={far:x}");
}

#[cfg(arm_boot_check)]
static PROTECTED_START: AtomicUsize = AtomicUsize::new(0);
#[cfg(arm_boot_check)]
static PROTECTED: AtomicUsize = AtomicUsize::new(0);
extern "C" fn dispatch(frame: &mut TrapFrame) {
    let esr = frame.syndrome;
    if frame.state & 0x1f == 5 {
        if let Some(pc) = super::uaccess::fixup(frame.pc, esr, frame.fault_address) {
            frame.pc = pc;
            return;
        }
        fatal()
    }
    assert_eq!(frame.state & 0x1f, 0, "expected AArch64 EL0");
    sched::stop_if_suspended();
    sched::exit_if_killed();
    interrupts::enable();
    let far = frame.fault_address;
    match esr >> 26 {
        0x15 if esr & 0xffff == 0 => {
            let [a, b, c, d, e, f, _, _, nr, ..] = frame.x;
            #[cfg(feature = "ktest")]
            sched::set_in_syscall(true);
            let result = crate::user::syscalls::dispatch(nr, [a, b, c, d, e, f]);
            #[cfg(feature = "ktest")]
            sched::set_in_syscall(false);
            #[cfg(arm_boot_check)]
            if nr == sumi_abi::SYS_VM_PROTECT && result == 0 {
                PROTECTED_START.store(a as usize, Ordering::Relaxed);
                PROTECTED.store(b as usize, Ordering::Relaxed);
            }
            frame.x[0] = result as u64;
        }
        0x24 if esr & 0x480 == 0 && esr & 0x3c == 4 => {
            if let Err(reason) = crate::user::fault::user_page_fault(far, esr) {
                if let crate::user::fault::FaultKill::OverBudget { stack } = reason {
                    interrupts::disable();
                    crate::user::fault::exit_over_budget(far, stack, PAGE_FAULT)
                }
                #[cfg(arm_boot_check)]
                if far == 0 && esr & 64 == 0 {
                    NULL.fetch_add(1, Ordering::Relaxed);
                }
                kill(frame, PAGE_FAULT);
            }
            #[cfg(arm_boot_check)]
            FILLS.fetch_add(1, Ordering::Relaxed);
        }
        0x24 | 0x20 => {
            #[cfg(arm_boot_check)]
            if esr >> 26 == 0x24
                && esr & 0x4ff == 0x4f
                && (far as usize).wrapping_sub(PROTECTED_START.load(Ordering::Relaxed))
                    < PROTECTED.load(Ordering::Relaxed)
            {
                SEALED.fetch_add(1, Ordering::Relaxed);
            }
            kill(frame, PAGE_FAULT);
        }
        0x22 | 0x26 => kill(frame, 13),
        0x2c => kill(frame, 19),
        0x3c => kill(frame, 3),
        _ => kill(frame, 6),
    }
    interrupts::disable();
    sched::preempt_if_asked();
    sched::stop_if_suspended();
    sched::exit_if_killed();
}

fn kill(frame: &TrapFrame, vector: u32) -> ! {
    interrupts::disable();
    if let Some(process) = sched::current_process() {
        let cause = match vector {
            PAGE_FAULT => "#PF page fault",
            3 => "#BRK breakpoint",
            19 => "#FP floating-point exception",
            13 => "#ALIGN alignment fault",
            _ => "#UND undefined instruction",
        };
        if vector == PAGE_FAULT {
            crate::klog::kwarn!(tag:"user","{}: killed by {cause} at {:#x}, far {:#x}",process.name,frame.pc,frame.fault_address);
        } else {
            crate::klog::kwarn!(tag:"user","{}: killed by {cause} at {:#x}, esr {:#x}",process.name,frame.pc,frame.syndrome);
        }
    }
    sched::exit_killed(vector)
}
