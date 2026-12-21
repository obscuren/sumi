//! Requester and memory layout for QEMU virt's interrupt translation service.
//! Exercise this pure part on the host with `rustc --edition 2024 --test
//! kernel/src/arch/aarch64/its/layout.rs -o target/its-layout && target/its-layout`.

pub(crate) const PAGE: usize = 65536;
pub(crate) const EVENTS: usize = 1024;
pub(crate) const FIRST: u32 = 8192;
// GITS_TYPER.ITT_entry_size is four bits, encoding 1–16 bytes per event.
pub(crate) const ITT_BYTES: usize = 16 * EVENTS;
// Properties, pending bits, devices, collections and the command queue occupy
// one 64 KiB page each. The packed translation tables follow without sharing
// storage. Only these tables grow when another device is registered.
pub(crate) const ITT_START: usize = 5 * PAGE;
pub(crate) const TABLE_BYTES: usize = ITT_START + DEVICES.len() * ITT_BYTES;
const _: () = assert!(TABLE_BYTES.is_multiple_of(4096));
// The redistributor is configured for 14-bit interrupt IDs.
const _: () = assert!(FIRST as usize + DEVICES.len() * EVENTS <= 1 << 14);

// Each pair binds a requester ID (bus, slot and function) to PCI configuration
// dword zero (device ID above vendor ID). The index selects both its translation
// table and its own range of local peripheral interrupts. Keep existing indices
// stable and the firmware disk at 00:03.0 out of this list.
pub(crate) const DEVICES: [(u16, u32); 5] = [
    (0x10, 0x1042_1af4), // system disk
    (0x20, 0x1052_1af4), // keyboard
    (0x28, 0x1052_1af4), // mouse
    (0x30, 0x1050_1af4), // GPU
    (0x40, 0x1042_1af4), // recovery export disk
];

pub(crate) fn requester(bdf: u16) -> Option<usize> {
    DEVICES.iter().position(|&(id, _)| id == bdf)
}

/// GITS_TYPER.Devbits encodes the number of DeviceID bits minus one.
pub(crate) fn fits(typer: u64, bdf: u16) -> bool {
    u64::from(bdf) < 1u64 << (((typer >> 13) & 31) + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_assigned_functions_can_request_routes() {
        for bdf in 0..=u16::MAX {
            let expected = match bdf {
                0x10 => Some((0, 0x1042_1af4)),
                0x20 => Some((1, 0x1052_1af4)),
                0x28 => Some((2, 0x1052_1af4)),
                0x30 => Some((3, 0x1050_1af4)),
                0x40 => Some((4, 0x1042_1af4)),
                _ => None,
            };
            assert_eq!(
                requester(bdf).map(|i| (i, DEVICES[i].1)),
                expected,
                "{bdf:#x}"
            );
        }
    }

    #[test]
    fn export_has_a_separate_table_and_interrupt_range() {
        let export = 4;
        assert_eq!(FIRST as usize + export * EVENTS, 12288);
        assert!(5 * PAGE + (export + 1) * ITT_BYTES <= TABLE_BYTES);
        // A controller with six DeviceID bits still handles every older route.
        // Never truncate the export ID to zero on such a controller.
        assert!(fits(5 << 13, 0x30));
        assert!(!fits(5 << 13, 0x40));
        assert!(fits(6 << 13, 0x40));
    }
}
