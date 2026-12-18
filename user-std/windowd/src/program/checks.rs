//! Exercised only on the disposable desktop image. No mock display or
//! substitute seat. Talk to the same dispd that presents the desk.
use super::*;
use windowd::workload::Command;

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
/// Use a real short object in place of each image in turn. The second
/// failure happens after mapping the first image. No mapping is used for
/// rendering until the full negotiated extent passes for both slots.
pub(super) fn mapping_rollback(log: Handle, images: &[Handle], len: u64) -> Result<(), Error> {
    if len <= 4096 {
        return Err(Error::Invalid);
    }
    let short = sumi_rt::vmo_create(4096)?;
    let mut trial = images.to_vec();
    for (i, &vmo) in images.iter().enumerate() {
        trial[i] = short;
        if map_images(&trial, len) != Err(Error::Invalid) {
            return Err(Error::Invalid);
        }
        trial[i] = vmo;
    }
    handle_close(short)?;
    let _ = debug_format(
        log,
        format_args!("mapping rollback checked slots={}", images.len()),
    );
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
    pub pipeline: bench::Pipeline,
    generation: u64,
    epochs: u64,
    offered: u64,
    outcomes: u64,
    skipped: u64,
    released: u64,
    high_water: u64,
    input_packets: u64,
    stale: u64,
    stress_report: bool,
    completed: u64,
    pointers: u64,
    pointer_completions: u64,
    pointer_declines: u64,
    pointer_stale: u64,
    wakes: u64,
    since: u64,
    motion: Option<u64>,
    measured: bool,
    /// A sampled frame's scene line, written with its lease line once the
    /// credit returns: the kernel's synchronous serial log would otherwise
    /// slow the frame being traced.
    scene: Option<(sumi_graphics::present::Frame, u64, u64)>,
}
impl Diagnostics {
    pub fn wake(&mut self) {
        self.wakes = self.wakes.saturating_add(1);
    }
    /// Whether desktop frames follow the frame pace: every exercise that
    /// measures capacity runs unpaced.
    pub fn paced(&self) -> bool {
        !self.stream.active() && !(self.pipeline.active() && !self.pipeline.paced())
    }
    pub fn reset(&mut self, desk: &mut Desk) {
        self.epochs += 1;
        self.stress_report = false;
        self.motion = None;
        self.stream.cancel(desk);
        self.pipeline.cancel(desk);
    }

    pub fn offered(&mut self, log: Handle, frame: sumi_graphics::present::Frame, snapshot: u64) {
        self.generation = frame.generation;
        self.offered += 1;
        self.high_water = self.high_water.max(self.offered - self.released);
        if frame.submission == 1 || frame.submission.is_multiple_of(256) {
            // A scene never released (a new epoch) is still written.
            self.write_scene(log);
            self.scene = Some((frame, snapshot, sumi_rt::clock_get()));
        }
    }

    fn write_scene(&mut self, log: Handle) {
        if let Some((frame, snapshot, sent)) = self.scene.take() {
            let _ = debug_format(
                log,
                format_args!(
                    "scene clock=monotonic_ns generation={} epoch={} submission={} slot={} snapshot={snapshot} sent={sent} refresh=unknown",
                    frame.generation, frame.epoch, frame.submission, frame.slot,
                ),
            );
        }
    }

    pub fn release(&mut self, log: Handle, r: &seat::Release) {
        self.released += 1;
        if r.submission == 1 || r.submission.is_multiple_of(256) {
            let received = sumi_rt::clock_get();
            self.write_scene(log);
            let _ = debug_format(
                log,
                format_args!(
                    "lease generation={} epoch={} submission={} slot={} release_received_ns={}",
                    r.generation, r.epoch, r.submission, r.slot, received
                ),
            );
        }
    }
    pub fn outcome(&mut self, shown: &SeatShown, pooled: bool, current: bool) {
        self.outcomes += 1;
        self.skipped += u64::from(!shown.presented);
        self.stale += u64::from(shown.presented && !current);
        if !pooled {
            self.released += 1;
        }
    }
    fn totals(&self, log: Handle) {
        // The channel write offers a slot. The result is the first
        // confirmation of admission on the current seat protocol.
        let _ = debug_format(
            log,
            format_args!(
                "seat totals offered={} admitted={} completed={} skipped={} released={} high={} epochs={} inputs={} generation={} stale={}",
                self.offered,
                self.outcomes,
                self.completed,
                self.skipped,
                self.released,
                self.high_water,
                self.epochs,
                self.input_packets,
                self.generation,
                self.stale
            ),
        );
        if self.pointers != 0 {
            let _ = debug_format(
                log,
                format_args!(
                    "pointer totals offered={} completed={} declined={} stale={}",
                    self.pointers,
                    self.pointer_completions,
                    self.pointer_declines,
                    self.pointer_stale
                ),
            );
        }
    }

    pub fn received_input(&mut self) {
        self.input_packets += 1;
    }

    pub fn pointer_sent(&mut self, serial: u64, sent: u64) {
        self.pointers += 1;
        self.stream.pointer_sent(serial, sent);
    }

    pub fn pointer_done(
        &mut self,
        log: Handle,
        done: &seat::PointerDone,
        current: bool,
        desk: &mut Desk,
    ) {
        if !current {
            self.pointer_stale += 1;
        } else if !done.presented {
            self.pointer_declines += 1;
            self.stream.cancel(desk);
            let _ = debug_write(log, "pointer fallback to software");
        } else {
            self.pointer_completions += 1;
            self.shown(log, desk);
            self.mouse(log, true, done.ready_ns, Some(done.backend_ns));
            self.stress_report |= self.stream.complete(
                log,
                Command::Pointer(done.serial),
                done.ready_ns,
                Some(done.backend_ns),
                desk,
            );
        }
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
            self.totals(log);
        }
        let motion = batch
            .input
            .events
            .iter()
            .any(|e| e.kind == sumi_proto::input::REL && e.code <= 1);
        if motion && self.stream.active() {
            self.stream.cancel(desk);
        }
        if motion && self.pipeline.active() {
            self.pipeline.cancel(desk);
        }
        // Ctrl+F11 measures capacity; Ctrl+Shift+F11 runs under the pace.
        use sumi_proto::screen::mods::{CTRL, SHIFT};
        let ctrl_f11 = batch.input.events.iter().find_map(|e| {
            (e.kind == sumi_proto::input::KEY && e.code == 0x44 && e.value == 1)
                .then_some(e.mods)
                .filter(|&m| m == CTRL || m == CTRL | SHIFT)
        });
        if let Some(mods) = ctrl_f11
            && desk.idle()
            && !self.stream.active()
            && !self.pipeline.active()
            && layout.width >= 904
            && layout.height >= 680
        {
            self.pipeline.start(desk, mods & SHIFT != 0);
            let _ = debug_write(log, "pipeline begin");
            return false;
        }
        if desk.idle() && !self.pipeline.active() {
            if motion && !self.measured {
                self.motion = Some(sumi_rt::clock_get());
            } else if (press(batch, 0x41) || press(batch, 0x42) || press(batch, 0x44))
                && layout.width >= 904
                && layout.height >= 680
            {
                desk.force_full = press(batch, 0x42);
                self.stream.start(
                    batch.epoch,
                    desk.cursor_x() + 8 < layout.width,
                    press(batch, 0x44),
                );
            }
        }
        false
    }

    pub fn complete(
        &mut self,
        log: Handle,
        shown: &SeatShown,
        direct: bool,
        backend: Option<u64>,
        desk: &mut Desk,
    ) {
        self.completed += 1;
        self.shown(log, desk);
        self.mouse(log, direct, shown.time_ns, backend);
        self.stress_report |= self.stream.complete(
            log,
            Command::Frame(shown.submission),
            shown.time_ns,
            backend,
            desk,
        );
        let time = backend.unwrap_or(shown.time_ns);
        if self.pipeline.complete(log, shown.submission, time, desk) {
            self.totals(log);
        }
    }
    fn shown(&mut self, log: Handle, desk: &Desk) {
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
    }
    fn mouse(&mut self, log: Handle, direct: bool, ready: u64, backend: Option<u64>) {
        if let Some(start) = self.motion.take() {
            let stage = if direct { "ready" } else { "copy" };
            let elapsed = |end: u64| end.saturating_sub(start) / 1000;
            let _ = debug_format(
                log,
                format_args!("mouse receipt to {stage} {} us", elapsed(ready)),
            );
            if let Some(end) = backend {
                let _ = debug_format(
                    log,
                    format_args!("mouse receipt to backend {} us", elapsed(end)),
                );
            }
            self.measured = true;
        }
    }
    pub fn no_submission(&mut self, log: Handle, desk: &Desk) {
        // A clamped move may produce no visible change.
        if desk.idle() {
            self.motion = None;
            if std::mem::take(&mut self.stress_report) {
                self.totals(log);
                let _ = debug_write(log, "stress complete");
            }
        }
    }
}
