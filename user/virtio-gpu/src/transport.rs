//! Two split queues, one outstanding request. No client controls a descriptor.
//! The process-lifetime DMA object also owns the ring and command page pins.
use alloc::vec::Vec;
use core::sync::atomic::{Ordering, fence};
use sumi_proto::device::{BARS, BarKind, DeviceInfo};
use sumi_rt::driver::{DeviceHandles, Dma, Irq, Mmio, VirtioCommon};
use sumi_rt::{
    Error, Handle, MAP_WRITE, SIG_SIGNALED, clock_get, deadline_after, debug_format, vm,
    vmo_create, wait_one,
};
use sumi_virtio::{
    common,
    pci::{Caps, Region},
    queue::{Buf, PAGE, SplitQueue},
    status,
};

const SECOND: u64 = 1_000_000_000;
// Up to 4096x2160 in discontiguous 4 KiB pages, one entry per page.
const REQUEST_PAGES: usize = 34;
const PAGES: usize = 2 + REQUEST_PAGES + 1;
pub struct Transport<'a> {
    cfg: VirtioCommon<'a>,
    queues: [Queue<'a>; 2],
    irq: &'a Irq,
    pub dma: &'a Dma,
    config: (&'a Mmio, u64),
    base: u64,
    pages: Vec<u64>,
    seq: u64,
    log: Handle,
}
struct Queue<'a> {
    ring: SplitQueue<'a>,
    notify: &'a Mmio,
    offset: u64,
}

pub fn map(info: &DeviceInfo, handles: &DeviceHandles) -> Result<[Option<Mmio>; BARS], Error> {
    let mut bars: [Option<Mmio>; BARS] = Default::default();
    let mut it = handles.mmio.iter();
    for (i, b) in info.bars.iter().enumerate() {
        if matches!(b.kind, BarKind::Mem32 | BarKind::Mem64) {
            bars[i] = Some(Mmio::map(
                *it.next().ok_or(Error::Invalid)?,
                b.size
                    .checked_next_multiple_of(PAGE as u64)
                    .ok_or(Error::Invalid)?,
            )?);
        }
    }
    Ok(bars)
}

impl<'a> Transport<'a> {
    pub fn new(
        info: &DeviceInfo,
        handles: &'a DeviceHandles,
        caps: Caps,
        bars: &'a [Option<Mmio>; BARS],
        log: Handle,
    ) -> Result<Self, Error> {
        let [irq] = handles.irqs.as_slice() else {
            return Err(Error::Invalid);
        };
        let dma = handles.dma.as_ref().ok_or(Error::Invalid)?;
        let region = |r: Region, min: u32| -> Result<(&'a Mmio, u64), Error> {
            let i = usize::from(r.bar);
            let m = bars.get(i).and_then(Option::as_ref).ok_or(Error::Invalid)?;
            if r.length < min || !r.fits(info.bars[i].size) {
                return Err(Error::Invalid);
            }
            Ok((m, r.offset.into()))
        };
        let (bar, at) = region(caps.common, common::LEN)?;
        let cfg = VirtioCommon::new(bar, at).ok_or(Error::Invalid)?;
        let config = region(caps.device, 16)?;
        sumi_virtio::reset(&cfg, clock_get, deadline_after(SECOND)).map_err(|_| Error::TimedOut)?;
        let mut flags = status::ACKNOWLEDGE;
        cfg.write8(common::DEVICE_STATUS, flags)?;
        flags |= status::DRIVER;
        cfg.write8(common::DEVICE_STATUS, flags)?;
        cfg.write32(common::DEVICE_FEATURE_SELECT, 1)?;
        if cfg.read32(common::DEVICE_FEATURE)? & 1 == 0 {
            return Err(Error::Invalid);
        }
        // VERSION_1 only. In particular no VIRGL, blobs or context commands.
        for part in 0..=1 {
            cfg.write32(common::DRIVER_FEATURE_SELECT, part)?;
            cfg.write32(common::DRIVER_FEATURE, part)?;
        }
        flags |= status::FEATURES_OK;
        cfg.write8(common::DEVICE_STATUS, flags)?;
        if cfg.read8(common::DEVICE_STATUS)? & status::FEATURES_OK == 0 {
            return Err(Error::Invalid);
        }
        let msi = info.msi.ok_or(Error::Invalid)?;
        let (table, at) = region(
            Region {
                bar: caps.msix.table_bar,
                offset: caps.msix.table_offset,
                length: 16,
            },
            16,
        )?;
        table.write32(at + 12, 1)?;
        table.write32(at, msi.address as u32)?;
        table.write32(at + 4, (msi.address >> 32) as u32)?;
        table.write32(at + 8, msi.data)?;
        table.write32(at + 12, 0)?;
        cfg.write16(common::CONFIG_MSIX_VECTOR, u16::MAX)?;
        let size = (PAGES * PAGE) as u64;
        let vmo = vmo_create(size)?;
        let base = vm::map_anywhere(vmo, size, MAP_WRITE)?;
        let pages = dma.pin(vmo, size)?;
        if pages.len() != PAGES {
            return Err(Error::Invalid);
        }
        let (notify, _) = region(caps.notify, 2)?;
        // SAFETY: disjoint first two pages, mapped and pinned until process exit.
        let rings = unsafe { &mut *(base as *mut [[u8; PAGE]; 2]) };
        let [control, cursor] = rings;
        let make = |id: u16, mem: &'a mut [u8; PAGE]| -> Result<Queue<'a>, Error> {
            cfg.write16(common::QUEUE_SELECT, id)?;
            let n = cfg.read16(common::QUEUE_SIZE)?;
            if n == 0 || cfg.read16(common::QUEUE_ENABLE)? != 0 {
                return Err(Error::Invalid);
            }
            let ring = SplitQueue::new(n, mem, pages[id as usize]);
            cfg.write16(common::QUEUE_SIZE, ring.size())?;
            cfg.write64(common::QUEUE_DESC, ring.desc_phys())?;
            cfg.write64(common::QUEUE_DRIVER, ring.avail_phys())?;
            cfg.write64(common::QUEUE_DEVICE, ring.used_phys())?;
            cfg.write16(common::QUEUE_MSIX_VECTOR, 0)?;
            if cfg.read16(common::QUEUE_MSIX_VECTOR)? != 0 {
                return Err(Error::Invalid);
            }
            let offset = caps
                .notify_at(cfg.read16(common::QUEUE_NOTIFY_OFF)?)
                .ok_or(Error::Invalid)?;
            cfg.write16(common::QUEUE_ENABLE, 1)?;
            Ok(Queue {
                ring,
                notify,
                offset,
            })
        };
        let queues = [make(0, control)?, make(1, cursor)?];
        cfg.write8(common::DEVICE_STATUS, flags | status::DRIVER_OK)?;
        Ok(Self {
            cfg,
            irq,
            dma,
            base,
            pages,
            queues,
            config,
            seq: 0,
            log,
        })
    }
    pub fn display_changed(&self) -> Result<bool, Error> {
        let (bar, at) = self.config;
        if bar.read32(at)? & 1 == 0 {
            return Ok(false);
        }
        bar.write32(at + 4, 1)?;
        Ok(true)
    }
    pub fn reset(&self) -> Result<(), Error> {
        sumi_virtio::reset(&self.cfg, clock_get, deadline_after(SECOND))
            .map_err(|_| Error::TimedOut)
    }
    pub fn submit(&mut self, op: u32, body: &[u32]) -> Result<[u32; 12], Error> {
        let cursor = op >= 0x300;
        if body.len() > REQUEST_PAGES * PAGE / 4 - 6
            || self.cfg.read8(common::DEVICE_STATUS)? & 0xc0 != 0
        {
            return Err(Error::Invalid);
        }
        self.seq = self.seq.checked_add(1).ok_or(Error::Invalid)?;
        let id = self.seq;
        let header = [op, u32::from(!cursor), id as u32, (id >> 32) as u32, 0, 0];
        let request = (self.base as usize + 2 * PAGE) as *mut u32;
        let reply = (self.base as usize + (PAGES - 1) * PAGE) as *const u32;
        // SAFETY: these private, page-aligned command bytes are separate from
        // both queues and the response. No request is outstanding here.
        unsafe {
            request.copy_from_nonoverlapping(header.as_ptr(), 6);
            request
                .add(6)
                .copy_from_nonoverlapping(body.as_ptr(), body.len());
        }
        let mut chain = Vec::new();
        let mut left = (body.len() + 6) * 4;
        for &addr in &self.pages[2..PAGES - 1] {
            let len = left.min(PAGE);
            chain.push(Buf {
                addr,
                len: len as u32,
                write: false,
            });
            left -= len;
            if left == 0 {
                break;
            }
        }
        if !cursor {
            chain.push(Buf {
                addr: self.pages[PAGES - 1],
                len: PAGE as u32,
                write: true,
            });
        }
        let q = &mut self.queues[usize::from(cursor)];
        let head = q.ring.add(&chain).ok_or(Error::Invalid)?;
        q.ring.publish();
        fence(Ordering::SeqCst);
        q.notify.write16(q.offset, u16::from(cursor))?;
        let until = deadline_after(2 * SECOND);
        let len = loop {
            if let Some((done, len)) = q.ring.take_used() {
                if done != head {
                    return Err(Error::Invalid);
                }
                break len;
            }
            // A stream of unrelated interrupts must not extend a deadline.
            if clock_get() >= until {
                return Err(Error::TimedOut);
            }
            wait_one(self.irq.0, SIG_SIGNALED, until)?;
            self.irq.ack()?;
        };
        let mut out = [0u32; 12];
        if cursor {
            return Ok(out);
        }
        let (expected, minimum) = if op == 0x100 {
            (0x1101, 408)
        } else {
            (0x1100, 24)
        };
        if len < 24 || len > PAGE as u32 {
            return Err(Error::Invalid);
        }
        for (i, word) in out.iter_mut().take(len as usize / 4).enumerate() {
            // SAFETY: used-ring acquire returned this response to us.
            *word = unsafe { reply.add(i).read_volatile() };
        }
        if out[0] != expected || len < minimum || out[1] & 1 == 0 || out[2..4] != header[2..4] {
            let _ = debug_format(
                self.log,
                format_args!("command {op:#x} response {:#x} bytes {len}", out[0]),
            );
            return Err(Error::Invalid);
        }
        Ok(out)
    }
}
