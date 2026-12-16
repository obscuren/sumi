//! Restarting the machine, for the panic page (consoles spec §8.2) and for `system_power`
//! (shutdown spec §7.2): the first way that works of the FADT's reset register, port 0xCF9, the
//! keyboard controller and a triple fault.
//!
//! Runs with interrupts off and every other core halted (the panic path, or `system_power`
//! after it stopped them): it takes no lock, maps nothing and allocates nothing (the ACPI reset
//! register was found, and mapped if it is in memory, at boot: `acpi::reset_register`). Each
//! way gets [`SETTLE_NS`] to take effect before the next is tried, and says on serial which it
//! tries, as a log line tagged by its caller: `panic  restarting through <acpi reset
//! register|0xcf9|keyboard controller|triple fault>` (`power  …` from `system_power`).

use x86_64::VirtAddr;
use x86_64::instructions::port::Port;
use x86_64::instructions::tables::lidt;
use x86_64::structures::DescriptorTablePointer;

use super::acpi::{self, ResetRegister};
use crate::{klog, time};

/// How long a way of restarting is given before the next is tried.
const SETTLE_NS: u64 = 500_000_000;

/// The PCI reset control register (Intel chipsets: 0x02 selects a hard reset, 0x06 also starts
/// it).
const RESET_CONTROL: u16 = 0xCF9;
/// The 8042 keyboard controller's command and status port, and its "pulse reset line" command.
const KBC_COMMAND: u16 = 0x64;
const KBC_RESET: u8 = 0xFE;
/// Status bit: the controller's input buffer is full (it has not taken the last byte yet).
const KBC_INPUT_FULL: u8 = 1 << 1;

/// The least one turn of a spin (a `pause` and a TSC read) takes.
const SPIN_NS_MIN: u64 = 4;
/// The least one turn of a loop that reads an I/O port takes.
const PORT_SPIN_NS_MIN: u64 = 50;

/// Spins for `ns` nanoseconds of the TSC clock, or a bounded number of turns if the clock is not
/// running yet (a panic before `time::init`).
fn pause(ns: u64) {
    let mut deadline = time::SpinDeadline::after(ns, SPIN_NS_MIN);
    while !deadline.passed() {
        core::hint::spin_loop();
    }
}

/// Restarts the machine, its lines tagged `panic` (the panic path's). Never returns.
pub fn restart() -> ! {
    restart_tagged("panic")
}

/// Restarts the machine, saying which way it tries in lines tagged `tag` (`panic` or
/// `power`). Never returns: if no way works, the triple fault does (a CPU that survives one
/// would only halt).
pub fn restart_tagged(tag: &str) -> ! {
    let say = |way: &str| klog::panic_line(tag, format_args!("restarting through {way}"));
    x86_64::instructions::interrupts::disable();
    if let Some(reg) = acpi::reset_register() {
        say("acpi reset register");
        match reg {
            // SAFETY: the FADT names this port as the reset register; writing its value is
            // what ACPI defines for restarting, and nothing runs after it that relies on
            // the machine's state.
            ResetRegister::Io { port, value } => unsafe { Port::<u8>::new(port).write(value) },
            // SAFETY: `acpi::init_reset` mapped this byte of device memory uncached for the
            // kernel's lifetime; writing the FADT's value to it restarts the machine.
            ResetRegister::Memory { address, value } => unsafe {
                address.as_mut_ptr::<u8>().write_volatile(value)
            },
        }
        pause(SETTLE_NS);
    }
    say("0xcf9");
    // SAFETY: port 0xCF9 is the chipset's reset control register on PC platforms; on one
    // without it the writes go nowhere.
    unsafe {
        Port::<u8>::new(RESET_CONTROL).write(0x02);
        pause(1_000);
        Port::<u8>::new(RESET_CONTROL).write(0x06);
    }
    pause(SETTLE_NS);
    say("keyboard controller");
    // SAFETY: the 8042's status and command port; the panic path is the only code running.
    unsafe {
        let mut status = Port::<u8>::new(KBC_COMMAND);
        let mut deadline = time::SpinDeadline::after(SETTLE_NS, PORT_SPIN_NS_MIN);
        while status.read() & KBC_INPUT_FULL != 0 && !deadline.passed() {
            core::hint::spin_loop();
        }
        Port::<u8>::new(KBC_COMMAND).write(KBC_RESET);
    }
    pause(SETTLE_NS);
    say("triple fault");
    let empty = DescriptorTablePointer {
        limit: 0,
        base: VirtAddr::zero(),
    };
    // SAFETY: deliberately breaks interrupt delivery: with an empty IDT the breakpoint cannot
    // be delivered (#GP), nor can that (#DF), which is a triple fault, and the CPU resets.
    unsafe {
        lidt(&empty);
        core::arch::asm!("int3", options(nomem, nostack));
    }
    loop {
        x86_64::instructions::hlt();
    }
}
