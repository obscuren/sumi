//! Exercised only on the disposable desktop image. No mock display or
//! substitute seat. Talk to the same dispd that presents the desk.
use super::*;

fn refused(
    ch: Handle,
    give: &[Handle],
    expected: sumi_proto::Status,
    deadline: u64,
) -> Result<(), Error> {
    let mut request = [0; 32];
    let mut reply = [0; 128];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let n = AttachDesktop {}
        .encode(&mut request)
        .map_err(|_| Error::Invalid)?;
    let info = call(
        ch,
        &mut request[..n],
        give,
        &mut reply,
        &mut handles,
        deadline,
    )?;
    let h = Header::decode(&reply).map_err(|_| Error::Invalid)?;
    if h.ordinal != AttachDesktop::OP
        || h.status != expected
        || info.bytes as usize != sumi_proto::HEADER_LEN
        || info.handles != 0
    {
        return Err(Error::Invalid);
    }
    Ok(())
}

/// Queue 64 bare errors without reading. The next valid attach must
/// allocate the images and channel, fail the write and shed the connection.
/// Wait for peer closure before draining, or a race would permit success.
pub(super) fn saturated_reply(view: Handle, deadline: u64, pooled: bool) -> Result<(), Error> {
    use sumi_abi::{CHANNEL_QUEUE_MAX, SIG_WRITABLE};
    use sumi_rt::wait_one;
    let (ch, _) = ns::open(view, PATH, 0, deadline).map_err(|_| Error::AccessDenied)?;
    let slots = if pooled { seat::SLOTS } else { 1 };
    let quota = quota_create(MAX_PAGES * slots as u64)?;
    let read = handle_duplicate(quota, rights::READ)?;
    let mut request = [0; 32];
    let len = if pooled {
        seat::Attach {
            version: seat::VERSION,
            slots: slots as u8,
        }
        .encode(&mut request)
    } else {
        AttachDesktop {}.encode(&mut request)
    }
    .map_err(|_| Error::Invalid)?;
    for index in 0..=CHANNEL_QUEUE_MAX {
        sumi_proto::header::set_txid(&mut request, index as u32 + 1).map_err(|_| Error::Invalid)?;
        let handles = if index == CHANNEL_QUEUE_MAX {
            std::slice::from_ref(&quota)
        } else {
            &[]
        };
        wait_one(ch, SIG_WRITABLE | SIG_PEER_CLOSED, deadline)?;
        channel_write(ch, &request[..len], handles)?;
    }
    wait_one(ch, SIG_PEER_CLOSED, deadline)?;
    for index in 0..CHANNEL_QUEUE_MAX {
        let mut info = MsgInfo::default();
        let mut reply = [0; sumi_proto::HEADER_LEN];
        channel_read(ch, &mut reply, &mut [], &mut info)?;
        let header = Header::decode(&reply).map_err(|_| Error::Invalid)?;
        if header.txid != index as u32 + 1
            || header.status != sumi_proto::BAD_MESSAGE
            || info.handles != 0
        {
            return Err(Error::Invalid);
        }
    }
    handle_close(ch)?;
    // The failed bootstrap is closed before dispd checks its raw peer.
    // Wait for that final reference to drop, bounded by the startup deadline.
    while quota_used(read)? != 0 {
        if sumi_rt::clock_get() >= deadline {
            return Err(Error::TimedOut);
        }
        sumi_rt::supervise::sleep(4_000_000);
    }
    handle_close(read)?;
    Ok(())
}

pub(super) fn before(view: Handle, bootstrap: Handle, deadline: u64) -> Result<(), Error> {
    saturated_reply(view, deadline, false)?;
    // Exercise the real transport. A refusal must leave registration free.
    for path in [
        "/svc/display",
        "/dev/kbd0",
        "/dev/gpu0",
        "/admin/display/marks",
        "/admin/display/prompt",
    ] {
        match ns::open(view, path, 0, deadline) {
            Err(sumi_proto::NOT_FOUND) => (),
            _ => return Err(Error::AccessDenied),
        }
    }
    refused(bootstrap, &[], sumi_proto::BAD_MESSAGE, deadline)?;
    refused(
        bootstrap,
        &[sumi_rt::vmo_create(4096)?],
        sumi_proto::from_error(Error::WrongType),
        deadline,
    )?;
    refused(
        bootstrap,
        &[quota_create(0)?],
        sumi_proto::from_error(Error::NoMemory),
        deadline,
    )?;

    Ok(())
}
pub(super) fn after(log: Handle, view: Handle, deadline: u64) -> Result<(), Error> {
    let (second, _) = ns::open(view, PATH, 0, deadline).map_err(|_| Error::AccessDenied)?;
    refused(
        second,
        &[quota_create(MAX_PAGES)?],
        sumi_proto::BUSY,
        deadline,
    )?;
    handle_close(second)?;
    let _ = debug_write(log, "private seat checks passed");

    Ok(())
}
pub(super) fn press(batch: &SeatInput, code: u16) -> bool {
    // HID keyboard page. Only an unmodified press.
    batch
        .input
        .events
        .iter()
        .any(|e| e.kind == sumi_proto::input::KEY && e.code == code && e.value == 1 && e.mods == 0)
}

/// Only shift-modified test controls are allowed to block this process.
/// A permanently blocked dispatcher never arms a timer or releases itself.
pub(super) fn fault(batch: &SeatInput, h: Handle, log: Handle) -> Result<(), Error> {
    for e in &batch.input.events {
        if e.kind != KEY || e.value != 1 || e.mods != sumi_proto::screen::mods::SHIFT {
            continue;
        }
        match e.code {
            0x41 => {
                let _ = debug_write(log, "timed stall started");
                std::thread::sleep(std::time::Duration::from_secs(3));
                let _ = debug_write(log, "timed stall ended");
            }
            0x42 | 0x44 => {
                channel_write(h, &[if e.code == 0x42 { 1 } else { 2 }], &[])?;
                let blocked = port_create()?;
                loop {
                    port_wait(blocked, WAIT_FOREVER)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}
/// All exercise controls and timing live on the disposable image only.
#[derive(Default)]
pub(super) struct Diagnostics {
    pub stream: bench::Stream,
    completed: u64,
    wakes: u64,
    since: u64,
    motion: Option<u64>,
    measured: bool,
}
impl Diagnostics {
    pub fn wake(&mut self) {
        self.wakes = self.wakes.saturating_add(1);
    }
    pub fn reset(&mut self, desk: &mut Desk) {
        self.motion = None;
        self.stream.cancel(desk);
    }

    pub fn input(
        &mut self,
        log: Handle,
        desk: &mut Desk,
        batch: &SeatInput,
        layout: &AttachedDesktop,
    ) -> bool {
        if press(batch, 0x43) {
            return true;
        }
        if press(batch, 0x40) {
            // Exclude the packet that delivered the measuring keystroke.
            let _ = debug_format(
                log,
                format_args!(
                    "completed frames={} intervening wakes={} interval_us={}",
                    self.completed,
                    self.wakes.saturating_sub(1),
                    sumi_rt::clock_get().saturating_sub(self.since) / 1000
                ),
            );
        }
        let motion = batch
            .input
            .events
            .iter()
            .any(|e| e.kind == sumi_proto::input::REL && e.code <= 1);
        if motion && self.stream.active() {
            self.stream.cancel(desk);
        }
        if desk.idle() {
            if motion && !self.measured {
                self.motion = Some(sumi_rt::clock_get());
            } else if (press(batch, 0x41) || press(batch, 0x42))
                && layout.width >= 904
                && layout.height >= 680
            {
                desk.force_full = press(batch, 0x42);
                self.stream
                    .start(batch.epoch, desk.cursor_x() + 8 < layout.width);
            }
        }
        false
    }

    pub fn complete(
        &mut self,
        log: Handle,
        shown: &SeatShown,
        backend: Option<u64>,
        desk: &mut Desk,
    ) {
        self.completed += 1;
        self.wakes = 0;
        self.since = sumi_rt::clock_get();
        if let Some((g, id, x, y, buttons)) = desk.presented_window() {
            let r = g.outer();
            let _ = debug_format(
                log,
                format_args!(
                    "shown {},{} {}x{} at {},{} buttons={} commit={}",
                    r.x, r.y, r.w, r.h, x, y, buttons, id
                ),
            );
        }
        if let Some(start) = self.motion.take() {
            let _ = debug_format(
                log,
                format_args!(
                    "mouse receipt to copy {} us",
                    shown.time_ns.saturating_sub(start) / 1000
                ),
            );
            self.measured = true;
        }
        self.stream.complete(log, shown, backend, desk);
    }
    pub fn no_submission(&mut self, desk: &Desk) {
        // A clamped move may produce no visible change.
        if desk.idle() {
            self.motion = None;
        }
    }
}
