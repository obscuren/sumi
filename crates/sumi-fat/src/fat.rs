//! The file allocation table: a bounded cache of FAT sectors, written to every copy together.

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

use crate::bpb::Geometry;
use crate::{Device, Error};

/// The 28 bits of an entry that are a cluster number; the top 4 are reserved and kept.
pub(crate) const MASK: u32 = 0x0FFF_FFFF;
/// The end-of-chain marker this writer stores.
pub(crate) const EOC: u32 = 0x0FFF_FFFF;
/// Entries from here up end a chain.
pub(crate) const EOC_MIN: u32 = 0x0FFF_FFF8;
/// A bad cluster.
pub(crate) const BAD: u32 = 0x0FFF_FFF7;
/// In entry 1: set when the volume was closed cleanly.
pub(crate) const CLEAN: u32 = 0x0800_0000;
/// In entry 1: set when no disk error was seen.
pub(crate) const NO_HARD_ERROR: u32 = 0x0400_0000;

/// Sectors kept at most; past this the cache is written out and emptied.
const CAP: usize = 256;
/// Changed sectors kept at most before they are written out.
const DIRTY_CAP: usize = 64;

struct Sector {
    data: Vec<u8>,
    dirty: bool,
}

/// FAT sectors read so far, the first copy's contents; changes go to every copy on commit.
#[derive(Default)]
pub(crate) struct Fat {
    map: BTreeMap<u32, Sector>,
    dirty: usize,
}

impl Fat {
    fn locate(g: &Geometry, c: u32) -> (u32, usize) {
        let per = g.entries_per_sector();
        (c / per, (c % per) as usize * 4)
    }

    fn load<D: Device>(
        &mut self,
        dev: &mut D,
        g: &Geometry,
        sector: u32,
    ) -> Result<&mut Sector, Error> {
        if !self.map.contains_key(&sector) {
            if self.map.len() >= CAP {
                self.commit(dev, g)?;
                self.map.clear();
            }
            let mut data = vec![0u8; g.bps as usize];
            dev.read(g.fat_offset(0, sector), &mut data)?;
            self.map.insert(sector, Sector { data, dirty: false });
        }
        self.map
            .get_mut(&sector)
            .ok_or(Error::Corrupt("FAT cache lost a sector"))
    }

    /// The whole 32-bit entry of cluster `c`.
    pub fn raw<D: Device>(&mut self, dev: &mut D, g: &Geometry, c: u32) -> Result<u32, Error> {
        let (sector, off) = Self::locate(g, c);
        let s = self.load(dev, g, sector)?;
        Ok(crate::le::u32(&s.data, off))
    }

    /// The 28-bit value of cluster `c`'s entry.
    pub fn get<D: Device>(&mut self, dev: &mut D, g: &Geometry, c: u32) -> Result<u32, Error> {
        Ok(self.raw(dev, g, c)? & MASK)
    }

    /// Sets the whole 32-bit entry of cluster `c` (for entry 1's flags).
    pub fn set_raw<D: Device>(
        &mut self,
        dev: &mut D,
        g: &Geometry,
        c: u32,
        v: u32,
    ) -> Result<(), Error> {
        let (sector, off) = Self::locate(g, c);
        let s = self.load(dev, g, sector)?;
        crate::le::put32(&mut s.data, off, v);
        if !s.dirty {
            s.dirty = true;
            self.dirty += 1;
        }
        if self.dirty >= DIRTY_CAP {
            self.commit(dev, g)?;
        }
        Ok(())
    }

    /// Sets the 28-bit value of cluster `c`'s entry, keeping its top 4 bits.
    pub fn set<D: Device>(
        &mut self,
        dev: &mut D,
        g: &Geometry,
        c: u32,
        v: u32,
    ) -> Result<(), Error> {
        let old = self.raw(dev, g, c)?;
        self.set_raw(dev, g, c, (old & !MASK) | (v & MASK))
    }

    /// Writes every changed sector to every FAT copy, the first copy first. The device is
    /// flushed before, so whatever was written earlier (cluster contents) is durable before the
    /// chain that reaches it.
    pub fn commit<D: Device>(&mut self, dev: &mut D, g: &Geometry) -> Result<(), Error> {
        if self.dirty == 0 {
            return Ok(());
        }
        dev.flush()?;
        for copy in 0..g.fats {
            for (&sector, s) in self.map.iter() {
                if s.dirty {
                    dev.write(g.fat_offset(copy, sector), &s.data)?;
                }
            }
        }
        for s in self.map.values_mut() {
            s.dirty = false;
        }
        self.dirty = 0;
        Ok(())
    }
}
