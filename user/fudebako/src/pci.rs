//! PCI functions (spec §13.1), through `pci_config_read` and `pci_config_write`:
//! - [`enumerate`]: every function's vendor id on buses 0–255 (devices 0–31; functions 1–7
//!   only where function 0's header says multi-function);
//! - [`config`]: a function's configuration space, for its driver's `DeviceInfo`;
//! - [`size_bars`]: its base address registers' kinds, addresses and sizes, sized with
//!   decoding off; a 64-bit BAR takes the next register as its upper half;
//! - [`msix_enable`] and [`command_set`]: MSI-X on (function mask off), and the command
//!   register bits a driver's device needs.

use alloc::vec::Vec;
use core::fmt;

use sumi_proto::device::{BARS, BarKind, PCI_CONFIG_DWORDS};
use sumi_rt::{Error, Handle, pci_config_read, pci_config_write};

/// Configuration-space offsets.
const VENDOR_ID: u8 = 0x00;
const DEVICE_ID: u8 = 0x02;
const COMMAND: u8 = 0x04;
const CLASS_REVISION: u8 = 0x08;
const HEADER_TYPE: u8 = 0x0E;
const BAR0: u8 = 0x10;

/// Command register bits: I/O space, memory space, bus mastering, INTx disable.
pub const COMMAND_IO: u16 = 1 << 0;
pub const COMMAND_MEMORY: u16 = 1 << 1;
pub const COMMAND_BUS_MASTER: u16 = 1 << 2;
pub const COMMAND_INTX_DISABLE: u16 = 1 << 10;

/// MSI-X message control bits (at the capability's offset + 2): enable, function mask.
const MSIX_ENABLE: u16 = 1 << 15;
const MSIX_FUNCTION_MASK: u16 = 1 << 14;
/// Header type bit: the device has functions 1–7.
const MULTI_FUNCTION: u32 = 0x80;
/// The vendor id of an absent function.
const NONE: u32 = 0xFFFF;

/// A PCI function that answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Function {
    /// `bus << 8 | device << 3 | function`.
    pub bdf: u16,
    pub vendor: u16,
    pub device: u16,
    /// Class, subclass and programming interface: `class << 16 | subclass << 8 | prog_if`.
    pub class: u32,
}

/// `bb:dd.f`, as people write a function's address.
pub struct Bdf(pub u16);

impl fmt::Display for Bdf {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:02x}:{:02x}.{}",
            self.0 >> 8,
            (self.0 >> 3) & 0x1F,
            self.0 & 7
        )
    }
}

impl fmt::Display for Function {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "pci {} {:04x}:{:04x} class {:06x}",
            Bdf(self.bdf),
            self.vendor,
            self.device,
            self.class
        )
    }
}

/// Reads `width` bytes at `offset` of `bdf`'s configuration space; `None` if the kernel
/// refuses (which the scan treats as an absent function).
fn read(hw: Handle, bdf: u16, offset: u8, width: u8) -> Option<u32> {
    pci_config_read(hw, bdf, offset, width).ok()
}

/// The function at `bdf`, if one answers.
fn function(hw: Handle, bdf: u16) -> Option<Function> {
    let vendor = read(hw, bdf, VENDOR_ID, 2)?;
    if vendor == NONE {
        return None;
    }
    Some(Function {
        bdf,
        // 16-bit reads: they fit.
        vendor: vendor as u16,
        device: read(hw, bdf, DEVICE_ID, 2)? as u16,
        class: read(hw, bdf, CLASS_REVISION, 4)? >> 8,
    })
}

/// Every function on buses 0–255, in address order. About 8 200 configuration reads when
/// there are few devices.
pub fn enumerate(hw: Handle) -> Vec<Function> {
    let mut found = Vec::new();
    for bus in 0..=255u16 {
        for device in 0..32u16 {
            let base = bus << 8 | device << 3;
            let Some(first) = function(hw, base) else {
                continue;
            };
            found.push(first);
            let multi = read(hw, base, HEADER_TYPE, 1).is_some_and(|h| h & MULTI_FUNCTION != 0);
            if multi {
                found.extend((1..8).filter_map(|f| function(hw, base | f)));
            }
        }
    }
    found
}

fn read32(hw: Handle, bdf: u16, offset: u8) -> Result<u32, Error> {
    pci_config_read(hw, bdf, offset, 4)
}

fn write32(hw: Handle, bdf: u16, offset: u8, value: u32) -> Result<(), Error> {
    pci_config_write(hw, bdf, offset, 4, value)
}

fn read16(hw: Handle, bdf: u16, offset: u8) -> Result<u16, Error> {
    // A 16-bit read: it fits.
    pci_config_read(hw, bdf, offset, 2).map(|v| v as u16)
}

fn write16(hw: Handle, bdf: u16, offset: u8, value: u16) -> Result<(), Error> {
    pci_config_write(hw, bdf, offset, 2, u32::from(value))
}

/// `bdf`'s configuration space: its first [`PCI_CONFIG_DWORDS`] dwords.
pub fn config(hw: Handle, bdf: u16) -> Result<[u32; PCI_CONFIG_DWORDS], Error> {
    let mut config = [0; PCI_CONFIG_DWORDS];
    for (i, dword) in config.iter_mut().enumerate() {
        // i < 64: the offset fits a byte.
        *dword = read32(hw, bdf, (4 * i) as u8)?;
    }
    Ok(config)
}

/// A base address register: its kind, the address it decodes at, and its size (0: none).
#[derive(Clone, Copy, Debug, Default)]
pub struct Bar {
    pub kind: BarKind,
    pub base: u64,
    pub size: u64,
}

/// Sizes `bdf`'s six base address registers: each one written all-ones and read back, then
/// restored, with memory and I/O decoding (and bus mastering) off meanwhile, so the device
/// never decodes a half-written address. A 64-bit memory BAR takes the next register as its
/// upper half (that register is then `BarKind::None`). Decoding is restored afterwards, on any
/// outcome; bus mastering stays off (it is turned on only once the device is reset).
pub fn size_bars(hw: Handle, bdf: u16) -> Result<[Bar; BARS], Error> {
    let command = read16(hw, bdf, COMMAND)?;
    let off = COMMAND_IO | COMMAND_MEMORY | COMMAND_BUS_MASTER;
    write16(hw, bdf, COMMAND, command & !off)?;
    let sized = size_all(hw, bdf);
    let restored = write16(hw, bdf, COMMAND, command & !COMMAND_BUS_MASTER);
    let bars = sized?;
    restored?;
    Ok(bars)
}

/// Writes all-ones to the register at `offset`, reads it back, restores `original`: the
/// read-back value.
fn probe(hw: Handle, bdf: u16, offset: u8, original: u32) -> Result<u32, Error> {
    write32(hw, bdf, offset, u32::MAX)?;
    let probed = read32(hw, bdf, offset);
    write32(hw, bdf, offset, original)?;
    probed
}

fn size_all(hw: Handle, bdf: u16) -> Result<[Bar; BARS], Error> {
    let mut bars = [Bar::default(); BARS];
    let mut i = 0;
    while i < BARS {
        // i < 6: the offset fits a byte.
        let at = BAR0 + 4 * i as u8;
        let original = read32(hw, bdf, at)?;
        if original & 1 != 0 {
            // I/O space: 16-bit addresses (the upper half may read back as 0).
            let mask = probe(hw, bdf, at, original)? & !3 | 0xFFFF_0000;
            let size = u64::from((!mask).wrapping_add(1));
            if mask != 0xFFFF_0000 {
                bars[i] = Bar {
                    kind: BarKind::Io,
                    base: u64::from(original & 0xFFFC),
                    size,
                };
            }
            i += 1;
            continue;
        }
        // Memory: bits 2:1 say 32 (0) or 64 (2) bits wide.
        let wide = (original >> 1) & 3 == 2 && i + 1 < BARS;
        let low = probe(hw, bdf, at, original)? & !0xF;
        let (high_original, high) = if wide {
            let h = read32(hw, bdf, at + 4)?;
            (h, probe(hw, bdf, at + 4, h)?)
        } else {
            (0, u32::MAX)
        };
        let mask = u64::from(high) << 32 | u64::from(low);
        if low != 0 || (wide && high != 0) {
            bars[i] = Bar {
                kind: if wide { BarKind::Mem64 } else { BarKind::Mem32 },
                base: u64::from(high_original) << 32 | u64::from(original & !0xF),
                size: (!mask).wrapping_add(1),
            };
        }
        i += if wide { 2 } else { 1 };
    }
    Ok(bars)
}

/// Turns MSI-X on for `bdf`, whose MSI-X capability is at `cap`, with the function mask off
/// (each entry stays masked until its driver writes it).
pub fn msix_enable(hw: Handle, bdf: u16, cap: u8) -> Result<(), Error> {
    let at = cap.checked_add(2).ok_or(Error::Invalid)?;
    let control = read16(hw, bdf, at)?;
    write16(hw, bdf, at, (control | MSIX_ENABLE) & !MSIX_FUNCTION_MASK)
}

/// Sets `bits` in `bdf`'s command register.
pub fn command_set(hw: Handle, bdf: u16, bits: u16) -> Result<(), Error> {
    let command = read16(hw, bdf, COMMAND)?;
    write16(hw, bdf, COMMAND, command | bits)
}
