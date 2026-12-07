//! PCI configuration space through the legacy mechanism (ports 0xCF8 and 0xCFC, spec §6.6).
//!
//! An access is an address write to 0xCF8 followed by a data access at 0xCFC: two steps that
//! must not interleave with another access's. So only the kernel touches those ports (they are
//! refused to I/O port objects, `object::ioport`), and it holds one lock across both steps.
//! The mechanism reaches the first 256 bytes of each function's configuration space.
//!
//! A function is named by its `bdf`: `bus << 8 | device << 3 | function` (bus ≤ 255, device
//! ≤ 31, function ≤ 7), so every value up to 0xFFFF names one function and nothing above does.
//!
//! # Locks
//!
//! [`CONFIG`] is a leaf: nothing is taken under it (nor by [`config_update`]'s function). It
//! is an `IrqSpinLock` like every short kernel lock; a DMA object's teardown takes it
//! (`object::dma`).

use sumi_abi::Error;
use x86_64::instructions::port::Port;

use crate::sync::IrqSpinLock;

const ADDRESS_PORT: u16 = 0xCF8;
const DATA_PORT: u16 = 0xCFC;
/// Bit 31 of an address: the access is enabled.
const ENABLE: u32 = 1 << 31;

/// Serialises every configuration access: the address write and the data access are one step.
static CONFIG: IrqSpinLock<()> = IrqSpinLock::new(());

/// The offset of the command register (16 bits).
pub const COMMAND: u64 = 0x04;
/// The command register's Bus Master Enable bit: the function may start DMA.
pub const COMMAND_BUS_MASTER: u32 = 1 << 2;

/// The address to write to 0xCF8 for `width` bytes at `offset` of function `bdf`, and the data
/// port the access goes to: `Invalid` if `bdf` passes 0xFFFF, `offset` passes 255 or is not a
/// multiple of `width`, or `width` is not 1, 2 or 4.
fn address(bdf: u64, offset: u64, width: u64) -> Result<(u32, u16), Error> {
    if bdf > 0xFFFF || offset > 0xFF || !matches!(width, 1 | 2 | 4) || !offset.is_multiple_of(width)
    {
        return Err(Error::Invalid);
    }
    // Both fit: bdf < 2^16, offset < 2^8.
    let address = ENABLE | (bdf as u32) << 8 | (offset as u32 & 0xFC);
    Ok((address, DATA_PORT + (offset as u16 & 3)))
}

/// Reads `width` bytes (1, 2 or 4) at `offset` of function `bdf`'s configuration space;
/// `Invalid` as [`address`] says. A function that is not there reads as all ones.
pub fn config_read(bdf: u64, offset: u64, width: u64) -> Result<u32, Error> {
    let (address, data) = address(bdf, offset, width)?;
    let _guard = CONFIG.lock();
    // SAFETY: 0xCF8/0xCFC are the PCI configuration ports, which only this module uses, under
    // `CONFIG`: the address write and the data access are not interleaved with another's.
    // Reading configuration space has no side effects on memory the kernel uses.
    Ok(unsafe {
        Port::<u32>::new(ADDRESS_PORT).write(address);
        match width {
            1 => u32::from(Port::<u8>::new(data).read()),
            2 => u32::from(Port::<u16>::new(data).read()),
            _ => Port::<u32>::new(data).read(),
        }
    })
}

/// Writes the low `width` bytes of `value` at `offset` of function `bdf`'s configuration
/// space; `Invalid` as [`address`] says, or if `value` does not fit `width` bytes.
pub fn config_write(bdf: u64, offset: u64, width: u64, value: u64) -> Result<(), Error> {
    let (address, data) = address(bdf, offset, width)?;
    if value >> (8 * width) != 0 {
        return Err(Error::Invalid);
    }
    let _guard = CONFIG.lock();
    // SAFETY: as in `config_read`; `value` fits the width (checked above). What the write does
    // to the device is the hardware authority's holder's to decide: it reaches devices, not
    // the kernel's memory, except by DMA, which the authority's holder controls anyway.
    unsafe {
        Port::<u32>::new(ADDRESS_PORT).write(address);
        match width {
            1 => Port::<u8>::new(data).write(value as u8),
            2 => Port::<u16>::new(data).write(value as u16),
            _ => Port::<u32>::new(data).write(value as u32),
        }
    }
    Ok(())
}

/// Replaces the `width` bytes at `offset` of function `bdf`'s configuration space with
/// `f(old)` (its low `width` bytes) as one step: no other access comes between the read and the
/// write, so a concurrent write's bits are not lost. Returns the old value; `Invalid` as
/// [`address`] says.
pub fn config_update(
    bdf: u64,
    offset: u64,
    width: u64,
    f: impl FnOnce(u32) -> u32,
) -> Result<u32, Error> {
    let (address, data) = address(bdf, offset, width)?;
    let mask = u32::MAX >> (32 - 8 * width);
    let _guard = CONFIG.lock();
    // SAFETY: as in `config_read` and `config_write`, both steps under one hold of `CONFIG`;
    // `f` runs under it, but takes no lock (`CONFIG` is a leaf) and touches no port.
    unsafe {
        Port::<u32>::new(ADDRESS_PORT).write(address);
        let old = match width {
            1 => u32::from(Port::<u8>::new(data).read()),
            2 => u32::from(Port::<u16>::new(data).read()),
            _ => Port::<u32>::new(data).read(),
        };
        let new = f(old) & mask;
        Port::<u32>::new(ADDRESS_PORT).write(address);
        match width {
            1 => Port::<u8>::new(data).write(new as u8),
            2 => Port::<u16>::new(data).write(new as u16),
            _ => Port::<u32>::new(data).write(new),
        }
        Ok(old)
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;

    ktest!(pci_config_checks_arguments, {
        // The q35 host bridge, 00:00.0: Intel's.
        assert_eq!(config_read(0, 0, 2), Ok(0x8086));
        assert_eq!(config_read(0, 0, 4).map(|v| v & 0xFFFF), Ok(0x8086));
        assert_eq!(config_read(0, 1, 1), Ok(0x80));
        // Unaligned, too wide, too far, not a width, not a function.
        assert_eq!(config_read(0, 2, 4), Err(Error::Invalid));
        assert_eq!(config_read(0, 1, 2), Err(Error::Invalid));
        assert_eq!(config_read(0, 256, 1), Err(Error::Invalid));
        assert_eq!(config_read(0, 0, 3), Err(Error::Invalid));
        assert_eq!(config_read(0, 0, 0), Err(Error::Invalid));
        assert_eq!(config_read(0x1_0000, 0, 2), Err(Error::Invalid));
        assert_eq!(config_read(u64::MAX, 0, 2), Err(Error::Invalid));
        assert_eq!(config_write(0, 0x40, 2, 0x1_0000), Err(Error::Invalid));
        assert_eq!(config_write(0, 0x41, 2, 0), Err(Error::Invalid));
        assert_eq!(config_update(0, 2, 4, |v| v), Err(Error::Invalid));
        assert_eq!(config_update(0x1_0000, 0, 2, |v| v), Err(Error::Invalid));
        // An update reads, then writes the low bytes of what `f` returns: the disk's (00:03.0)
        // command register, its Bus Master Enable bit flipped and flipped back.
        let disk = 0x18;
        let before = config_read(disk, COMMAND, 2).expect("readable");
        let flip = |v: u32| (v ^ COMMAND_BUS_MASTER) | 0xFFFF_0000;
        assert_eq!(config_update(disk, COMMAND, 2, flip), Ok(before));
        assert_eq!(
            config_read(disk, COMMAND, 2),
            Ok(before ^ COMMAND_BUS_MASTER)
        );
        assert_eq!(
            config_update(disk, COMMAND, 2, flip),
            Ok(before ^ COMMAND_BUS_MASTER)
        );
        assert_eq!(config_read(disk, COMMAND, 2), Ok(before));
        // A function that is not there reads as all ones (bus 15, device 31).
        assert_eq!(config_read(0x0FF8, 0, 2), Ok(0xFFFF));
        assert_eq!(config_read(0x0FF8, 0, 4), Ok(0xFFFF_FFFF));
    });
}
