//! Finds the MADT (the "APIC" table) through ACPI's RSDP and XSDT (or RSDT), and reads its
//! I/O APIC entries and its interrupt source overrides; and finds the FADT (the "FACP" table)
//! for its reset register, which the panic path uses to restart the machine.
//!
//! The tables are untrusted bytes: every checksum is verified and every length checked, and
//! malformed input is an [`AcpiError`], never a panic, an index out of bounds or an unbounded
//! loop. Nothing allocates. The caller supplies a `read(physical address, length)` that
//! returns the bytes there (or `None` if it cannot), so this crate knows nothing of mappings.
#![no_std]

/// The longest table [`find_madt`] reads (a sane bound; real ones are a few KiB at most).
pub const MAX_TABLE_LEN: usize = 1 << 20;

/// Every system description table starts with this header.
const HEADER_LEN: usize = 36;
/// The MADT's fixed fields (local APIC address, flags) after the header.
const MADT_FIXED_LEN: usize = HEADER_LEN + 8;
/// The RSDP of ACPI 1.0 (revision 0): signature, checksum, OEM id, revision, RSDT address.
const RSDP_V1_LEN: usize = 20;
/// The ACPI 2.0+ RSDP adds length, XSDT address, extended checksum and three reserved bytes.
const RSDP_V2_LEN: usize = 36;

/// The shortest FADT: ACPI 1.0's, up to and including its flags.
const FADT_MIN_LEN: usize = 116;
/// The FADT's flags (a `u32`).
const FADT_FLAGS: usize = 112;
/// The FADT's `RESET_REG` (a generic address structure, 12 bytes) and `RESET_VALUE` (a byte);
/// a FADT shorter than `FADT_RESET_VALUE + 1` has neither.
const FADT_RESET_REG: usize = 116;
const FADT_RESET_VALUE: usize = 128;
/// The FADT flag saying the reset register is supported.
const RESET_REG_SUP: u32 = 1 << 10;
/// Generic address structure address spaces.
const SPACE_MEMORY: u8 = 0;
const SPACE_IO: u8 = 1;

/// MADT entry types.
const ENTRY_LOCAL_APIC: u8 = 0;
const ENTRY_IO_APIC: u8 = 1;
const ENTRY_OVERRIDE: u8 = 2;

/// Why no MADT was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcpiError {
    /// The RSDP is too short, has the wrong signature or names no root table.
    BadRsdp,
    /// A structure's bytes do not sum to zero.
    BadChecksum,
    /// A table has the wrong signature, a length out of range, or a malformed entry.
    BadTable,
    /// `read` could not supply a table the walk needs (the root table, or the MADT itself).
    Unreadable,
    /// The root table lists no MADT.
    NoMadt,
    /// The root table lists no FADT.
    NoFadt,
}

/// An I/O APIC, as the MADT describes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoApic {
    pub id: u8,
    /// The physical address of its registers.
    pub address: u32,
    /// The global system interrupt of its first input.
    pub gsi_base: u32,
}

/// An ISA interrupt wired to another GSI, or with another polarity or trigger mode, than the
/// ISA default (GSI = IRQ, active high, edge). "Conforms to the bus" is resolved to that
/// default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Override {
    pub isa_irq: u8,
    pub gsi: u32,
    pub active_low: bool,
    pub level: bool,
}

/// A checked MADT: its entries are known to be well formed.
#[derive(Clone, Copy, Debug)]
pub struct Madt<'a> {
    local_apic_address: u32,
    entries: &'a [u8],
}

impl<'a> Madt<'a> {
    /// The physical address of the local APICs' registers.
    pub fn local_apic_address(&self) -> u32 {
        self.local_apic_address
    }

    /// The APIC ids of the enabled (or online-capable) processors.
    pub fn local_apics(&self) -> impl Iterator<Item = u8> + 'a {
        Entries(self.entries).filter_map(|(kind, e)| {
            if kind != ENTRY_LOCAL_APIC {
                return None;
            }
            let flags = u32_at(e, 4)?;
            (flags & 0b11 != 0).then_some(*e.get(3)?)
        })
    }

    /// The I/O APICs.
    pub fn ioapics(&self) -> impl Iterator<Item = IoApic> + 'a {
        Entries(self.entries).filter_map(|(kind, e)| {
            (kind == ENTRY_IO_APIC).then_some(())?;
            Some(IoApic {
                id: *e.get(2)?,
                address: u32_at(e, 4)?,
                gsi_base: u32_at(e, 8)?,
            })
        })
    }

    /// The interrupt source overrides of the ISA bus.
    pub fn overrides(&self) -> impl Iterator<Item = Override> + 'a {
        Entries(self.entries).filter_map(|(kind, e)| {
            // Bus 0 is ISA, the only bus overrides are defined for.
            (kind == ENTRY_OVERRIDE && *e.get(2)? == 0).then_some(())?;
            let flags = u16_at(e, 8)?;
            Some(Override {
                isa_irq: *e.get(3)?,
                gsi: u32_at(e, 4)?,
                // Polarity: 01 active high, 11 active low (00 conforms: high for ISA).
                active_low: flags & 0b11 == 0b11,
                // Trigger mode: 01 edge, 11 level (00 conforms: edge for ISA).
                level: (flags >> 2) & 0b11 == 0b11,
            })
        })
    }
}

/// The MADT's entries, each as `(type, its bytes)`; stops at the first malformed one.
struct Entries<'a>(&'a [u8]);

impl<'a> Iterator for Entries<'a> {
    type Item = (u8, &'a [u8]);

    fn next(&mut self) -> Option<(u8, &'a [u8])> {
        let kind = *self.0.first()?;
        let len = usize::from(*self.0.get(1)?);
        if len < 2 {
            self.0 = &[];
            return None;
        }
        let Some(entry) = self.0.get(..len) else {
            self.0 = &[];
            return None;
        };
        self.0 = &self.0[len..];
        Some((kind, entry))
    }
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        b.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        b.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        b.get(at..at.checked_add(8)?)?.try_into().ok()?,
    ))
}

/// Whether `b` sums to zero (mod 256), as every ACPI checksum requires.
fn checksum_ok(b: &[u8]) -> bool {
    b.iter().fold(0u8, |sum, &x| sum.wrapping_add(x)) == 0
}

/// Finds the MADT. `rsdp` holds the RSDP's bytes (20 for ACPI 1.0, 36 or more otherwise);
/// `read(address, len)` returns the `len` bytes at physical `address`, or `None`. The XSDT is
/// used when the RSDP names one, else the RSDT. A table listed in the root table that cannot
/// be read is skipped; the root table and the MADT must be readable and pass their checks.
pub fn find_madt<'a>(
    rsdp: &[u8],
    read: impl Fn(u64, usize) -> Option<&'a [u8]>,
) -> Result<Madt<'a>, AcpiError> {
    parse_madt(find(rsdp, &read, b"APIC")?.ok_or(AcpiError::NoMadt)?)
}

/// Finds the FADT, as [`find_madt`] finds the MADT. A FADT shorter than ACPI 1.0's
/// (116 bytes) is `BadTable`.
pub fn find_fadt<'a>(
    rsdp: &[u8],
    read: impl Fn(u64, usize) -> Option<&'a [u8]>,
) -> Result<Fadt<'a>, AcpiError> {
    let table = find(rsdp, &read, b"FACP")?.ok_or(AcpiError::NoFadt)?;
    if table.len() < FADT_MIN_LEN {
        return Err(AcpiError::BadTable);
    }
    Ok(Fadt { table })
}

/// Where a register is: memory or I/O space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddressSpace {
    Memory,
    Io,
}

/// The FADT's reset register: writing `value` to it (one byte) restarts the machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResetRegister {
    pub space: AddressSpace,
    /// A physical address in memory space, or a port (at most 0xFFFF) in I/O space.
    pub address: u64,
    pub value: u8,
}

/// A checked FADT: whole, with its checksum, and at least ACPI 1.0's length.
#[derive(Clone, Copy, Debug)]
pub struct Fadt<'a> {
    table: &'a [u8],
}

impl Fadt<'_> {
    /// The reset register, if the FADT has one (ACPI 2.0 or later), says it is supported
    /// (`RESET_REG_SUP`), and puts it at a non-zero address in memory or I/O space (a port
    /// that fits 16 bits). A register in another space (PCI configuration space, …) is `None`.
    pub fn reset(&self) -> Option<ResetRegister> {
        let flags = u32_at(self.table, FADT_FLAGS)?;
        if flags & RESET_REG_SUP == 0 {
            return None;
        }
        let value = *self.table.get(FADT_RESET_VALUE)?;
        let space = match *self.table.get(FADT_RESET_REG)? {
            SPACE_MEMORY => AddressSpace::Memory,
            SPACE_IO => AddressSpace::Io,
            _ => return None,
        };
        let address = u64_at(self.table, FADT_RESET_REG + 4)?;
        let fits = match space {
            AddressSpace::Memory => address != 0,
            AddressSpace::Io => address != 0 && address <= 0xFFFF,
        };
        fits.then_some(ResetRegister {
            space,
            address,
            value,
        })
    }
}

/// The table with `signature` that the root table (named by the RSDP) lists, whole and
/// checked, or `None` if it lists none. The XSDT is used when the RSDP names one, else the
/// RSDT. A table listed in the root table that cannot be read is skipped; the root table and
/// the table found must be readable and pass their checks.
fn find<'a>(
    rsdp: &[u8],
    read: &impl Fn(u64, usize) -> Option<&'a [u8]>,
    signature: &[u8; 4],
) -> Result<Option<&'a [u8]>, AcpiError> {
    let v1 = rsdp.get(..RSDP_V1_LEN).ok_or(AcpiError::BadRsdp)?;
    if &v1[..8] != b"RSD PTR " {
        return Err(AcpiError::BadRsdp);
    }
    if !checksum_ok(v1) {
        return Err(AcpiError::BadChecksum);
    }
    let rsdt = u64::from(u32_at(v1, 16).ok_or(AcpiError::BadRsdp)?);
    let (root, wide) = if v1[15] >= 2 {
        let len = u32_at(rsdp, 20).ok_or(AcpiError::BadRsdp)? as usize;
        if len < RSDP_V2_LEN {
            return Err(AcpiError::BadRsdp);
        }
        let v2 = rsdp.get(..len).ok_or(AcpiError::BadRsdp)?;
        if !checksum_ok(v2) {
            return Err(AcpiError::BadChecksum);
        }
        match u64_at(v2, 24).ok_or(AcpiError::BadRsdp)? {
            0 => (rsdt, false),
            xsdt => (xsdt, true),
        }
    } else {
        (rsdt, false)
    };
    if root == 0 {
        return Err(AcpiError::BadRsdp);
    }
    let root_table = table(read, root, if wide { b"XSDT" } else { b"RSDT" })?;
    let width = if wide { 8 } else { 4 };
    for entry in root_table[HEADER_LEN..].chunks_exact(width) {
        let address = if wide {
            u64_at(entry, 0)
        } else {
            u32_at(entry, 0).map(u64::from)
        }
        .ok_or(AcpiError::BadTable)?;
        let Some(header) = read(address, HEADER_LEN) else {
            continue;
        };
        if header.get(..4) == Some(signature.as_slice()) {
            return table(read, address, signature).map(Some);
        }
    }
    Ok(None)
}

/// The whole table at `address`, if its signature is `signature`, its length is sane and its
/// checksum holds.
fn table<'a>(
    read: &impl Fn(u64, usize) -> Option<&'a [u8]>,
    address: u64,
    signature: &[u8; 4],
) -> Result<&'a [u8], AcpiError> {
    let header = read(address, HEADER_LEN).ok_or(AcpiError::Unreadable)?;
    if header.len() != HEADER_LEN || &header[..4] != signature {
        return Err(AcpiError::BadTable);
    }
    let len = u32_at(header, 4).ok_or(AcpiError::BadTable)? as usize;
    if !(HEADER_LEN..=MAX_TABLE_LEN).contains(&len) {
        return Err(AcpiError::BadTable);
    }
    let whole = read(address, len).ok_or(AcpiError::Unreadable)?;
    if whole.len() != len || &whole[..4] != signature {
        return Err(AcpiError::BadTable);
    }
    if !checksum_ok(whole) {
        return Err(AcpiError::BadChecksum);
    }
    Ok(whole)
}

/// Checks the MADT's fixed fields and every entry's length.
fn parse_madt(t: &[u8]) -> Result<Madt<'_>, AcpiError> {
    let local_apic_address = u32_at(t, HEADER_LEN).ok_or(AcpiError::BadTable)?;
    let entries = t.get(MADT_FIXED_LEN..).ok_or(AcpiError::BadTable)?;
    let mut rest = entries;
    while !rest.is_empty() {
        let (kind, len) = match rest {
            [kind, len, ..] => (*kind, usize::from(*len)),
            _ => return Err(AcpiError::BadTable),
        };
        let least = match kind {
            ENTRY_LOCAL_APIC => 8,
            ENTRY_IO_APIC => 12,
            ENTRY_OVERRIDE => 10,
            _ => 2,
        };
        if len < least || len > rest.len() {
            return Err(AcpiError::BadTable);
        }
        rest = &rest[len..];
    }
    Ok(Madt {
        local_apic_address,
        entries,
    })
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec;
    use std::vec::Vec;

    use super::*;

    /// Where the test image's memory starts.
    const BASE: u64 = 0x7FE0_0000;
    const XSDT: usize = 0x40;
    const RSDT: usize = 0x80;
    const FACP: usize = 0x100;
    const MADT: usize = 0x200;

    /// Sets byte `at` so that `b[start..start + len]` sums to zero.
    fn fix(b: &mut [u8], start: usize, len: usize, at: usize) {
        let end = (start + len).min(b.len());
        if start >= end || at >= b.len() {
            return;
        }
        b[at] = 0;
        let sum = b[start..end].iter().fold(0u8, |s, &x| s.wrapping_add(x));
        b[at] = 0u8.wrapping_sub(sum);
    }

    fn header(b: &mut Vec<u8>, at: usize, signature: &[u8; 4], body: &[u8]) {
        let len = HEADER_LEN + body.len();
        if b.len() < at + len {
            b.resize(at + len, 0);
        }
        b[at..at + 4].copy_from_slice(signature);
        b[at + 4..at + 8].copy_from_slice(&(len as u32).to_le_bytes());
        b[at + 8] = 1;
        b[at + 10..at + 16].copy_from_slice(b"BOCHS ");
        b[at + HEADER_LEN..at + len].copy_from_slice(body);
    }

    /// The length field of the table at `at`, clamped to the image.
    fn table_len(b: &[u8], at: usize) -> usize {
        u32_at(b, at + 4)
            .map_or(0, |l| l as usize)
            .min(b.len() - at.min(b.len()))
    }

    /// Recomputes every checksum of the image (after a mutation, so the parser goes deeper).
    fn fix_all(b: &mut [u8]) {
        fix(b, 0, RSDP_V1_LEN, 8);
        let ext = u32_at(b, 20).map_or(0, |l| l as usize).min(RSDP_V2_LEN);
        fix(b, 0, ext, 32);
        for at in [XSDT, RSDT, FACP, MADT] {
            let len = table_len(b, at);
            fix(b, at, len, at + 9);
        }
    }

    /// A q35-like MADT body: 4 local APICs, an I/O APIC at 0xFEC0_0000 (GSI base 0), a local
    /// APIC NMI entry, overrides IRQ0 → GSI2 and IRQ9 active-high level.
    fn madt_body() -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&0xFEE0_0000u32.to_le_bytes());
        body.extend_from_slice(&1u32.to_le_bytes());
        for i in 0..4u8 {
            body.extend_from_slice(&[0, 8, i, i, 1, 0, 0, 0]);
        }
        body.extend_from_slice(&[1, 12, 0, 0]);
        body.extend_from_slice(&0xFEC0_0000u32.to_le_bytes());
        body.extend_from_slice(&0u32.to_le_bytes());
        body.extend_from_slice(&[2, 10, 0, 0, 2, 0, 0, 0, 0, 0]);
        body.extend_from_slice(&[2, 10, 0, 9, 9, 0, 0, 0, 0x0d, 0]);
        // Local APIC NMI: an entry type the parser skips.
        body.extend_from_slice(&[4, 6, 0xff, 0, 0, 1]);
        body
    }

    /// The image: RSDP (ACPI 2.0, or 1.0 with `rsdt_only`), XSDT and RSDT each listing a FACP
    /// and the MADT.
    fn image(rsdt_only: bool) -> Vec<u8> {
        let mut b = vec![0u8; MADT];
        b[..8].copy_from_slice(b"RSD PTR ");
        b[9..15].copy_from_slice(b"BOCHS ");
        b[15] = if rsdt_only { 0 } else { 2 };
        b[16..20].copy_from_slice(&((BASE as usize + RSDT) as u32).to_le_bytes());
        if !rsdt_only {
            b[20..24].copy_from_slice(&(RSDP_V2_LEN as u32).to_le_bytes());
            b[24..32].copy_from_slice(&(BASE + XSDT as u64).to_le_bytes());
        }
        let mut xsdt = Vec::new();
        let mut rsdt = Vec::new();
        for at in [FACP, MADT] {
            xsdt.extend_from_slice(&(BASE + at as u64).to_le_bytes());
            rsdt.extend_from_slice(&((BASE + at as u64) as u32).to_le_bytes());
        }
        header(&mut b, XSDT, b"XSDT", &xsdt);
        header(&mut b, RSDT, b"RSDT", &rsdt);
        header(&mut b, FACP, b"FACP", &[0; 16]);
        header(&mut b, MADT, b"APIC", &madt_body());
        fix_all(&mut b);
        b
    }

    fn reader<'a>(mem: &'a [u8]) -> impl Fn(u64, usize) -> Option<&'a [u8]> {
        move |address, len| {
            let at = usize::try_from(address.checked_sub(BASE)?).ok()?;
            mem.get(at..at.checked_add(len)?)
        }
    }

    fn parse(mem: &[u8]) -> Result<Madt<'_>, AcpiError> {
        find_madt(&mem[..mem.len().min(RSDP_V2_LEN)], reader(mem))
    }

    fn check_q35(madt: &Madt) {
        assert_eq!(madt.local_apic_address(), 0xFEE0_0000);
        assert_eq!(madt.local_apics().collect::<Vec<_>>(), [0, 1, 2, 3]);
        assert_eq!(
            madt.ioapics().collect::<Vec<_>>(),
            [IoApic {
                id: 0,
                address: 0xFEC0_0000,
                gsi_base: 0
            }]
        );
        assert_eq!(
            madt.overrides().collect::<Vec<_>>(),
            [
                Override {
                    isa_irq: 0,
                    gsi: 2,
                    active_low: false,
                    level: false
                },
                Override {
                    isa_irq: 9,
                    gsi: 9,
                    active_low: false,
                    level: true
                }
            ]
        );
    }

    #[test]
    fn q35_image_parses() {
        let mem = image(false);
        check_q35(&parse(&mem).expect("a MADT"));
    }

    #[test]
    fn rsdt_only_image_parses() {
        let mem = image(true);
        assert_eq!(mem[15], 0);
        check_q35(&find_madt(&mem[..RSDP_V1_LEN], reader(&mem)).expect("a MADT"));
    }

    #[test]
    fn active_low_level_override() {
        let mut mem = image(false);
        // IRQ9: polarity 11 (low), trigger 11 (level).
        let at = mem.len() - 6 - 2;
        mem[at] = 0x0f;
        fix_all(&mut mem);
        let madt = parse(&mem).expect("a MADT");
        let o = madt.overrides().nth(1).expect("the IRQ9 override");
        assert!(o.active_low && o.level);
    }

    #[test]
    fn bad_checksums_are_errors() {
        // In the RSDP, the extended RSDP, the XSDT and the MADT.
        for at in [10, 30, XSDT + 20, MADT + 20] {
            let mut mem = image(false);
            mem[at] ^= 0x55;
            assert_eq!(parse(&mem).err(), Some(AcpiError::BadChecksum), "byte {at}");
        }
        // A bad FACP checksum does not matter: it is never read whole.
        let mut mem = image(false);
        mem[FACP + 40] ^= 1;
        assert!(parse(&mem).is_ok());
    }

    #[test]
    fn other_errors() {
        let mut mem = image(false);
        mem[0] = b'X';
        assert_eq!(parse(&mem).err(), Some(AcpiError::BadRsdp));
        // No MADT listed: the XSDT's second entry points at the FACP too.
        let mut mem = image(false);
        let second = XSDT + HEADER_LEN + 8;
        mem[second..second + 8].copy_from_slice(&(BASE + FACP as u64).to_le_bytes());
        fix_all(&mut mem);
        assert_eq!(parse(&mem).err(), Some(AcpiError::NoMadt));
        // A MADT entry with a length that runs past the table.
        let mut mem = image(false);
        let last = mem.len() - 6;
        mem[last + 1] = 7;
        fix_all(&mut mem);
        assert_eq!(parse(&mem).err(), Some(AcpiError::BadTable));
        // An entry of length 0 would loop forever if it were not refused.
        mem[last + 1] = 0;
        fix_all(&mut mem);
        assert_eq!(parse(&mem).err(), Some(AcpiError::BadTable));
        // Nor is an entry of length 1, shorter than its own type and length bytes.
        mem[last + 1] = 1;
        fix_all(&mut mem);
        assert_eq!(parse(&mem).err(), Some(AcpiError::BadTable));
        // An unreadable root table.
        let mut mem = image(false);
        mem[24..32].copy_from_slice(&0x1000u64.to_le_bytes());
        fix_all(&mut mem);
        assert_eq!(parse(&mem).err(), Some(AcpiError::Unreadable));
    }

    #[test]
    fn every_truncation_is_an_error() {
        let full = image(false);
        for len in 0..full.len() {
            let mem = &full[..len];
            assert!(parse(mem).is_err(), "truncated to {len}");
        }
        assert!(parse(&full).is_ok());
        let full = image(true);
        for len in 0..full.len() {
            let mem = &full[..len];
            assert!(
                find_madt(&mem[..len.min(RSDP_V1_LEN)], reader(mem)).is_err(),
                "truncated to {len}"
            );
        }
    }

    /// The FADT's length in the test image: ACPI 3.0's, as q35's is (it ends before the MADT).
    const FADT_LEN: usize = 244;

    /// The image of [`image`] with a q35-like FADT in place of the stub FACP: the reset
    /// register in I/O space at 0xCF9 with the value 0x06, and `RESET_REG_SUP` set if
    /// `supported`.
    fn image_with_fadt(supported: bool) -> Vec<u8> {
        let mut b = image(false);
        let mut body = vec![0u8; FADT_LEN - HEADER_LEN];
        let flags: u32 = if supported { 1 << 10 } else { 0 } | 0x0000_04a5 & !(1 << 10);
        body[112 - HEADER_LEN..116 - HEADER_LEN].copy_from_slice(&flags.to_le_bytes());
        // RESET_REG: system I/O, 8 bits, offset 0, byte access, at 0xCF9.
        body[116 - HEADER_LEN..120 - HEADER_LEN].copy_from_slice(&[1, 8, 0, 1]);
        body[120 - HEADER_LEN..128 - HEADER_LEN].copy_from_slice(&0xCF9u64.to_le_bytes());
        body[128 - HEADER_LEN] = 0x06;
        header(&mut b, FACP, b"FACP", &body);
        const { assert!(FACP + FADT_LEN <= MADT) };
        fix_all(&mut b);
        b
    }

    fn fadt(mem: &[u8]) -> Result<Fadt<'_>, AcpiError> {
        find_fadt(&mem[..mem.len().min(RSDP_V2_LEN)], reader(mem))
    }

    #[test]
    fn fadt_reset_register_found() {
        let mem = image_with_fadt(true);
        let f = fadt(&mem).expect("a FADT");
        assert_eq!(
            f.reset(),
            Some(ResetRegister {
                space: AddressSpace::Io,
                address: 0xCF9,
                value: 0x06
            })
        );
        // The MADT is still found beside it.
        check_q35(&parse(&mem).expect("a MADT"));
        // In memory space.
        let mut mem = image_with_fadt(true);
        mem[FACP + 116] = 0;
        mem[FACP + 120..FACP + 128].copy_from_slice(&0xFED0_0000u64.to_le_bytes());
        fix_all(&mut mem);
        assert_eq!(
            fadt(&mem).expect("a FADT").reset(),
            Some(ResetRegister {
                space: AddressSpace::Memory,
                address: 0xFED0_0000,
                value: 0x06
            })
        );
    }

    #[test]
    fn fadt_without_reset_flag_has_none() {
        let mem = image_with_fadt(false);
        assert_eq!(fadt(&mem).expect("a FADT").reset(), None);
        // Flag set, but in a space the kernel does not write (PCI configuration), at address
        // 0, or an I/O port past 0xFFFF: none either.
        for (at, value) in [(116, 2u64), (120, 0), (120, 0x1_0000)] {
            let mut mem = image_with_fadt(true);
            if at == 116 {
                mem[FACP + 116] = value as u8;
            } else {
                mem[FACP + 120..FACP + 128].copy_from_slice(&value.to_le_bytes());
            }
            fix_all(&mut mem);
            assert_eq!(fadt(&mem).expect("a FADT").reset(), None, "{at} {value:#x}");
        }
        // An ACPI 1.0 FADT (116 bytes) has no reset register.
        let mut mem = image_with_fadt(true);
        mem[FACP + 4..FACP + 8].copy_from_slice(&116u32.to_le_bytes());
        fix_all(&mut mem);
        assert_eq!(fadt(&mem).expect("a FADT").reset(), None);
        // The stub FACP of the MADT tests is too short to be a FADT at all.
        assert_eq!(fadt(&image(false)).err(), Some(AcpiError::BadTable));
        // None listed.
        let mut mem = image_with_fadt(true);
        let first = XSDT + HEADER_LEN;
        mem[first..first + 8].copy_from_slice(&(BASE + MADT as u64).to_le_bytes());
        fix_all(&mut mem);
        assert_eq!(fadt(&mem).err(), Some(AcpiError::NoFadt));
        // A bad checksum.
        let mut mem = image_with_fadt(true);
        mem[FACP + 200] ^= 1;
        assert_eq!(fadt(&mem).err(), Some(AcpiError::BadChecksum));
    }

    #[test]
    fn every_fadt_truncation_is_an_error() {
        let full = image_with_fadt(true);
        for len in 0..FACP + FADT_LEN {
            assert!(fadt(&full[..len]).is_err(), "truncated to {len}");
        }
        assert!(fadt(&full[..FACP + FADT_LEN]).is_ok());
        // Every length the FADT claims below the reset value's byte (and at least a header)
        // still parses, without a reset register; none panics.
        for len in HEADER_LEN..=FADT_LEN {
            let mut mem = image_with_fadt(true);
            mem[FACP + 4..FACP + 8].copy_from_slice(&(len as u32).to_le_bytes());
            fix_all(&mut mem);
            match fadt(&mem) {
                Ok(f) => assert_eq!(f.reset().is_some(), len > 128, "length {len}"),
                Err(e) => assert_eq!(e, AcpiError::BadTable, "length {len}"),
            }
        }
    }

    /// xorshift64*: deterministic, so a failure reproduces.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    #[test]
    fn random_mutations_never_panic() {
        let mut rng = Rng(0x5EED_AC01);
        let (mut ok, mut deep) = (0, 0);
        for i in 0..10_000 {
            let mut mem = image(i % 3 == 0);
            for _ in 0..1 + rng.below(8) {
                let at = match rng.below(4) {
                    // Mostly the MADT and the root tables, where the structure is.
                    0 | 1 => MADT + rng.below(mem.len() - MADT),
                    2 => rng.below(MADT),
                    _ => [4, 5, 24, 25, 26, 27, XSDT + 4, MADT + 4, MADT + 45][rng.below(9)],
                };
                mem[at] = rng.next() as u8;
            }
            // Half the time with the checksums made right, so the walk gets past them.
            if rng.below(2) == 0 {
                fix_all(&mut mem);
            }
            let rsdp = &mem[..rng.below(RSDP_V2_LEN + 1).max(RSDP_V1_LEN)];
            match find_madt(rsdp, reader(&mem)) {
                Ok(madt) => {
                    ok += 1;
                    let _ = madt.local_apics().count();
                    let _ = madt.ioapics().count();
                    let _ = madt.overrides().count();
                }
                Err(AcpiError::BadChecksum) => {}
                Err(_) => deep += 1,
            }
        }
        // The fuzzing reached past the checksums and parsed tables as well.
        assert!(ok > 100 && deep > 100, "ok {ok}, deep {deep}");
    }

    #[test]
    fn random_fadt_mutations_never_panic() {
        let mut rng = Rng(0xFAD7_0001);
        let (mut reset, mut other) = (0, 0);
        for _ in 0..10_000 {
            let mut mem = image_with_fadt(true);
            for _ in 0..1 + rng.below(6) {
                // Mostly the FADT's length, flags and reset register.
                let at = match rng.below(3) {
                    0 => FACP + [4, 5, 112, 113, 116, 120, 121, 126, 127, 128][rng.below(10)],
                    1 => FACP + rng.below(FADT_LEN),
                    _ => rng.below(MADT),
                };
                mem[at] = rng.next() as u8;
            }
            if rng.below(4) != 0 {
                fix_all(&mut mem);
            }
            match fadt(&mem) {
                Ok(f) if f.reset().is_some() => reset += 1,
                _ => other += 1,
            }
        }
        assert!(reset > 100 && other > 100, "reset {reset}, other {other}");
    }
}
