//! Exercises interrupt and I/O port objects on the real i8042 controller: it injects bytes
//! with the controller's "write keyboard/mouse output buffer" commands (0xD2, 0xD3), so the
//! interrupts come without a keypress. Exits with 0 if every rule held, otherwise with the
//! number of the first check that failed.
//!
//! Its bootstrap passes the debug log as `debug_log` and the hardware authority as
//! `hardware_authority`.
#![no_std]
#![no_main]

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

#[cfg(target_arch = "aarch64")]
#[unsafe(no_mangle)]
fn main() -> i64 {
    use sumi_rt::{
        Error, HARDWARE_AUTHORITY_RIGHTS, Handle, IRQ_ISA, IRQ_MSI, SIG_SIGNALED, bootstrap,
        handle_close, handle_duplicate, irq_ack, irq_create, irq_create_raw, port_create,
        port_wait, rights, wait_async,
    };
    let mut boot = bootstrap();
    let Some(hw) = boot.take("hardware_authority") else {
        return 1;
    };
    let Ok((kbd, None)) = irq_create(hw, IRQ_ISA, 35) else {
        return 2;
    };
    let Ok((mouse, None)) = irq_create(hw, IRQ_ISA, 36) else {
        return 3;
    };
    check!(4, irq_ack(kbd) == Ok(0));
    check!(5, irq_ack(mouse) == Ok(0));
    check!(6, irq_create(hw, IRQ_ISA, 35).err() == Some(Error::Busy));
    check!(7, irq_create(hw, IRQ_ISA, 27).err() == Some(Error::Invalid));
    check!(
        8,
        irq_create(hw, IRQ_MSI, 0).err() == Some(Error::AccessDenied)
    );
    check!(9, irq_create(hw, 2, 0).err() == Some(Error::Invalid));
    check!(
        10,
        irq_create_raw(hw, IRQ_ISA, 0x123, 0) == Error::Invalid as i64
    );
    check!(11, irq_create(hw, IRQ_MSI, 1).err() == Some(Error::Invalid));
    check!(
        12,
        irq_create_raw(hw, IRQ_ISA, 35, 1) == Error::Invalid as i64
    );
    check!(
        13,
        handle_duplicate(kbd, rights::WAIT).err() == Some(Error::AccessDenied)
    );
    let Ok(weak) = handle_duplicate(hw, HARDWARE_AUTHORITY_RIGHTS & !rights::HARDWARE) else {
        return 14;
    };
    check!(
        15,
        irq_create(weak, IRQ_ISA, 35).err() == Some(Error::AccessDenied)
    );
    use sumi_rt::IRQ_PCI_MSI;
    check!(
        28,
        irq_create(weak, IRQ_PCI_MSI, 0x20).err() == Some(Error::AccessDenied)
    );
    check!(
        29,
        irq_create(hw, IRQ_PCI_MSI, 0x18).err() == Some(Error::Invalid)
    );
    check!(
        30,
        irq_create(hw, IRQ_PCI_MSI, 0x10020).err() == Some(Error::Invalid)
    );
    let Ok((first, Some(old))) = irq_create(hw, IRQ_PCI_MSI, 0x20) else {
        return 31;
    };
    check!(
        32,
        irq_create(hw, IRQ_PCI_MSI, 0x20).err() == Some(Error::Busy)
    );
    check!(33, handle_close(first).is_ok());
    let Ok((second, Some(new))) = irq_create(hw, IRQ_PCI_MSI, 0x20) else {
        return 34;
    };
    check!(
        35,
        new.address == 0x0809_0040 && old.data != new.data && irq_ack(second) == Ok(0)
    );
    // Keep the second route live through process death.
    check!(16, handle_close(weak).is_ok());
    let Ok(port) = port_create() else { return 17 };
    check!(
        18,
        irq_create(port, IRQ_ISA, 35).err() == Some(Error::WrongType)
    );
    check!(19, irq_ack(port) == Err(Error::WrongType));
    check!(20, irq_ack(Handle(0x7ff)) == Err(Error::BadHandle));
    check!(21, wait_async(kbd, SIG_SIGNALED, port, 4) == Ok(()));
    check!(22, port_wait(port, 0) == Err(Error::TimedOut));
    check!(23, handle_close(kbd).is_ok());
    let Ok((again, None)) = irq_create(hw, IRQ_ISA, 35) else {
        return 24;
    };
    check!(25, handle_close(again).is_ok());
    check!(26, handle_close(mouse).is_ok());
    check!(27, handle_close(port).is_ok());
    0
}

#[cfg(target_arch = "x86_64")]
mod x86 {
    use sumi_rt::{
        Error, HARDWARE_AUTHORITY_RIGHTS, Handle, IRQ_ISA, IRQ_MSI, PACKET_SIGNAL, SIG_SIGNALED,
        bootstrap, deadline_after, handle_close, handle_duplicate, ioport_create,
        ioport_create_raw, ioport_read, ioport_write, irq_ack, irq_create, irq_create_raw,
        port_create, port_wait, rights, timer_create, timer_set, wait_async, wait_one,
    };

    const MS: u64 = 1_000_000;
    const SECOND: u64 = 1_000_000_000;

    /// Status register bits (port 0x64).
    const OUTPUT_FULL: u32 = 1;
    const INPUT_FULL: u32 = 2;
    /// How many times a check of the status register polls before giving up.
    const POLLS: u32 = 100_000;

    /// The controller's data (0x60) and command/status (0x64) ports.
    struct I8042 {
        data: Handle,
        cmd: Handle,
    }

    impl I8042 {
        fn status(&self) -> u32 {
            ioport_read(self.cmd, 0x64, 1).unwrap_or(0)
        }

        /// Waits until the controller takes input; false if it never does.
        fn writable(&self) -> bool {
            (0..POLLS).any(|_| self.status() & INPUT_FULL == 0)
        }

        fn command(&self, byte: u32) -> bool {
            self.writable() && ioport_write(self.cmd, 0x64, 1, byte).is_ok()
        }

        fn write_data(&self, byte: u32) -> bool {
            self.writable() && ioport_write(self.data, 0x60, 1, byte).is_ok()
        }

        fn read_data(&self) -> Option<u32> {
            (0..POLLS)
                .any(|_| self.status() & OUTPUT_FULL != 0)
                .then(|| ioport_read(self.data, 0x60, 1).ok())?
        }

        /// Reads and drops whatever the output buffer holds.
        fn drain(&self) {
            for _ in 0..32 {
                if self.status() & OUTPUT_FULL == 0 {
                    return;
                }
                let _ = ioport_read(self.data, 0x60, 1);
            }
        }

        /// Injects `byte` as if the keyboard (command 0xD2) or the mouse (0xD3) had sent it.
        fn inject(&self, command: u32, byte: u32) -> bool {
            self.command(command) && self.write_data(byte)
        }
    }

    /// Injects `byte` through `command`, waits for the packet `key` from `irq`'s observation, reads
    /// the byte back and acknowledges: 0 if all of it held, else the failing check's number.
    fn round_trip(
        i8042: &I8042,
        irq: Handle,
        port: Handle,
        key: u64,
        command: u32,
        byte: u32,
    ) -> i64 {
        check!(101, wait_async(irq, SIG_SIGNALED, port, key) == Ok(()));
        check!(102, i8042.inject(command, byte));
        let Ok(packet) = port_wait(port, deadline_after(SECOND)) else {
            return 103;
        };
        check!(104, packet.key == key && packet.kind == PACKET_SIGNAL);
        check!(105, packet.data[1] & u64::from(SIG_SIGNALED) != 0);
        check!(106, ioport_read(i8042.data, 0x60, 1) == Ok(byte));
        check!(107, irq_ack(irq) == Ok(1));
        0
    }

    #[unsafe(no_mangle)]
    fn main() -> i64 {
        let mut boot = bootstrap();
        let _log = boot.take("debug_log");
        let Some(hw) = boot.take("hardware_authority") else {
            return 1;
        };
        let (Ok(data), Ok(cmd)) = (ioport_create(hw, 0x60, 1), ioport_create(hw, 0x64, 1)) else {
            return 2;
        };
        let i8042 = I8042 { data, cmd };
        let Ok(port) = port_create() else {
            return 3;
        };

        // Turn on both ports' interrupts (configuration byte bits 0 and 1) and clock both ports
        // (clear bits 4 and 5), after dropping anything the firmware left in the buffer.
        i8042.drain();
        check!(4, i8042.command(0x20));
        let Some(config) = i8042.read_data() else {
            return 5;
        };
        check!(6, i8042.command(0x60));
        check!(7, i8042.write_data((config | 0x03) & !0x30));
        i8042.drain();

        // The keyboard line, ISA 1.
        let Ok((kbd, None)) = irq_create(hw, IRQ_ISA, 1) else {
            return 8;
        };
        // Nothing arrived yet.
        check!(9, irq_ack(kbd) == Ok(0));
        let r = round_trip(&i8042, kbd, port, 1, 0xD2, 0x5A);
        check!(r, r == 0);
        // The mouse line, ISA 12.
        let Ok((mouse, None)) = irq_create(hw, IRQ_ISA, 12) else {
            return 10;
        };
        let r = round_trip(&i8042, mouse, port, 12, 0xD3, 0xA5);
        check!(r, r == 0);

        // Review Focus 1, `irq_between_ack_and_rearm`: an interrupt after the acknowledgement but
        // before the next `wait_async` is not lost: re-arming posts at once.
        check!(11, wait_async(kbd, SIG_SIGNALED, port, 2) == Ok(()));
        check!(12, i8042.inject(0xD2, 0x33));
        let Ok(packet) = port_wait(port, deadline_after(SECOND)) else {
            return 13;
        };
        check!(14, packet.key == 2);
        check!(15, irq_ack(kbd) == Ok(1));
        check!(16, ioport_read(data, 0x60, 1) == Ok(0x33));
        check!(17, i8042.inject(0xD2, 0x34));
        let Ok(timer) = timer_create() else {
            return 18;
        };
        check!(19, timer_set(timer, deadline_after(20 * MS)) == Ok(()));
        check!(
            20,
            wait_one(timer, SIG_SIGNALED, deadline_after(2 * SECOND)).is_ok()
        );
        check!(21, wait_async(kbd, SIG_SIGNALED, port, 3) == Ok(()));
        let Ok(packet) = port_wait(port, 0) else {
            return 22;
        };
        check!(23, packet.key == 3 && packet.kind == PACKET_SIGNAL);
        check!(24, irq_ack(kbd) == Ok(1));
        check!(25, ioport_read(data, 0x60, 1) == Ok(0x34));
        // Acknowledged, with nothing new: no packet.
        check!(26, wait_async(kbd, SIG_SIGNALED, port, 4) == Ok(()));
        check!(
            27,
            port_wait(port, deadline_after(20 * MS)) == Err(Error::TimedOut)
        );
        check!(28, handle_close(timer).is_ok());

        // Lines the kernel owns, and lines that are not there.
        for line in [0, 2, 4] {
            check!(
                30,
                irq_create(hw, IRQ_ISA, line).err() == Some(Error::AccessDenied)
            );
        }
        check!(
            31,
            irq_create(hw, IRQ_ISA, 16).err() == Some(Error::Invalid)
        );
        check!(32, irq_create(hw, 2, 0).err() == Some(Error::Invalid));
        // A line number that is 1 in its low byte: refused whole, not truncated to line 1.
        check!(
            29,
            irq_create_raw(hw, IRQ_ISA, 0x101, 0) == Error::Invalid as i64
        );
        // One holder per line; free again once closed.
        check!(33, irq_create(hw, IRQ_ISA, 1).err() == Some(Error::Busy));
        check!(34, handle_close(kbd).is_ok());
        let Ok((kbd, None)) = irq_create(hw, IRQ_ISA, 1) else {
            return 35;
        };
        check!(36, handle_close(kbd).is_ok());
        // An MSI takes no number; an ISA line takes no `out_msi`.
        check!(37, irq_create(hw, IRQ_MSI, 1).err() == Some(Error::Invalid));
        let mut scratch = [0u8; 16];
        check!(
            38,
            irq_create_raw(hw, IRQ_ISA, 1, scratch.as_mut_ptr() as u64) == Error::Invalid as i64
        );
        let Ok((msi, Some(info))) = irq_create(hw, IRQ_MSI, 0) else {
            return 39;
        };
        check!(40, info.address & 0xFFF0_0FFF == 0xFEE0_0000);
        check!(41, (0x50..=0xBF).contains(&info.data) && info.reserved == 0);
        // No duplicates: one holder.
        check!(
            42,
            handle_duplicate(msi, rights::WAIT).err() == Some(Error::AccessDenied)
        );
        check!(43, handle_close(msi).is_ok());

        // Ports the kernel owns.
        for (base, count) in [
            (0x3F8, 8),
            (0xF4, 1),
            (0xCF8, 4),
            (0x40, 4),
            (0x20, 2),
            (0xA0, 2),
            (0x3F0, 0x10),
            (0xA1, 1),
        ] {
            check!(
                50,
                ioport_create(hw, base, count).err() == Some(Error::AccessDenied)
            );
        }
        // A range that wraps past 0xFFFF, or no ports at all.
        check!(
            51,
            ioport_create(hw, 0xFFFF, 2).err() == Some(Error::Invalid)
        );
        check!(52, ioport_create(hw, 0x60, 0).err() == Some(Error::Invalid));
        check!(
            53,
            ioport_create_raw(hw, 0x1_0000, 1) == Error::Invalid as i64
        );
        check!(
            54,
            ioport_create_raw(hw, 0x60, 0x1_0000) == Error::Invalid as i64
        );
        // A wide range that would wrap onto COM1 in 16 bits.
        check!(
            55,
            ioport_create_raw(hw, 0x1_03F8, 1) == Error::Invalid as i64
        );
        // Overlaps with a live object.
        check!(56, ioport_create(hw, 0x60, 1).err() == Some(Error::Busy));
        check!(57, ioport_create(hw, 0x5E, 4).err() == Some(Error::Busy));
        // Widths and ranges.
        check!(58, ioport_read(data, 0x60, 3) == Err(Error::Invalid));
        check!(59, ioport_read(data, 0x60, 2) == Err(Error::Invalid));
        check!(60, ioport_read(data, 0x61, 1) == Err(Error::Invalid));
        check!(61, ioport_read(data, 0x5F, 1) == Err(Error::Invalid));
        check!(62, ioport_write(data, 0x64, 1, 0) == Err(Error::Invalid));
        check!(
            63,
            ioport_write(data, 0x60, 1, 0x100) == Err(Error::Invalid)
        );
        let Ok(wide) = ioport_create(hw, 0xA80, 4) else {
            return 64;
        };
        check!(65, ioport_read(wide, 0xA82, 2).is_ok());
        check!(66, ioport_read(wide, 0xA80, 4).is_ok());
        check!(67, ioport_read(wide, 0xA81, 4) == Err(Error::Invalid));
        // Rights: a read-only duplicate is not possible (no DUPLICATE), but the right is checked.
        check!(
            68,
            handle_duplicate(wide, rights::READ).err() == Some(Error::AccessDenied)
        );
        check!(69, handle_close(wide).is_ok());
        // Closed, the range is free again.
        let Ok(wide) = ioport_create(hw, 0xA82, 2) else {
            return 70;
        };
        check!(71, handle_close(wide).is_ok());

        // The authority without HARDWARE creates nothing.
        let Ok(weak) = handle_duplicate(hw, HARDWARE_AUTHORITY_RIGHTS & !rights::HARDWARE) else {
            return 80;
        };
        check!(
            81,
            irq_create(weak, IRQ_ISA, 1).err() == Some(Error::AccessDenied)
        );
        check!(
            82,
            irq_create(weak, IRQ_MSI, 0).err() == Some(Error::AccessDenied)
        );
        check!(
            83,
            ioport_create(weak, 0xA80, 1).err() == Some(Error::AccessDenied)
        );
        check!(84, handle_close(weak).is_ok());
        // Another object as the authority.
        let Some(log) = _log else {
            return 85;
        };
        check!(
            86,
            irq_create(log, IRQ_ISA, 1).err() == Some(Error::WrongType)
        );
        check!(
            87,
            ioport_create(log, 0xA80, 1).err() == Some(Error::WrongType)
        );
        check!(88, irq_ack(port) == Err(Error::WrongType));
        check!(89, ioport_read(port, 0x60, 1) == Err(Error::WrongType));
        check!(90, irq_ack(Handle(0x7ff)) == Err(Error::BadHandle));
        // An interrupt is not a port, and I/O ports have no signals.
        check!(
            91,
            wait_async(data, SIG_SIGNALED, port, 9) == Err(Error::WrongType)
        );

        check!(92, handle_close(mouse).is_ok());
        check!(93, handle_close(data).is_ok());
        check!(94, handle_close(cmd).is_ok());
        check!(95, handle_close(port).is_ok());
        0
    }
}
