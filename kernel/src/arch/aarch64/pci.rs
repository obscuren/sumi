//! QEMU virt's 16 MiB ECAM aperture, verified against the device tree at boot.
use crate::sync::IrqSpinLock;
use sumi_abi::Error;
pub const COMMAND: u64 = 4;
pub const COMMAND_BUS_MASTER: u32 = 4;
pub const ECAM: usize = 0x3f00_0000;
static CONFIG: IrqSpinLock<()> = IrqSpinLock::new(());

fn address(bdf: u64, offset: u64, width: u64) -> Result<*mut u8, Error> {
    if bdf > 0xffff || offset > 255 || !matches!(width, 1 | 2 | 4) || !offset.is_multiple_of(width)
    {
        return Err(Error::Invalid);
    }
    // Other buses are absent. Never let a bus number escape the aperture.
    if bdf >= 4096 {
        return Ok(core::ptr::null_mut());
    }
    Ok(super::paging::device(ECAM + (bdf as usize) * 4096 + offset as usize) as *mut u8)
}
fn read(ptr: *mut u8, width: u64) -> u32 {
    if ptr.is_null() {
        return u32::MAX >> (32 - width * 8);
    }
    // SAFETY: address checked the width, bounds and alignment.
    unsafe {
        match width {
            1 => ptr.read_volatile().into(),
            2 => ptr.cast::<u16>().read_volatile().into(),
            _ => ptr.cast::<u32>().read_volatile(),
        }
    }
}
fn write(ptr: *mut u8, width: u64, value: u32) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: only called under CONFIG, using a checked Device mapping.
    unsafe {
        match width {
            1 => ptr.write_volatile(value as u8),
            2 => ptr.cast::<u16>().write_volatile(value as u16),
            _ => ptr.cast::<u32>().write_volatile(value),
        }
        core::arch::asm!("dsb osh")
    }
}
pub fn config_read(bdf: u64, offset: u64, width: u64) -> Result<u32, Error> {
    let ptr = address(bdf, offset, width)?;
    let _guard = CONFIG.lock();
    Ok(read(ptr, width))
}
pub fn config_write(bdf: u64, offset: u64, width: u64, value: u64) -> Result<(), Error> {
    let ptr = address(bdf, offset, width)?;
    if value >> (8 * width) != 0 {
        return Err(Error::Invalid);
    }
    let _guard = CONFIG.lock();
    write(ptr, width, value as u32);
    Ok(())
}
pub fn config_update(
    bdf: u64,
    offset: u64,
    width: u64,
    f: impl FnOnce(u32) -> u32,
) -> Result<u32, Error> {
    let ptr = address(bdf, offset, width)?;
    let _guard = CONFIG.lock();
    let old = read(ptr, width);
    write(ptr, width, f(old));
    Ok(old)
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;
    include!("../pci_tests.rs");
}
