//! One independent request per queue. Only the driver controls descriptors.
//! A transfer retains its backing through the dependent flush. Mode set,
//! cursor upload and teardown are serialized with both queues idle.
//! The process-lifetime DMA object also owns the ring and command page pins.
use alloc::vec::Vec;
use core::sync::atomic::{Ordering, fence};
use sumi_graphics::timeline::{Point, Timeline};
use sumi_proto::device::{BARS, BarKind, DeviceInfo};
use sumi_rt::driver::{DeviceHandles, Dma, Irq, Mmio, VirtioCommon};
use sumi_rt::{
    Error, Handle, MAP_WRITE, SIG_SIGNALED, clock_get, deadline_after, debug_format, vm,
    vmo_create, wait_one,
};
use sumi_virtio::gpu::{self, Command, Request, Requests};
use sumi_virtio::{
    common,
    pci::{Caps, Region},
    queue::{Buf, PAGE, SplitQueue},
    status,
};

const SECOND: u64 = 1_000_000_000;
const CONTROL_PAGE: usize = 2;
const REPLY_PAGE: usize = CONTROL_PAGE + gpu::CONTROL_PAGES;
const CURSOR_PAGE: usize = REPLY_PAGE + 1;
const PAGES: usize = CURSOR_PAGE + 1;
pub const IRQ_KEY: u64 = 1;
pub const COMMAND_TIMEOUT: u64 = 2 * SECOND;
pub struct Transport<'a> {
    cfg: VirtioCommon<'a>,
    queues: [Queue<'a>; 2],
    irq: &'a Irq,
    pub dma: &'a Dma,
    config: (&'a Mmio, u64),
    base: u64,
    pages: Vec<u64>,
    generation: u64,
    timeline: Timeline,
    requests: Requests,
    #[cfg(feature = "desktop-tests")]
    pub injection: super::Injection,
    setup_deadline: Option<u64>,
    pub kicks: u64,
    pub interrupts: u64,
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
        // Each reset terminates the driver. New processes get fresh DMA
        // pages and a new namespace for fences, even after rapid rebinds.
        let mut seed = [0; 8];
        sumi_rt::random_get(&mut seed)?;
        let generation = u64::from_le_bytes(seed).max(1);
        Ok(Self {
            cfg,
            irq,
            dma,
            base,
            pages,
            queues,
            config,
            generation,
            timeline: Timeline::new(generation).map_err(|_| Error::Invalid)?,
            requests: Requests::default(),
            #[cfg(feature = "desktop-tests")]
            injection: super::Injection::Idle,
            setup_deadline: None,
            kicks: 0,
            interrupts: 0,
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
    pub fn arm(&self, port: Handle) -> Result<(), Error> {
        self.irq.arm(port, IRQ_KEY)
    }

    pub fn acknowledge(&mut self) -> Result<(), Error> {
        self.interrupts = self.interrupts.saturating_add(1);
        self.irq.ack().map(|_| ())
    }

    pub fn control_size(&self) -> u16 {
        self.queues[gpu::CONTROL].ring.size()
    }

    pub fn deadline(&self) -> Option<u64> {
        self.requests.deadline()
    }

    pub fn drain_deadline(&mut self) -> u64 {
        self.requests
            .drain_deadline()
            .unwrap_or_else(|| deadline_after(COMMAND_TIMEOUT))
    }

    pub fn next_wake(&self) -> Result<Option<u64>, Error> {
        self.requests
            .next_wake(clock_get())
            .map_err(|_| Error::TimedOut)
    }

    fn healthy(&self) -> Result<(), Error> {
        if self.cfg.read8(common::DEVICE_STATUS)? & (0xc0 | status::DRIVER_OK) != status::DRIVER_OK
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }

    /// Publish once. No reference into this request survives publication.
    /// Any failure after publication requires reset, including notify errors.
    pub fn start(&mut self, op: u32, body: &[u32], deadline: u64) -> Result<(), Error> {
        let command = Command::new(op, body).map_err(|_| Error::Invalid)?;
        self.healthy()?;
        if clock_get() >= deadline {
            return Err(Error::TimedOut);
        }
        let q = &mut self.queues[command.queue];
        if !self.requests.available(command, q.ring.size()) {
            return Err(Error::Invalid);
        }
        let point = self.timeline.issue().map_err(|_| Error::Invalid)?;
        let header = command.header(point.value);
        let control = command.queue == gpu::CONTROL;
        let page = if control { CONTROL_PAGE } else { CURSOR_PAGE };
        let request = (self.base as usize + page * PAGE) as *mut u32;
        // SAFETY: Command::new checked the exact word count and page limit.
        // This queue is idle. Both command ranges, the reply page and the
        // two split rings are disjoint, aligned and pinned until reset.
        unsafe {
            request.copy_from_nonoverlapping(header.as_ptr(), header.len());
            request
                .add(header.len())
                .copy_from_nonoverlapping(body.as_ptr(), body.len());
        }
        // Fixed storage also covers the worst-case fragmented mode attach.
        let mut chain = [Buf {
            addr: 0,
            len: 0,
            write: false,
        }; gpu::CONTROL_PAGES + 1];
        let mut left = command.bytes;
        for (i, buf) in chain.iter_mut().take(left.div_ceil(PAGE)).enumerate() {
            let len = left.min(PAGE);
            *buf = Buf {
                addr: self.pages[page + i],
                len: len as u32,
                write: false,
            };
            left -= len;
        }
        if control {
            chain[command.descriptors() - 1] = Buf {
                addr: self.pages[REPLY_PAGE],
                len: PAGE as u32,
                write: true,
            };
        }
        let head = q
            .ring
            .add(&chain[..command.descriptors()])
            .ok_or(Error::Invalid)?;
        self.requests
            .insert(Request {
                command,
                head,
                generation: point.generation,
                fence: point.value,
                deadline,
            })
            .map_err(|_| Error::Invalid)?;
        q.ring.publish();
        fence(Ordering::SeqCst);
        self.kicks = self.kicks.saturating_add(1);
        q.notify.write16(q.offset, command.queue as u16)
    }

    pub fn poll(&mut self, queue: usize) -> Result<Option<(Request, [u32; 12])>, Error> {
        #[cfg(feature = "desktop-tests")]
        if queue == gpu::CONTROL && self.injection.withhold() {
            return Ok(None);
        }
        let ring = &mut self.queues[queue].ring;
        let Some((head, len)) = ring.take_used_checked().map_err(|_| Error::Invalid)? else {
            return Ok(None);
        };
        // One chain per queue. Reject a second used entry before the head
        // can be recycled, including on the unfenced cursor queue.
        if ring
            .take_used_checked()
            .map_err(|_| Error::Invalid)?
            .is_some()
        {
            return Err(Error::Invalid);
        }
        self.healthy()?;
        let mut out = [0u32; 12];
        if queue == gpu::CONTROL {
            let reply = (self.base as usize + REPLY_PAGE * PAGE) as *const u32;
            for (i, word) in out.iter_mut().take(len as usize / 4).enumerate() {
                // SAFETY: acquire of the only outstanding control chain
                // returned its dedicated response page. Read <= 12 words.
                *word = unsafe { reply.add(i).read_volatile() };
            }
            #[cfg(feature = "desktop-tests")]
            self.injection.response(self.log, &mut out);
        }
        let request = self.requests.complete(queue, self.generation, head, len, &out)
            .map_err(|_| {
                let _ = debug_format(self.log, format_args!("invalid GPU completion queue {queue} head {head} response {:#x} bytes {len}", out[0]));
                Error::Invalid
            })?;
        self.timeline
            .complete(Point {
                generation: request.generation,
                value: request.fence,
            })
            .map_err(|_| Error::Invalid)?;
        #[cfg(feature = "desktop-tests")]
        if queue == gpu::CONTROL {
            self.injection.completed(self.log);
        }
        Ok(Some((request, out)))
    }

    /// Begin an IPC transaction or disconnected teardown. All synchronous
    /// commands within it share the deadline of the first command.
    pub fn begin_setup(&mut self) {
        self.setup_deadline = None;
    }

    /// Cold path only. Setup and teardown require exclusive access to both
    /// queues. A normal present and visible cursor movement never wait here.
    pub fn submit(&mut self, op: u32, body: &[u32]) -> Result<[u32; 12], Error> {
        if self.deadline().is_some() {
            return Err(Error::Invalid);
        }
        let until = *self
            .setup_deadline
            .get_or_insert_with(|| deadline_after(COMMAND_TIMEOUT));
        self.start(op, body, until)?;
        loop {
            for queue in [gpu::CONTROL, gpu::CURSOR] {
                if let Some((request, reply)) = self.poll(queue)? {
                    if clock_get() >= until {
                        return Err(Error::TimedOut);
                    }
                    if request.command.op != op {
                        return Err(Error::Invalid);
                    }
                    return Ok(reply);
                }
            }
            let wake = self.next_wake()?.ok_or(Error::Invalid)?;
            match wait_one(self.irq.0, SIG_SIGNALED, wake) {
                Ok(_) => self.acknowledge()?,
                Err(Error::TimedOut) if clock_get() < until => {}
                Err(e) => return Err(e),
            }
        }
    }
}
