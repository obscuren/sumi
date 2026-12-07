//! Finding PCI functions (spec §13.1): every function's vendor id on buses 0–255, through
//! `pci_config_read` (devices 0–31; functions 1–7 only where function 0's header says
//! multi-function). Task 13 matches drivers against what this finds.

use alloc::vec::Vec;
use core::fmt;

use sumi_rt::{Handle, pci_config_read};

/// Configuration-space offsets.
const VENDOR_ID: u8 = 0x00;
const DEVICE_ID: u8 = 0x02;
const CLASS_REVISION: u8 = 0x08;
const HEADER_TYPE: u8 = 0x0E;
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
