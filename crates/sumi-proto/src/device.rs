//! [`DeviceInfo`] (spec §13.1): the one message `fudebako` queues on a driver's `device`
//! channel, describing the device and the resource handles it carries.

use sumi_abi::{MSG_MAX_HANDLES, MsiInfo};

use crate::header::{Body, Header, Reader, Writer, codec};
use crate::{BAD_MESSAGE, Status};

/// [`DeviceInfo`] (an event).
pub const DEVICE_INFO: u32 = 0x400;

/// The longest ISA device name.
pub const ISA_NAME_MAX: usize = 16;

/// The number of PCI base address registers.
pub const BARS: usize = 6;

/// The largest encoded [`DeviceInfo`] (a PCI one with every option is under 400 bytes): the
/// buffer the device manager encodes into and a driver reads into.
pub const DEVICE_INFO_MAX: usize = 512;

/// The dwords of a PCI function's configuration space a driver is given: the first 256 bytes
/// (the header and the capability list).
pub const PCI_CONFIG_DWORDS: usize = 64;

/// The short name of an ISA device (`i8042`): 1 to [`ISA_NAME_MAX`] bytes of UTF-8, held
/// inline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IsaName {
    len: u8,
    bytes: [u8; ISA_NAME_MAX],
}

impl IsaName {
    /// `name`, if it is 1 to [`ISA_NAME_MAX`] bytes.
    pub fn new(name: &str) -> Option<IsaName> {
        if !(1..=ISA_NAME_MAX).contains(&name.len()) {
            return None;
        }
        let mut bytes = [0; ISA_NAME_MAX];
        bytes[..name.len()].copy_from_slice(name.as_bytes());
        Some(IsaName {
            len: name.len() as u8,
            bytes,
        })
    }

    pub fn as_str(&self) -> &str {
        // Made from a `&str` by `new`: valid UTF-8 of `len` bytes.
        core::str::from_utf8(&self.bytes[..usize::from(self.len)]).unwrap_or("")
    }
}

/// Where the device sits.
// A PCI function's 256 bytes of configuration space make it much larger than an ISA name;
// there is one per driver start, so the size does not matter.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bus {
    /// A PCI function: `bdf` is `bus << 8 | device << 3 | function`; `class` is the class
    /// code, subclass and programming interface (`class << 16 | subclass << 8 | prog_if`).
    /// `config` is its configuration space as the device manager read it before starting the
    /// driver (dword `i` at offset `4 i`): a driver has no configuration access of its own,
    /// and finds its capabilities (virtio's structures, MSI-X) here. Like the device, it is
    /// untrusted.
    Pci {
        bdf: u16,
        vendor: u16,
        device: u16,
        class: u32,
        config: [u32; PCI_CONFIG_DWORDS],
    },
    /// An ISA device at fixed resources, by name.
    Isa { name: IsaName },
}

/// What a base address register decodes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BarKind {
    /// Not implemented (or the upper half of a 64-bit BAR).
    #[default]
    None = 0,
    Mem32 = 1,
    Mem64 = 2,
    Io = 3,
}

/// One base address register: its kind and size in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bar {
    pub kind: BarKind,
    pub size: u64,
}

/// Where the device's MSI-X table lies: in BAR `bar` (0–5) at `offset`, with `entries`
/// entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Msix {
    pub bar: u8,
    pub offset: u32,
    pub entries: u16,
}

/// A device and its resources. The message carries [`DeviceInfo::handles`] handles, in this
/// order: an MMIO object per memory BAR (`n_mmio`, in BAR order), the interrupts (`n_irq`),
/// the DMA object (if `has_dma`), the I/O port objects (`n_io`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub bus: Bus,
    pub bars: [Bar; BARS],
    pub msix: Option<Msix>,
    /// The message the device's MSI or MSI-X entry must write (`irq_create`'s answer).
    pub msi: Option<MsiInfo>,
    pub n_mmio: u8,
    pub n_irq: u8,
    pub has_dma: bool,
    pub n_io: u8,
}

impl DeviceInfo {
    /// The handles it carries: at most a message's 16.
    pub fn handles(&self) -> usize {
        usize::from(self.n_mmio)
            + usize::from(self.n_irq)
            + usize::from(self.has_dma)
            + usize::from(self.n_io)
    }

    /// [`BAD_MESSAGE`] if the counts do not fit a message, or more MMIO objects than BARs.
    fn check(&self) -> Result<(), Status> {
        if self.handles() > MSG_MAX_HANDLES || usize::from(self.n_mmio) > BARS {
            return Err(BAD_MESSAGE);
        }
        Ok(())
    }
}

/// Bus tags on the wire.
const PCI: u8 = 1;
const ISA: u8 = 2;

impl<'a> Body<'a> for DeviceInfo {
    const ORDINAL: u32 = DEVICE_INFO;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.check()?;
        match &self.bus {
            Bus::Pci {
                bdf,
                vendor,
                device,
                class,
                config,
            } => {
                w.u8(PCI)?;
                w.u16(*bdf)?;
                w.u16(*vendor)?;
                w.u16(*device)?;
                w.u32(*class)?;
                for dword in config {
                    w.u32(*dword)?;
                }
            }
            Bus::Isa { name } => {
                w.u8(ISA)?;
                w.str8(name.as_str(), ISA_NAME_MAX)?;
            }
        }
        for bar in &self.bars {
            w.u8(bar.kind as u8)?;
            w.u64(bar.size)?;
        }
        w.bool(self.msix.is_some())?;
        if let Some(m) = &self.msix {
            if usize::from(m.bar) >= BARS {
                return Err(BAD_MESSAGE);
            }
            w.u8(m.bar)?;
            w.u32(m.offset)?;
            w.u16(m.entries)?;
        }
        w.bool(self.msi.is_some())?;
        if let Some(m) = &self.msi {
            w.u64(m.address)?;
            w.u32(m.data)?;
            w.u32(m.reserved)?;
        }
        w.u8(self.n_mmio)?;
        w.u8(self.n_irq)?;
        w.bool(self.has_dma)?;
        w.u8(self.n_io)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let bus = match r.u8()? {
            PCI => {
                let (bdf, vendor, device, class) = (r.u16()?, r.u16()?, r.u16()?, r.u32()?);
                let mut config = [0; PCI_CONFIG_DWORDS];
                for dword in &mut config {
                    *dword = r.u32()?;
                }
                Bus::Pci {
                    bdf,
                    vendor,
                    device,
                    class,
                    config,
                }
            }
            ISA => Bus::Isa {
                name: IsaName::new(r.str8(ISA_NAME_MAX)?).ok_or(BAD_MESSAGE)?,
            },
            _ => return Err(BAD_MESSAGE),
        };
        let mut bars = [Bar::default(); BARS];
        for bar in &mut bars {
            let kind = match r.u8()? {
                0 => BarKind::None,
                1 => BarKind::Mem32,
                2 => BarKind::Mem64,
                3 => BarKind::Io,
                _ => return Err(BAD_MESSAGE),
            };
            *bar = Bar {
                kind,
                size: r.u64()?,
            };
        }
        let msix = if r.bool()? {
            let m = Msix {
                bar: r.u8()?,
                offset: r.u32()?,
                entries: r.u16()?,
            };
            if usize::from(m.bar) >= BARS {
                return Err(BAD_MESSAGE);
            }
            Some(m)
        } else {
            None
        };
        let msi = if r.bool()? {
            Some(MsiInfo {
                address: r.u64()?,
                data: r.u32()?,
                reserved: r.u32()?,
            })
        } else {
            None
        };
        let info = DeviceInfo {
            bus,
            bars,
            msix,
            msi,
            n_mmio: r.u8()?,
            n_irq: r.u8()?,
            has_dma: r.bool()?,
            n_io: r.u8()?,
        };
        info.check()?;
        Ok(info)
    }
}

codec!(DeviceInfo);
