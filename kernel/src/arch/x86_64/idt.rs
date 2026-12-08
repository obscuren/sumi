//! Interrupt descriptor table and the handler registry for vectors 32–255.
//!
//! The table is built by hand rather than with `x86_64::structures::idt::InterruptDescriptorTable`:
//! every vector gets the same kind of gate pointing at its stub in `trap.rs`, and the crate's
//! typed table does not expose the reserved exception slots (15, 22–27, 31).

use core::sync::atomic::{AtomicU64, Ordering};

use x86_64::VirtAddr;
use x86_64::instructions::tables::lidt;
use x86_64::structures::DescriptorTablePointer;

use super::gdt;
use super::trap::{self, TrapFrame};
use crate::klog::kwarn;
use crate::sync::IrqSpinLock;

/// A handler for an interrupt vector ≥ 32.
pub type Handler = fn(&mut TrapFrame);

/// A 64-bit IDT gate descriptor (Intel SDM Vol. 3A, Figure 6-8).
#[derive(Clone, Copy)]
#[repr(C)]
struct Gate {
    offset_low: u16,
    selector: u16,
    /// Bits 0–2: IST number (0 = no stack switch).
    ist: u8,
    /// Present (bit 7), DPL (bits 5–6), type (bits 0–3).
    attributes: u8,
    offset_mid: u16,
    offset_high: u32,
    reserved: u32,
}

/// Present, DPL 0, type 0xE: 64-bit interrupt gate (clears IF on entry).
const INTERRUPT_GATE: u8 = 0x8E;

impl Gate {
    fn interrupt(handler: u64, ist: u8) -> Self {
        Gate {
            offset_low: handler as u16,
            selector: gdt::KERNEL_CS.0,
            ist,
            attributes: INTERRUPT_GATE,
            offset_mid: (handler >> 16) as u16,
            offset_high: (handler >> 32) as u32,
            reserved: 0,
        }
    }
}

const _: () = assert!(size_of::<Gate>() == 16);

#[repr(C, align(16))]
struct Idt([Gate; 256]);

static IDT: spin::Once<Idt> = spin::Once::new();

static HANDLERS: IrqSpinLock<[Option<Handler>; 256 - 32]> = IrqSpinLock::new([None; 256 - 32]);

/// One bit per vector: set once an unhandled-vector warning has been logged.
static WARNED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Loads the IDT on the running core, building it on the first call. Every core shares the one
/// table. Call after the core's GDT is loaded (the gates use `KERNEL_CS`; the double fault, NMI
/// and machine-check gates use IST1–3 from the core's TSS). Leaves interrupts disabled.
pub fn load() {
    let idt = IDT.call_once(|| {
        Idt(core::array::from_fn(|v| {
            // Hardware IST numbers (1 → TSS.interrupt_stack_table[0]; see gdt::DOUBLE_FAULT_IST).
            let ist = match v as u64 {
                trap::NMI => gdt::NMI_IST,
                trap::DOUBLE_FAULT => gdt::DOUBLE_FAULT_IST,
                trap::MACHINE_CHECK => gdt::MACHINE_CHECK_IST,
                _ => 0,
            };
            Gate::interrupt(trap::stub_address(v as u8), ist)
        }))
    });
    let pointer = DescriptorTablePointer {
        limit: (size_of::<Idt>() - 1) as u16,
        base: VirtAddr::from_ptr(idt),
    };
    // SAFETY: the IDT is a static that is never modified after `call_once`, and every gate points
    // at a stub that builds a `TrapFrame` and returns with `iretq`.
    unsafe { lidt(&pointer) };
}

/// Installs `handler` for `vector`. Panics if `vector` < 32 (exceptions are handled in
/// `trap.rs`) or if the vector already has a handler.
pub fn register(vector: u8, handler: Handler) {
    assert!(
        vector >= 32,
        "idt::register: vector {vector} is an exception"
    );
    let mut handlers = HANDLERS.lock();
    let slot = &mut handlers[usize::from(vector) - 32];
    assert!(
        slot.is_none(),
        "idt::register: vector {vector:#x} already has a handler"
    );
    *slot = Some(handler);
}

/// Runs the registered handler for `frame.vector` (≥ 32); warns once per vector if there is none.
pub(super) fn dispatch(frame: &mut TrapFrame) {
    let vector = frame.vector as usize;
    // Copy the handler out so the lock is not held while it runs.
    let handler = HANDLERS.lock()[vector - 32];
    // An interrupt's allocations are the kernel's, not those of the charging scope the thread
    // it interrupted may be in (`mm::heap::charging`): set aside, and put back on the way out
    // (on that thread, even if it was switched out and in again meanwhile).
    let charging = crate::sched::charge_context();
    let saved = charging.map(crate::mm::heap::ChargeContext::suspend);
    match handler {
        Some(handler) => handler(frame),
        None => {
            let bit = 1u64 << (vector % 64);
            if WARNED[vector / 64].fetch_or(bit, Ordering::Relaxed) & bit == 0 {
                kwarn!("unhandled interrupt vector {vector:#x}");
            }
        }
    }
    if let (Some(charging), Some(saved)) = (charging, saved) {
        charging.resume(saved);
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;
    use core::arch::asm;

    static LAST_VECTOR: AtomicU64 = AtomicU64::new(0);
    static CALLS: AtomicU64 = AtomicU64::new(0);

    fn record(frame: &mut TrapFrame) {
        LAST_VECTOR.store(frame.vector, Ordering::SeqCst);
        CALLS.fetch_add(1, Ordering::SeqCst);
    }

    ktest!(registered_handler_runs, {
        register(0x40, record);
        register(0xc8, record); // ≥ 0x80: the stub pushes the vector as a 32-bit immediate
        // SAFETY: vectors 0x40/0xc8 have gates whose handler only records the vector.
        unsafe { asm!("int 0x40") };
        assert_eq!(LAST_VECTOR.load(Ordering::SeqCst), 0x40);
        // SAFETY: as above.
        unsafe { asm!("int 0xc8") };
        assert_eq!(LAST_VECTOR.load(Ordering::SeqCst), 0xc8);
        assert_eq!(CALLS.load(Ordering::SeqCst), 2);
    });

    ktest!(unregistered_vector_warns_once_and_returns, {
        // SAFETY: vector 0x41 has no handler; dispatch only logs a warning and returns.
        unsafe { asm!("int 0x41", "int 0x41") };
        assert_ne!(WARNED[1].load(Ordering::SeqCst) & (1 << (0x41 % 64)), 0);
    });

    /// Snapshot of the GPRs seen by the handler, in `TrapFrame` order (r15 first).
    static SEEN: [AtomicU64; 15] = [const { AtomicU64::new(0) }; 15];

    fn snapshot_and_modify(frame: &mut TrapFrame) {
        let regs = [
            frame.r15, frame.r14, frame.r13, frame.r12, frame.r11, frame.r10, frame.r9, frame.r8,
            frame.rbp, frame.rdi, frame.rsi, frame.rdx, frame.rcx, frame.rbx, frame.rax,
        ];
        for (slot, value) in SEEN.iter().zip(regs) {
            slot.store(value, Ordering::SeqCst);
        }
        frame.rax = !frame.rax;
        frame.r15 = !frame.r15;
    }

    ktest!(trap_frame_saves_and_restores_registers, {
        register(0x42, snapshot_and_modify);
        let (mut rax, mut rcx, mut rdx, mut rsi, mut rdi) = (0xa0u64, 0xa1u64, 0xa2, 0xa3, 0xa4);
        let (mut r8, mut r9, mut r10, mut r11) = (0xa8u64, 0xa9u64, 0xaa, 0xab);
        let (mut r12, mut r13, mut r14, mut r15) = (0xacu64, 0xadu64, 0xae, 0xaf);
        // SAFETY: the vector 0x42 handler only reads the frame and inverts rax/r15; every
        // register the instruction can change is declared as an operand.
        unsafe {
            asm!(
                "int 0x42",
                inout("rax") rax, inout("rcx") rcx, inout("rdx") rdx, inout("rsi") rsi,
                inout("rdi") rdi, inout("r8") r8, inout("r9") r9, inout("r10") r10,
                inout("r11") r11, inout("r12") r12, inout("r13") r13, inout("r14") r14,
                inout("r15") r15,
            )
        };
        let seen: [u64; 15] = core::array::from_fn(|i| SEEN[i].load(Ordering::SeqCst));
        // rbp and rbx are not asm operands (reserved by LLVM); skip them (indices 8 and 13).
        let expected = [
            0xaf, 0xae, 0xad, 0xac, 0xab, 0xaa, 0xa9, 0xa8, 0, 0xa4, 0xa3, 0xa2, 0xa1, 0, 0xa0,
        ];
        for i in (0..15).filter(|&i| i != 8 && i != 13) {
            assert_eq!(seen[i], expected[i], "frame register {i}");
        }
        assert_eq!(rax, !0xa0);
        assert_eq!(r15, !0xaf);
        assert_eq!(
            [rcx, rdx, rsi, rdi, r8, r9, r10, r11, r12, r13, r14],
            [
                0xa1, 0xa2, 0xa3, 0xa4, 0xa8, 0xa9, 0xaa, 0xab, 0xac, 0xad, 0xae
            ]
        );
    });
}
