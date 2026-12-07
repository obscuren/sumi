//! PCI configuration-space logic for `fudebako` (design spec §13.1): [`size_all`] sizes a
//! function's six base address registers through the caller's configuration accesses.
//!
//! Pure logic: no system calls, no allocation. The function's answers are untrusted; nothing
//! here can overflow or index out of bounds whatever they are.
#![no_std]

#[cfg(test)]
extern crate std;

use sumi_proto::device::{BARS, BarKind};

/// The offset of base address register 0 in configuration space; BAR `i` is at `BAR0 + 4i`.
pub const BAR0: u8 = 0x10;

/// A base address register: its kind, the address it decodes at, and its size (0: none).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bar {
    pub kind: BarKind,
    pub base: u64,
    pub size: u64,
}

/// Sizes the six base address registers of a function whose 32-bit configuration registers
/// `read` and `write` reach (by byte offset): each one written all-ones, read back, then
/// restored. The caller turns decoding off around it, so the device never decodes a
/// half-written address.
///
/// - An I/O BAR decodes 16-bit addresses: its upper half may read back as 0.
/// - A 64-bit memory BAR takes the next register as its upper half (that register is then
///   `BarKind::None`). BAR 5 has no next register: one that claims 64 bits is `None`, and is
///   not probed (its address would be truncated).
/// - A register that reads back 0 is not implemented: `None`.
///
/// The first failed access ends it with that error (a register probed so far is restored
/// first, if the write to restore it works).
pub fn size_all<E>(
    mut read: impl FnMut(u8) -> Result<u32, E>,
    mut write: impl FnMut(u8, u32) -> Result<(), E>,
) -> Result<[Bar; BARS], E> {
    let mut bars = [Bar::default(); BARS];
    let mut i = 0;
    while i < BARS {
        // i < 6: the offset fits a byte.
        let at = BAR0 + 4 * i as u8;
        let original = read(at)?;
        if original & 1 != 0 {
            // I/O space: 16-bit addresses (the upper half may read back as 0).
            let mask = probe(&mut read, &mut write, at, original)? & !3 | 0xFFFF_0000;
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
        let wide = (original >> 1) & 3 == 2;
        if wide && i + 1 == BARS {
            // No register left for the upper half: refused, not truncated.
            break;
        }
        let low = probe(&mut read, &mut write, at, original)? & !0xF;
        let (high_original, high) = if wide {
            let h = read(at + 4)?;
            (h, probe(&mut read, &mut write, at + 4, h)?)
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

/// Writes all-ones to the register at `at`, reads it back, restores `original`: the read-back
/// value.
fn probe<E>(
    read: &mut impl FnMut(u8) -> Result<u32, E>,
    write: &mut impl FnMut(u8, u32) -> Result<(), E>,
    at: u8,
    original: u32,
) -> Result<u32, E> {
    write(at, u32::MAX)?;
    let probed = read(at);
    write(at, original)?;
    probed
}

#[cfg(test)]
mod tests;
