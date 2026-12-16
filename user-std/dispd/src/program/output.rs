//! CPU-rendered display backends. Only this module knows the scanout
//! service. The kernel's exclusive claim stays alive on both paths.
use super::*;
#[cfg(feature = "desktop-tests")]
mod check;
use sumi_proto::{
    OK,
    scanout::{BGRX, CAP_MODE, Command, Mode, RGBX},
    screen::Rect,
};
use sumi_rt::{SIG_PEER_CLOSED, SIG_READABLE};

pub(super) enum Output {
    Linear {
        dirty: bool,
    },
    Virtio {
        mode: Mode,
        pixels: Handle,
        linear: &'static mut [u32],
        channel: Option<Handle>,
        next: u64,
        refresh: u64,
        damage: Option<Rect>,
    },
}

fn bind(ch: Handle, mode: Mode, pixels: Handle) -> Result<u32, Error> {
    // Transfer only read/write for DMA pinning, never duplication, mapping
    // or execution rights. Keep the writer's handle across driver restarts.
    exchange(ch, Command::SetMode(mode), pixels)
}

fn exchange(ch: Handle, cmd: Command, pixels: Handle) -> Result<u32, Error> {
    let mut msg = cmd.encode().map_err(|_| Error::Invalid)?;
    set_txid(&mut msg, 1).map_err(|_| Error::Invalid)?;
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
    if Header::decode(&reply) != Header::decode(&msg) {
        return Err(Error::Invalid);
    }
    if matches!(cmd, Command::Cursor { .. }) && info.bytes == 16 {
        return Ok(0);
    }
    if info.bytes != 20 {
        return Err(Error::Invalid);
    }
    let caps = u32::from_le_bytes(reply[16..].try_into().unwrap());
    if caps & CAP_MODE == 0 {
        return Err(Error::Invalid);
    }
    Ok(caps)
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
        // reads synchronously on Present, before any subsequent writes.
        let fb = unsafe { std::slice::from_raw_parts_mut(addr as *mut u32, (size / 4) as usize) };
        let ch = open_device(log, view, "/dev/gpu0", "GPU").ok_or(Error::PeerClosed)?;
        let caps = bind(ch, mode, pixels)?;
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
        let now = clock_get();
        if now >= *next {
            *next = now.saturating_add(SECOND);
            if channel.is_none() {
                if let Ok((ch, _)) = ns::open(view, "/dev/gpu0", 0, deadline_after(REOPEN_NS)) {
                    if bind(ch, *mode, *pixels).is_ok() {
                        // Do not leave a previously unlocked session readable
                        // on the separate boot head after recovery.
                        linear.fill(0);
                        *channel = Some(ch);
                        *damage = Some(mode.full());
                        let _ = debug_write(log, "GPU reopened, restoring scanout");
                    } else {
                        close(&[ch]);
                    }
                }
            } else if channel.is_some_and(|ch| wait_one(ch, SIG_PEER_CLOSED, 0).is_ok()) {
                *damage = Some(mode.full());
            }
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
