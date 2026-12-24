//! One modern virtio-input PCI function per driver process. The device
//! manager supplies isolated BAR, interrupt and DMA handles.
#![no_std]
#![no_main]
use sumi_input::{Keys, Mouse};
use sumi_proto::device::{BARS, BarKind, Bus};
use sumi_rt::driver::{
    InputServer, Mmio, VirtioCommon, holds_no_namespace, raise_priority, take_device,
};
use sumi_rt::{
    Error, MAP_WRITE, WAIT_FOREVER, bootstrap, clock_get, deadline_after, debug_format,
    debug_write, lifecycle, port_create, port_wait, vm, vmo_create,
};
use sumi_virtio::{
    common,
    pci::{Caps, Region},
    queue::{Buf, PAGE, SplitQueue},
    status,
};
const IRQ: u64 = 1;
const STOP: u64 = 1 << 61;
const EVENTS: u16 = 64;

/// Linux key codes through F10 share set-1 make codes. Extended keys
/// occupy a separate range and need the HID usage directly.
fn usage(code: u16) -> Option<u16> {
    Some(match code {
        1..=83 | 86..=88 => sumi_ps2::KeyDecoder::new().feed(code as u8)?.0,
        96 => 88,
        97 => 228,
        98 => 84,
        99 => 70,
        100 => 230,
        102 => 74,
        103 => 82,
        104 => 75,
        105 => 80,
        106 => 79,
        107 => 77,
        108 => 81,
        109 => 78,
        110 => 73,
        111 => 76,
        119 => 72,
        125 => 227,
        126 => 231,
        127 => 101,
        _ => return None,
    })
}

struct Input {
    mouse: bool,
    keys: Keys,
    pointer: Mouse,
    delta: [i32; 3],
}

impl Input {
    fn event(&mut self, raw: u64, server: &mut InputServer) {
        let kind = raw as u16;
        let code = (raw >> 16) as u16;
        let value = (raw >> 32) as i32;
        let now = clock_get();
        match (kind, code) {
            (1, _) if self.mouse => {
                if let Some(event) = self.pointer.virtio_button(code, value != 0, now) {
                    server.push(0, event);
                }
            }
            (1, _) if !self.mouse => {
                if let Some(key) = usage(code) {
                    server.push(0, self.keys.event(key, value != 0, now));
                }
            }
            (2, _) if self.mouse => {
                if let Some((axis, value)) = Mouse::virtio_axis(code, value) {
                    self.delta[axis] = self.delta[axis].saturating_add(value);
                }
            }
            (0, 0) if self.mouse => {
                for e in self.pointer.motion(core::mem::take(&mut self.delta), now) {
                    server.push(0, e)
                }
            }
            _ => {}
        }
    }
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return 1;
    };
    if !holds_no_namespace(&mut boot) {
        return 1;
    }
    let Some(outgoing) = boot.take("outgoing") else {
        return 1;
    };
    let Ok((info, handles)) = take_device(&mut boot) else {
        return 1;
    };
    let result = (|| -> Result<(), Error> {
        let Bus::Pci {
            vendor: 0x1af4,
            device: 0x1052,
            bdf,
            config,
            ..
        } = info.bus
        else {
            return Err(Error::Invalid);
        };
        let [irq] = handles.irqs.as_slice() else {
            return Err(Error::Invalid);
        };
        let dma = handles.dma.ok_or(Error::Invalid)?;
        let caps = Caps::parse(|o| config[usize::from(o / 4)]).map_err(|_| Error::Invalid)?;
        let mut bars: [Option<Mmio>; BARS] = Default::default();
        let mut objects = handles.mmio.into_iter();
        for (i, b) in info.bars.iter().enumerate() {
            if matches!(b.kind, BarKind::Mem32 | BarKind::Mem64) {
                bars[i] = Some(Mmio::map(
                    objects.next().ok_or(Error::Invalid)?,
                    b.size
                        .checked_next_multiple_of(PAGE as u64)
                        .ok_or(Error::Invalid)?,
                )?);
            }
        }
        let region = |r: Region, min: u32| -> Result<(&Mmio, u64), Error> {
            let i = usize::from(r.bar);
            let m = bars.get(i).and_then(Option::as_ref).ok_or(Error::Invalid)?;
            if r.length < min || !r.fits(info.bars[i].size) {
                return Err(Error::Invalid);
            }
            Ok((m, u64::from(r.offset)))
        };
        let (bar, at) = region(caps.common, common::LEN)?;
        let common = VirtioCommon::new(bar, at).ok_or(Error::Invalid)?;
        let (isr, isr_at) = region(caps.isr, 1)?;
        let (dev, at) = region(caps.device, 9)?;
        sumi_virtio::reset(&common, clock_get, deadline_after(1_000_000_000))
            .map_err(|_| Error::TimedOut)?;
        let mut state = status::ACKNOWLEDGE;
        common.write8(common::DEVICE_STATUS, state)?;
        state |= status::DRIVER;
        common.write8(common::DEVICE_STATUS, state)?;
        common.write32(common::DEVICE_FEATURE_SELECT, 1)?;
        if common.read32(common::DEVICE_FEATURE)? & 1 == 0 {
            return Err(Error::Invalid);
        }
        for part in 0..=1 {
            common.write32(common::DRIVER_FEATURE_SELECT, part)?;
            common.write32(common::DRIVER_FEATURE, part)?;
        }
        state |= status::FEATURES_OK;
        common.write8(common::DEVICE_STATUS, state)?;
        if common.read8(common::DEVICE_STATUS)? & status::FEATURES_OK == 0 {
            return Err(Error::Invalid);
        }
        // VIRTIO_INPUT_CFG_EV_BITS for EV_REL. A relative pointer offers X and Y.
        dev.write8(at, 0x11)?;
        dev.write8(at + 1, 2)?;
        let mouse = dev.read8(at + 2)? > 0 && dev.read8(at + 8)? & 3 == 3;
        // The two virt devices have the same PCI identity. Check the
        // offered event type against the role assigned by drivers.conf.
        if !matches!((bdf, mouse), (0x20, false) | (0x28, true)) {
            return Err(Error::Invalid);
        }
        let mut input = Input {
            mouse,
            keys: Keys::new(),
            pointer: Mouse::new(),
            delta: [0; 3],
        };
        let size = 2 * PAGE as u64;
        let vmo = vmo_create(size)?;
        let base = vm::map_anywhere(vmo, size, MAP_WRITE)?;
        let pages = dma.pin(vmo, size)?;
        let [ring, events] = pages[..] else {
            return Err(Error::Invalid);
        };
        common.write16(common::QUEUE_SELECT, 0)?;
        let offered = common.read16(common::QUEUE_SIZE)?;
        if offered == 0 {
            return Err(Error::Invalid);
        }
        // SAFETY: this new two-page mapping stays pinned until process exit.
        // SplitQueue exclusively owns page one. DMA writes eight-byte
        // records in page two, read only after acquiring a used descriptor.
        let page = unsafe { &mut *(base as *mut [u8; PAGE]) };
        let data = (base + PAGE as u64) as *const u64;
        let mut q = SplitQueue::new(offered.min(EVENTS), page, ring);
        common.write16(common::QUEUE_SIZE, q.size())?;
        common.write64(common::QUEUE_DESC, q.desc_phys())?;
        common.write64(common::QUEUE_DRIVER, q.avail_phys())?;
        common.write64(common::QUEUE_DEVICE, q.used_phys())?;
        if let Some(msi) = info.msi {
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
            common.write16(common::QUEUE_MSIX_VECTOR, 0)?;
            if common.read16(common::QUEUE_MSIX_VECTOR)? != 0 {
                return Err(Error::Invalid);
            }
            common.write16(common::CONFIG_MSIX_VECTOR, u16::MAX)?;
        }
        let (notify, _) = region(caps.notify, 2)?;
        let off = caps
            .notify_at(common.read16(common::QUEUE_NOTIFY_OFF)?)
            .ok_or(Error::Invalid)?;
        let buffer = |i: u16| Buf {
            addr: events + u64::from(i) * 8,
            len: 8,
            write: true,
        };
        let mut slots = [0; EVENTS as usize];
        for i in 0..q.size() {
            let head = q.add(&[buffer(i)]).ok_or(Error::Invalid)?;
            slots[head as usize] = i;
        }
        q.publish();
        common.write16(common::QUEUE_ENABLE, 1)?;
        common.write8(common::DEVICE_STATUS, state | status::DRIVER_OK)?;
        notify.write16(off, 0)?;
        let port = port_create()?;
        let mut server = InputServer::new(
            port,
            outgoing,
            if mouse { &["mouse"] } else { &["kbd"] },
            log,
        )?;
        let _ = raise_priority();
        irq.arm(port, IRQ)?;
        let own = lifecycle::take();
        if let Some(h) = own {
            lifecycle::watch(h, port, STOP)?
        }
        let _ = debug_write(
            log,
            if mouse {
                "relative pointer ready"
            } else {
                "keyboard ready"
            },
        );
        loop {
            let deadline = server.retry_at().unwrap_or(WAIT_FOREVER);
            if deadline != WAIT_FOREVER && clock_get() >= deadline {
                server.flush();
                continue;
            }
            let packet = match port_wait(port, deadline) {
                Err(Error::TimedOut) => continue,
                p => p?,
            };
            match packet.key {
                IRQ => {
                    if info.msi.is_none() {
                        isr.read8(isr_at)?;
                    }
                    irq.ack()?;
                    while let Some((id, len)) = q.take_used() {
                        let i = slots[id as usize];
                        if len == 8 {
                            // SAFETY: slot was returned by the device and is
                            // within page two. It has not been requeued yet.
                            input.event(
                                unsafe { data.add(i as usize).read_volatile() },
                                &mut server,
                            );
                        }
                        let head = q.add(&[buffer(i)]).ok_or(Error::Invalid)?;
                        slots[head as usize] = i;
                    }
                    q.publish();
                    notify.write16(off, 0)?;
                    server.flush();
                    irq.arm(port, IRQ)?;
                }
                STOP => {
                    if let Some(h) = own {
                        if lifecycle::read_stop(h).is_some() {
                            common.write8(common::DEVICE_STATUS, 0)?;
                            return Ok(());
                        }
                        lifecycle::watch(h, port, STOP)?;
                    }
                }
                key if server.owns(key) => server.dispatch(&packet),
                _ => {}
            }
        }
    })();
    if let Err(e) = result {
        let _ = debug_format(log, format_args!("virtio input failed: {e:?}"));
        1
    } else {
        0
    }
}
