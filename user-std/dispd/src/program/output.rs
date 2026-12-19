//! CPU-rendered display backends. Only this module knows the scanout
//! service. The kernel's exclusive claim stays alive on both paths.
use super::*;
#[cfg(feature = "desktop-tests")]
mod check;
mod link;
use dispd::scanout::{Event, Frame};
use link::Link;
use sumi_proto::scanout::pool::SLOTS;
use sumi_proto::{
    OK,
    scanout::{BGRX, CAP_MODE, Command, Mode, RGBX},
    screen::Rect,
};
use sumi_rt::{SIG_PEER_CLOSED, SIG_READABLE};

/// Only for shape changes. No pixel object crosses the desktop endpoint.
pub(super) fn cursor_pixels(shape: dispd::pointer::Shape) -> Option<Owned> {
    let mut image = [0; dispd::pointer::BYTES];
    shape.paint(&mut image);
    let pixels = Owned(vmo_create(image.len() as u64).ok()?);
    sumi_rt::vmo_write(pixels.0, 0, &image).ok()?;
    handle_duplicate(pixels.0, rights::READ | rights::WRITE | rights::TRANSFER)
        .ok()
        .map(Owned)
}

pub(super) enum Output {
    Linear {
        dirty: bool,
    },
    Virtio {
        mode: Mode,
        link: Box<Link>,
        pixels: Handle,
        linear: &'static mut [u32],
        channel: Option<Handle>,
        next: u64,
        refresh: u64,
        damage: Option<Rect>,
    },
}

fn exchange_owned(
    link: &mut Link,
    ch: Handle,
    cmd: Command,
    pixels: Handle,
) -> Result<Option<(u32, sumi_proto::Stamp)>, Error> {
    let (request, msg) = link.stream.setup(cmd).ok_or(Error::Invalid)?;
    // Transfer only read/write for DMA pinning, never duplication, mapping
    // or execution rights. Keep the writer's handle across driver restarts.
    let transfer = handle_duplicate(pixels, rights::READ | rights::WRITE | rights::TRANSFER)?;
    channel_write(ch, &msg, &[transfer]).inspect_err(|_| close(&[transfer]))?;
    wait_one(
        ch,
        SIG_READABLE | SIG_PEER_CLOSED,
        deadline_after(2 * SECOND),
    )?;
    let mut reply = [0; 20];
    let mut info = MsgInfo::default();
    channel_read(ch, &mut reply, &mut [], &mut info)?;
    let response = Header::decode(&reply).map_err(|_| Error::Invalid)?;
    if link.owner.is_some_and(|s| s != info.stamp) || info.stamp.pid == 0 || info.handles != 0 {
        return Err(Error::Invalid);
    }
    if response == request.reply(UNSUPPORTED) && info.bytes == 16 {
        return Ok(None);
    }
    if response != request {
        return Err(Error::Invalid);
    }
    if matches!(cmd, Command::Cursor { .. }) && info.bytes == 16 {
        return Ok(Some((0, info.stamp)));
    }
    if info.bytes != 20 {
        return Err(Error::Invalid);
    }
    let caps = u32::from_le_bytes(reply[16..].try_into().unwrap());
    if caps & CAP_MODE == 0 {
        return Err(Error::Invalid);
    }
    Ok(Some((caps, info.stamp)))
}

fn present(ch: Handle, rect: Rect) -> Result<(), Error> {
    send(ch, Command::Present(rect))
}
fn send(ch: Handle, cmd: Command) -> Result<(), Error> {
    let mut msg = cmd.encode().map_err(|_| Error::Invalid)?;
    let mut reply = [0; 16];
    let info = sumi_rt::call(
        ch,
        &mut msg,
        &[],
        &mut reply,
        &mut [],
        deadline_after(2 * SECOND),
    )?;
    let h = Header::decode(&reply).map_err(|_| Error::Invalid)?;
    if info.bytes != 16
        || h.status != OK
        || h != Header::decode(&msg).map_err(|_| Error::Invalid)?
    {
        return Err(Error::Invalid);
    }
    Ok(())
}

impl Output {
    pub fn start(
        log: Handle,
        view: Handle,
        info: &FramebufferInfo,
        linear: &'static mut [u32],
    ) -> Result<(Self, &'static mut [u32]), Error> {
        let (output, fb) = Self::open(log, view, info, linear)?;
        #[cfg(feature = "desktop-tests")]
        let mut output = output;
        #[cfg(feature = "desktop-tests")]
        if std::env::args().any(|a| a == "scanout-check") {
            check::run(log, view, info, fb, &mut output).inspect_err(|e| {
                let _ = debug_format(log, format_args!("scanout check failed {e:?}"));
            })?;
        }
        Ok((output, fb))
    }
    fn open(
        log: Handle,
        view: Handle,
        info: &FramebufferInfo,
        linear: &'static mut [u32],
    ) -> Result<(Self, &'static mut [u32]), Error> {
        if !std::env::args().any(|a| a == "virtio-gpu") {
            return Ok((Self::Linear { dirty: false }, linear));
        }
        let mode = Mode {
            width: info.width,
            height: info.height,
            stride: info.stride,
            format: match (info.red_shift, info.green_shift, info.blue_shift) {
                (16, 8, 0) => BGRX,
                (0, 8, 16) => RGBX,
                _ => return Err(Error::Invalid),
            },
        };
        let size = mode.bytes().map_err(|_| Error::Invalid)?;
        let pixels = vmo_create(size)?;
        let addr = vm::map_anywhere(pixels, size, MAP_WRITE)?;
        // SAFETY: private mapping of exactly stride * height words, retained
        // for the display lifetime. Only this thread writes it. The device
        // reads only while a private flight freezes all framebuffer writers.
        let fb = unsafe { std::slice::from_raw_parts_mut(addr as *mut u32, (size / 4) as usize) };
        let ch = open_device(log, view, "/dev/gpu0", "GPU").ok_or(Error::PeerClosed)?;
        let mut link = Box::<Link>::default();
        let caps = link.configure(ch, mode, pixels)?.ok_or(Error::Invalid)?;
        #[cfg(feature = "desktop-tests")]
        if let Some(fault) =
            std::env::args().find_map(|arg| sumi_proto::scanout::fault::Fault::named(&arg))
        {
            // Arm only on initial setup. A rebind must be free of faults.
            link.inject(ch, fault)?;
        }
        // The second output is a recovery surface, never a stale session.
        linear.fill(0);
        let _ = debug_format(
            log,
            format_args!(
                "virtio GPU bound {}x{} caps {caps:#x}",
                mode.width, mode.height
            ),
        );
        Ok((
            Self::Virtio {
                mode,
                link,
                pixels,
                linear,
                channel: Some(ch),
                refresh: 0,
                next: deadline_after(SECOND),
                damage: Some(mode.full()),
            },
            fb,
        ))
    }
    #[cfg(feature = "desktop-tests")]
    pub fn small(&self) -> bool {
        matches!(self, Self::Virtio{ link,.. } if link.small)
    }

    /// Exercise a real drained mode change with a different private backing.
    /// The console geometry is fixed at boot. Restore it before any protected draw.
    #[cfg(feature = "desktop-tests")]
    pub fn change_mode(&mut self, small: bool) -> Result<(), Error> {
        self.try_mode(small)?.then_some(()).ok_or(Error::Invalid)
    }
    #[cfg(feature = "desktop-tests")]
    pub fn try_mode(&mut self, small: bool) -> Result<bool, Error> {
        use sumi_proto::scanout::pool::Request;
        let Self::Virtio {
            channel: Some(ch),
            mode,
            link,
            damage,
            pixels,
            ..
        } = self
        else {
            return Err(Error::Invalid);
        };
        if link.stream.pending() || link.stream.visible().is_some() {
            return Err(Error::Invalid);
        }
        let target = if small {
            Mode {
                width: 640,
                height: 480,
                stride: 640,
                format: mode.format,
            }
        } else {
            *mode
        };
        let refusal = match link.control(*ch, Request::TestMode(target), &[])? {
            OK => false,
            UNSUPPORTED => true,
            _ => return Err(Error::Invalid),
        };
        // Reserve before retiring the old pool. A definite refusal keeps
        // the prior private mode and rebuilds its seat at a new generation.
        let candidate = if refusal {
            None
        } else if small {
            vmo_create(target.bytes().map_err(|_| Error::Invalid)?).ok()
        } else {
            Some(*pixels)
        };
        let configured = (|| {
            link.retire(*ch)?;
            let Some(v) = candidate else { return Ok(None) };
            link.configure(*ch, target, v)
        })();
        if small && let Some(v) = candidate {
            close(&[v]);
        }
        if configured?.is_none() {
            return Ok(false);
        }
        link.small = small;
        *damage = (!small).then_some(mode.full());
        Ok(true)
    }

    pub fn install(&mut self, port: Handle) {
        if let Self::Virtio { link, .. } = self {
            link.port = Some(port);
        }
    }
    pub fn busy(&self) -> bool {
        matches!(self,Self::Virtio{link,..} if link.stream.pending() || link.reset_needed)
    }
    pub fn loss_pending(&self) -> bool {
        matches!(self, Self::Virtio { link, .. } if link.reset_needed)
    }
    pub fn private_busy(&self) -> bool {
        matches!(self,Self::Virtio{link,..} if link.stream.private() || link.reset_needed)
    }
    pub fn safe(&self) -> bool {
        match self {
            Self::Linear { .. } => true,
            Self::Virtio { link, channel, .. } => channel.is_some() && !link.failed,
        }
    }
    pub fn lost(&mut self, log: Handle, e: Error) {
        if let Self::Virtio {
            link,
            channel,
            damage,
            mode,
            next,
            ..
        } = self
        {
            if let Some(ch) = channel.take() {
                close(&[ch]);
            }
            *damage = Some(mode.full());
            *next = deadline_after(SECOND);
            **link = Link {
                port: link.port,
                failed: true,
                reset_needed: true,
                ..Link::default()
            };
            let _ = debug_format(
                log,
                format_args!("GPU present failed {e:?}, using boot display"),
            );
        }
    }
    /// During an outage the display loop writes only to the independently
    /// claimed boot head. Never write into a potentially pinned old image.
    pub fn take_loss(&mut self, fb: &mut &'static mut [u32]) -> bool {
        if let Self::Virtio { link, linear, .. } = self
            && std::mem::take(&mut link.reset_needed)
        {
            std::mem::swap(fb, linear);
            fb.fill(0);
            return true;
        }
        false
    }
    /// The GPU serializes ownership. A fresh SetMode cannot succeed
    /// until previous access was retired or the device reset.
    pub fn take_return(&mut self, fb: &mut &'static mut [u32]) -> bool {
        if let Self::Virtio { link, linear, .. } = self
            && std::mem::take(&mut link.returning)
        {
            std::mem::swap(fb, linear);
            linear.fill(0);
            fb.fill(0);
            return true;
        }
        false
    }
    pub fn capable(&self) -> bool {
        matches!(self,Self::Virtio{link,channel:Some(_),..} if link.capable())
    }
    pub fn pointer_capable(&self) -> bool {
        matches!(self,Self::Virtio{link,channel:Some(_),..} if link.cursor() && !link.failed)
    }
    pub fn needs_fence(&self, live: Option<(u64, u64)>) -> bool {
        matches!(self, Self::Virtio {link,..} if link.stream.barrier_needed(live).is_some())
    }
    pub fn pointer(
        &mut self,
        generation: u64,
        epoch: u64,
        command: Command,
        pixels: Option<Owned>,
    ) -> Result<(), Error> {
        let Self::Virtio {
            link,
            channel: Some(ch),
            ..
        } = self
        else {
            return Err(Error::Invalid);
        };
        link.pointer(*ch, generation, epoch, command, pixels)
    }
    pub fn import(
        &mut self,
        seat_id: u64,
        size: (u32, u32),
        vm: [Handle; SLOTS],
        log: Handle,
    ) -> Result<bool, Error> {
        let Self::Virtio {
            channel: Some(ch),
            mode,
            link,
            ..
        } = self
        else {
            return Ok(false);
        };
        let tight = Mode {
            width: size.0,
            height: size.1,
            stride: size.0,
            format: mode.format,
        };
        let importing = link.imported != Some(seat_id);
        if !link.import(*ch, tight, seat_id, vm)? {
            return Ok(false);
        }
        if importing {
            let _ = debug_format(
                log,
                format_args!(
                    "GPU imported generation={} {}x{} slots=2",
                    seat_id, size.0, size.1
                ),
            );
        }
        Ok(true)
    }
    pub fn submit(
        &mut self,
        f: Frame,
        size: (u32, u32),
        vm: [Handle; SLOTS],
        r: dispd::scanout::DirectDamage,
        movement: Option<Command>,
        log: Handle,
    ) -> Result<bool, Error> {
        // A combined post must already own the current selection.
        if movement.is_none() && !self.import(f.generation, size, vm, log)? {
            return Ok(false);
        }
        let Self::Virtio {
            link,
            channel: Some(ch),
            damage,
            ..
        } = self
        else {
            return Err(Error::Invalid);
        };
        if !link.submit(*ch, f, r, movement)? {
            return Ok(false);
        }
        // A direct first frame reconstructs every pixel. Pending private
        // clears from the switch must not replace that frame on the next turn.
        *damage = None;
        Ok(true)
    }
    pub fn advance(
        &mut self,
        live: Option<(u64, u64)>,
        notified: bool,
    ) -> Result<Option<Event>, Error> {
        let Self::Virtio {
            channel: Some(ch),
            link,
            ..
        } = self
        else {
            return Ok(None);
        };
        link.fence(*ch, live)?;
        let event = link.poll(*ch, notified)?;
        if let Some(Event::Retired(dispd::scanout::Reader::Private, true)) = event {
            link.failed = false;
        }
        Ok(event)
    }
    pub fn release_pool(&mut self, seat_id: Option<u64>) -> Result<(), Error> {
        if let Self::Virtio {
            link,
            channel: Some(ch),
            ..
        } = self
            && link.imported != seat_id
            && link.imported.is_some()
            && !link.stream.pending()
        {
            link.retire(*ch)?;
        }
        Ok(())
    }
    /// Did another writer touch the image since the last flush? Direct
    /// scanout only needs a dirty bit, buffered scanout has a rectangle.
    pub fn needs_restore(&self) -> bool {
        match self {
            Self::Linear { dirty } => *dirty,
            Self::Virtio { damage, .. } => damage.is_some(),
        }
    }

    pub fn full(&mut self) {
        match self {
            Self::Linear { dirty } => *dirty = true,
            Self::Virtio { mode, damage, .. } => *damage = Some(mode.full()),
        }
    }
    pub fn damage(&mut self, r: Rect) {
        let Self::Virtio { mode, damage, .. } = self else {
            self.full();
            return;
        };
        if !mode.contains(r) {
            return;
        }
        *damage = Some(if let Some(prev) = *damage {
            let x = r.x.min(prev.x);
            let y = r.y.min(prev.y);
            Rect {
                x,
                y,
                w: (r.x + r.w).max(prev.x + prev.w) - x,
                h: (r.y + r.h).max(prev.y + prev.h) - y,
            }
        } else {
            r
        });
    }
    // A seat submission must reach scanout before SeatShown. Only ordinary
    // console updates may wait for a later event-loop turn.
    pub fn finish_frame(&mut self, log: Handle, view: Handle, fb: &[u32]) {
        if let Self::Virtio { refresh, .. } = self {
            *refresh = 0;
            self.flush(log, view, fb);
        }
    }

    pub fn flush(&mut self, log: Handle, view: Handle, fb: &[u32]) -> u64 {
        let Self::Virtio {
            mode,
            link,
            pixels,
            linear,
            channel,
            next,
            refresh,
            damage,
        } = self
        else {
            if let Self::Linear { dirty } = self {
                *dirty = false;
            }
            return WAIT_FOREVER;
        };
        if link.reset_needed {
            return 0;
        }
        if let Some(at) = link.stream.deadline() {
            return at;
        }
        let now = clock_get();
        if now >= *next {
            *next = now.saturating_add(SECOND);
            if channel.is_none() {
                let node = "/dev/gpu0";
                #[cfg(feature = "desktop-tests")]
                let node = if std::env::args().any(|a| a == "no-rebind") {
                    let _ = debug_write(log, "testing unavailable GPU node");
                    "/dev/test-no-gpu"
                } else {
                    node
                };
                if let Ok((ch, _)) = ns::open(view, node, 0, deadline_after(REOPEN_NS)) {
                    let mut replacement = Link {
                        port: link.port,
                        failed: true,
                        ..Link::default()
                    };
                    if matches!(replacement.configure(ch, *mode, *pixels), Ok(Some(_))) {
                        #[cfg(feature = "desktop-tests")]
                        if std::env::args().any(|a| a == "exhaust-restarts")
                            && replacement
                                .inject(ch, sumi_proto::scanout::fault::Fault::Transfer)
                                .is_err()
                        {
                            close(&[ch]);
                            return *next;
                        }
                        **link = replacement;
                        *channel = Some(ch);
                        *damage = Some(mode.full());
                        let _ = debug_write(log, "GPU reopened, restoring scanout");
                        if link.port.is_some() {
                            link.returning = true;
                            return 0;
                        }
                        linear.fill(0);
                    } else {
                        close(&[ch]);
                    }
                }
            } else if channel.is_some_and(|ch| wait_one(ch, SIG_PEER_CLOSED, 0).is_ok()) {
                self.lost(log, Error::PeerClosed);
                return 0;
            }
        }
        if channel.is_none() && link.port.is_some() {
            // The mapping used by CPU writers is already the boot head.
            *damage = None;
            return *next;
        }
        if link.stream.visible().is_some() {
            return *next;
        }
        #[cfg(feature = "desktop-tests")]
        if link.small {
            return *next;
        }
        // Batch tiny repeated console damage (e.g. a blinking cell). Large
        // changes, including every protected screen, bypass this deadline.
        if now < *refresh && damage.is_some_and(|r| u64::from(r.w) * u64::from(r.h) < 4096) {
            return (*next).min(*refresh);
        }
        let Some(mut r) = damage.take() else {
            return *next;
        };
        *refresh = now.saturating_add(16 * MS);
        if let Some(ch) = *channel {
            if link.port.is_some() {
                match link.private(ch, r) {
                    Ok(()) => return link.stream.deadline().unwrap_or(*next),
                    Err(e) => {
                        self.lost(log, e);
                        return 0;
                    }
                }
            }
            // The isolated boot probe runs before the display port exists.
            match present(ch, r) {
                Ok(()) => return *next,
                Err(e) => {
                    close(&[ch]);
                    *channel = None;
                    r = mode.full();
                    let _ = debug_format(
                        log,
                        format_args!("GPU present failed {e:?}, using boot display"),
                    );
                }
            }
        }
        // Keep the CPU image across loss and reconnect. Never loan MMIO.
        let pitch = mode.stride as usize;
        for row in r.y..r.y + r.h {
            let start = row as usize * pitch + r.x as usize;
            let range = start..start + r.w as usize;
            linear[range.clone()].copy_from_slice(&fb[range]);
        }
        *next
    }
}
