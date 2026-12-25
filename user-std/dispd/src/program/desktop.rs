//! The registration reply transfers one or two VMOs and a channel. The channel is the
//! lifetime token: if Server sheds the reply, it closes both, waking our
//! peer-closed watch. Closing the bootstrap after success has no effect.
use super::*;
use dispd::scanout::{Event as Completion, Reader};
use dispd::seat::{Presentation, Target, acquire_pool, blocked_since};
use sumi_graphics::image::{
    CPU_READ, CPU_WRITE, Format as PixelFormat, Image as Buffer, SeatPath, TRANSFER, seat_path,
};
use sumi_proto::scanout::Command;
use sumi_proto::{Stamp, window::*};

#[cfg(feature = "desktop-tests")]
pub(super) struct Changing {
    owner: Stamp,
    previous: (u32, u32),
    size: (u32, u32),
    until: u64,
}

// Port keys in [2^20,2^40) never overlap the fixed timers or borrow keys.
// Never reuse a key, even following failed setup.
const FIRST_KEY: u64 = 1 << 20;

pub(super) struct Seat {
    key: u64,
    owner: Stamp,
    end: Owned,
    pixels: Vec<Owned>,
    generation: u64,
    size: (u32, u32),
    direct: bool,
    submitted: Option<(dispd::scanout::Frame, u64)>,
    samples: u64,
    sampled_move: bool,
    sampled_post: bool,
    #[cfg(feature = "desktop-tests")]
    can_resize: bool,
    #[cfg(feature = "desktop-tests")]
    resize: Option<seat::Resize>,
    #[cfg(feature = "desktop-tests")]
    hold_reply_until: Option<u64>,
    copy: Presentation,
    blocked: Option<u64>,
    retry: u64,
    sampled_partial: bool,
    /// Sampled timing lines, kept for [`TRACE_DELAY`]. The kernel writes
    /// each log line to serial synchronously with interrupts held off, so a
    /// line written during a traced frame's round trip would slow it.
    traces: Vec<Trace>,
    traces_due: Option<u64>,
}

const TRACE_DELAY: u64 = 5_000_000;

enum Trace {
    Plane {
        op: &'static str,
        generation: u64,
        epoch: u64,
        pointer: seat::Pointer,
        ready: u64,
        done: u64,
    },
    Direct {
        frame: dispd::scanout::Frame,
        woke: u64,
        /// When `dispd` had sent its replies; zero until stamped.
        replied: u64,
        read: u64,
        wrote: u64,
        ready: u64,
        done: u64,
        shown: bool,
    },
}

impl Trace {
    fn write(&self, log: Handle) {
        let _ = match self {
            Trace::Plane {
                op,
                generation,
                epoch,
                pointer: p,
                ready,
                done,
            } => debug_format(
                log,
                format_args!(
                    "cursor plane {op} generation={generation} epoch={epoch} serial={} x={} y={} ready_ns={ready} done_ns={done}",
                    p.serial, p.x, p.y
                ),
            ),
            Trace::Direct {
                frame: f,
                woke,
                replied,
                read,
                wrote,
                ready,
                done,
                shown,
            } => debug_format(
                log,
                format_args!(
                    "direct generation={} epoch={} submission={} slot={} read={read} wrote={wrote} ready_ns={ready} done_ns={done} presented={shown}",
                    f.generation, f.epoch, f.submission, f.slot
                ),
            )
            .and_then(|()| {
                // A log record holds at most LOG_TEXT_MAX bytes.
                debug_format(
                    log,
                    format_args!(
                        "returned epoch={} submission={} woke_ns={woke} replied_ns={replied}",
                        f.epoch, f.submission
                    ),
                )
            }),
        };
    }
}

impl Seat {
    fn read(
        &mut self,
        buf: &mut [u8],
        port: Handle,
        w: u32,
        h: u32,
        epoch: u64,
    ) -> Result<Option<u64>, Status> {
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        let mut info = MsgInfo::default();
        channel_read(self.end.0, buf, &mut handles, &mut info).map_err(from_error)?;
        close(&handles[..(info.handles as usize).min(MSG_MAX_HANDLES)]);
        if info.stamp != self.owner || info.handles != 0 {
            return Err(BAD_MESSAGE);
        }
        let wire = buf.get(..info.bytes as usize).ok_or(BAD_MESSAGE)?;
        let ordinal = Header::decode(wire)?.ordinal;
        #[cfg(feature = "desktop-tests")]
        if self.can_resize && ordinal == seat::Resize::OP {
            let resize = seat::Resize::decode(wire)?;
            if self.resize.is_some()
                || resize.generation != self.generation
                || resize.epoch != epoch
                || self.copy.active()
                || self.copy.owed.is_some()
                || self.copy.pointer.as_ref().is_some_and(|p| p.busy())
            {
                return Err(BAD_MESSAGE);
            }
            self.resize = Some(resize);
            return Ok(Some(epoch));
        }
        let submitted = if self.copy.pointer.is_some() && ordinal == seat::SubmitPointer::OP {
            let (frame, p) = seat::SubmitPointer::decode(wire)?.parts();
            let e = frame.epoch;
            self.copy
                .enqueue_with_pointer(frame, Some(p), self.generation, w, h, epoch)?;
            Some(e)
        } else if let Some(plane) = &mut self.copy.pointer
            && ordinal == seat::Pointer::OP
        {
            plane.enqueue(
                seat::Pointer::decode(wire)?,
                self.generation,
                epoch,
                self.size,
            )?;
            None
        } else if self.pixels.len() == seat::SLOTS {
            let frame = seat::Submit::decode(wire)?;
            let e = frame.epoch;
            self.copy.enqueue(frame, self.generation, w, h, epoch)?;
            Some(e)
        } else {
            let msg = SeatDamage::decode(wire)?;
            let e = msg.epoch;
            self.copy.submit(msg, w, h, epoch)?;
            Some(e)
        };
        wait_async(self.end.0, SIG_READABLE | SIG_PEER_CLOSED, port, self.key)
            .map_err(from_error)?;
        Ok(submitted)
    }

    fn finish_frame(
        &mut self,
        f: dispd::scanout::Frame,
        post: bool,
        current: bool,
        presented: bool,
        log: bool,
        woke: u64,
    ) -> Result<(), Status> {
        let (_, at) = self
            .submitted
            .filter(|(sent, _)| *sent == f)
            .ok_or(BAD_MESSAGE)?;
        let now = clock_get();
        let shown = presented && current;
        if post && current {
            if !presented {
                return Err(BAD_MESSAGE);
            }
            let p = self.copy.retire_post(f, at, now)?;
            if log && (!self.sampled_post || p.serial.is_multiple_of(256)) {
                self.sampled_post = true;
                self.traces.push(Trace::Plane {
                    op: "post",
                    generation: p.generation,
                    epoch: p.epoch,
                    pointer: p,
                    ready: at,
                    done: now,
                });
            }
        } else {
            // Revocation also retires a Post's pointer, at the subsequent
            // barrier reply proving that the old plane is hidden.
            // Phase 9.11 K1d: a frame presented after the seat was revoked was still
            // scanned out, so it is the slot a dialog's frozen backdrop is taken from.
            self.copy.retire_scanned(f, shown, presented, at, now)?;
        }
        self.submitted = None;
        self.samples += 1;
        if log && (self.samples == 1 || f.submission.is_multiple_of(256)) {
            self.traces.push(Trace::Direct {
                frame: f,
                woke,
                replied: 0,
                read: self.copy.read_bytes,
                wrote: self.copy.written_bytes,
                ready: at,
                done: now,
                shown,
            });
        }
        Ok(())
    }
}
impl Display {
    pub(super) fn attach_desktop(
        &mut self,
        owner: Stamp,
        info: &MsgInfo,
        header: &Header,
        msg: &[u8],
        handles: &[Handle],
    ) -> Result<Reply, Status> {
        if owner != info.stamp || owner.pid == 0 {
            return Err(from_error(Error::AccessDenied));
        }
        // The small profile gives the seat one HD image's worth of
        // pages. It supports the same pair at 1280x800. Explicitly
        // negotiate v1 at HD before accepting a quota or any handles.
        let pooled = || {
            let bytes =
                sumi_graphics::image::packed_bytes(self.width, self.info.height, self.width)
                    .map_err(|_| BAD_MESSAGE)?;
            let single = (u64::from(MAX_WIDTH) * u64::from(MAX_HEIGHT) * 4).div_ceil(4096);
            Ok::<_, Status>(
                bytes.div_ceil(4096) * seat::SLOTS as u64 <= single
                    || !std::env::args().any(|arg| arg == "compact-seat"),
            )
        };
        // Advertise the service protocol across Query and Attach even
        // when the current device link is replaced between the calls.
        let test_resize = cfg!(feature = "desktop-tests")
            && !self.graphical
            && matches!(&self.output, output::Output::Virtio { .. });
        // The configured profile survives a disconnect. Offer v4 only
        // with a live capable driver but honor an outstanding offer even
        // if the link vanishes after Query and before quota transfer.
        let pointer_profile = matches!(&self.output, output::Output::Virtio { .. })
            && std::env::args().any(|arg| arg == "cursor-plane");
        let (version, count) = match header.ordinal {
            seat::Query::OP => {
                let query = seat::Query::decode(msg)?;
                if !handles.is_empty() {
                    return Err(BAD_MESSAGE);
                }
                let caps = query
                    .negotiate_pointer(
                        test_resize,
                        pointer_profile && self.output.pointer_capable(),
                    )
                    .ok_or(UNSUPPORTED)?;
                if !matches!(
                    (
                        self.format.red_shift,
                        self.format.green_shift,
                        self.format.blue_shift
                    ),
                    (16, 8, 0) | (0, 8, 16)
                ) || self.width > MAX_WIDTH
                    || self.info.height > MAX_HEIGHT
                    || !pooled()?
                {
                    return Err(UNSUPPORTED);
                }
                let mut bytes = vec![0; 32];
                let len = caps.encode(&mut bytes)?;
                set_txid(&mut bytes, header.txid)?;
                bytes.truncate(len);
                return Ok(Reply {
                    bytes,
                    handles: vec![],
                });
            }
            seat::Attach::OP => {
                let attach = seat::Attach::decode(msg)?;
                if !pooled()? || (attach.version == seat::POINTER_VERSION && !pointer_profile) {
                    return Err(UNSUPPORTED);
                }
                (attach.version, attach.slots as usize)
            }
            AttachDesktop::OP => {
                AttachDesktop::decode(msg)?;
                (1, 1)
            }
            _ => return Err(UNSUPPORTED),
        };
        let [quota] = handles else {
            return Err(BAD_MESSAGE);
        };
        if self.seat.is_some() {
            return Err(sumi_proto::BUSY);
        }
        let size = (self.width, self.info.height);
        #[cfg(feature = "desktop-tests")]
        let mut size = size;
        #[cfg(feature = "desktop-tests")]
        if let Some(changing) = &self.changing {
            if owner != changing.owner
                || count != seat::SLOTS
                || !matches!(version, seat::DIRECT_VERSION | seat::POINTER_VERSION)
                || !test_resize
            {
                return Err(BAD_MESSAGE);
            }
            size = changing.size;
        }
        let key = FIRST_KEY + self.seat_seq;
        if key >= BORROW_KEYS {
            return Err(sumi_proto::NO_SPACE);
        }
        self.seat_seq += 1;
        let mut seed = [0; 8];
        random_get(&mut seed).map_err(from_error)?;
        let layout = AttachedDesktop {
            generation: u64::from_le_bytes(seed).max(1),
            width: size.0,
            height: size.1,
            stride: size.0,
            red_shift: self.format.red_shift,
            green_shift: self.format.green_shift,
            blue_shift: self.format.blue_shift,
        };
        let mut bytes = vec![0; 64];
        let len = if count == seat::SLOTS {
            seat::Attached::from_layout(&layout)?.encode(&mut bytes)?
        } else {
            layout.encode(&mut bytes)?
        };
        set_txid(&mut bytes, header.txid)?;
        bytes.truncate(len);
        let size = sumi_graphics::image::packed_bytes(layout.width, layout.height, layout.stride)
            .map_err(|_| BAD_MESSAGE)?;
        let format = if self.format.red_shift == 16 {
            PixelFormat::Bgrx
        } else {
            PixelFormat::Rgbx
        };
        let image = |usage| {
            Buffer::linear(layout.width, layout.height, layout.stride, format, usage)
                .map_err(|_| BAD_MESSAGE)
        };
        let source = image(CPU_READ | CPU_WRITE | TRANSFER)?;
        let target = image(CPU_WRITE | TRANSFER)?;
        let direct_protocol = matches!(version, seat::DIRECT_VERSION | seat::POINTER_VERSION);
        let direct = direct_protocol
            && count == seat::SLOTS
            && seat_path(&source, &target, self.output.capable()).map_err(|_| UNSUPPORTED)?
                == SeatPath::Direct;
        let mut copy = Presentation::default();
        if version == seat::POINTER_VERSION {
            // The first copied Outcome disables the plane in windowd.
            // No upload can precede a fresh successful direct frame.
            copy.pointer = Some(Default::default());
            #[cfg(feature = "desktop-tests")]
            if let Some(plane) = &mut copy.pointer {
                plane.refuse_replacement = std::env::args().any(|arg| arg == "refuse-cursor");
            }
        }
        let rights = if direct {
            rights::READ | rights::WRITE | rights::TRANSFER | rights::DUPLICATE
        } else {
            rights::READ
        };
        #[cfg(feature = "desktop-tests")]
        let inject = self.changing.as_ref().is_some_and(|c| c.previous != c.size)
            && std::env::args().any(|a| a == "rollback-scanout");
        #[cfg(feature = "desktop-tests")]
        let mut first = true;
        let pool = acquire_pool(
            count,
            || {
                #[cfg(feature = "desktop-tests")]
                if inject && !std::mem::take(&mut first) {
                    return Err(Error::NoMemory);
                }
                vmo_create_charged(*quota, size).map(Owned)
            },
            |v| handle_duplicate(v.0, rights).map(Owned),
            |v| {
                handle_duplicate(
                    v.0,
                    rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER,
                )
                .map(Owned)
            },
            || channel_create().map(|(a, b)| (Owned(a), Owned(b))),
            |ch| wait_async(ch.0, SIG_READABLE | SIG_PEER_CLOSED, self.port, key),
        );
        // The small test mode has no CPU copy destination. Validate both
        // device imports before transferring any writable handle. On a
        // known refusal, unwind these charges before rebuilding the old mode.
        #[cfg(feature = "desktop-tests")]
        let pool = pool.and_then(|parts| {
            if self.output.small() {
                if !direct || parts.0.len() != seat::SLOTS {
                    return Err(Error::NoMemory);
                }
                let vm = [parts.0[0].0, parts.0[1].0];
                match self.output.import(
                    layout.generation,
                    (layout.width, layout.height),
                    vm,
                    self.log,
                ) {
                    Ok(true) => {}
                    Ok(false) => return Err(Error::NoMemory),
                    Err(e) => {
                        self.output.lost(self.log, e);
                        return Err(Error::Invalid);
                    }
                }
            }
            Ok(parts)
        });
        #[cfg(feature = "desktop-tests")]
        if matches!(pool, Err(Error::NoMemory))
            && let Some(c) = &mut self.changing
            && c.previous != c.size
        {
            // acquire_pool dropped every partial handle. Retry the original
            // layout exactly once using the same authorized quota.
            self.output
                .change_mode(c.previous == (640, 480))
                .map_err(from_error)?;
            c.size = c.previous;
            let _ = debug_write(self.log, "GPU mode rollback after allocation refusal");
            return self.attach_desktop(owner, info, header, msg, handles);
        }
        let (pixels, end, theirs) = pool.map_err(from_error)?;

        self.seat = Some(Seat {
            key,
            owner,
            end,
            pixels,
            generation: layout.generation,
            size: (layout.width, layout.height),
            direct,
            submitted: None,
            samples: 0,
            sampled_move: false,
            sampled_post: false,
            #[cfg(feature = "desktop-tests")]
            can_resize: test_resize && direct_protocol,
            #[cfg(feature = "desktop-tests")]
            resize: None,
            #[cfg(feature = "desktop-tests")]
            hold_reply_until: None,
            copy,
            blocked: None,
            retry: 0,
            sampled_partial: false,
            traces: Vec::new(),
            traces_due: None,
        });
        Ok(Reply {
            bytes,
            handles: theirs.into_iter().map(Owned::give).collect(),
        })
    }
    /// Server::dispatch writes the reply before returning. A failed write
    /// closes its handles synchronously. Do not expose a failed registration,
    /// even to a key already queued in the same drain.
    pub(super) fn finish_registration(&mut self) {
        #[cfg(feature = "desktop-tests")]
        if let Some(seat) = &self.seat
            && self.changing.is_some()
        {
            if !matches!(
                wait_one(seat.end.0, SIG_PEER_CLOSED, 0),
                Err(Error::TimedOut)
            ) {
                self.retire();
            } else {
                self.changing = None;
                self.state.resized();
            }
            return;
        }
        if let Some(seat) = &self.seat
            && !self.state.has_desktop()
            && (!matches!(
                wait_one(seat.end.0, SIG_PEER_CLOSED, 0),
                Err(Error::TimedOut)
            ) || self.state.register_desktop().is_err())
        {
            self.retire();
        }
    }

    fn retire(&mut self) {
        let retiring = self.seat.take().is_some();
        // Phase 9.11 K1d: never the retired desktop's frame behind a later dialog.
        self.frozen.release();
        #[cfg(feature = "desktop-tests")]
        let retiring = self.changing.take().is_some() || retiring;
        if retiring {
            if self.state.has_desktop() {
                self.state.clock(clock_get());
                self.state.retire_desktop();
                if self.graphical {
                    self.login = None;
                    self.state.require_login();
                }
                self.say(format_args!("desktop retired"));
            } else {
                self.say(format_args!("desktop registration rolled back"));
            }
        }
    }
    pub(super) fn seat_packet(&mut self, p: &Packet) {
        let Some(seat) = self.seat.as_mut().filter(|s| s.key == p.key) else {
            return;
        };
        let epoch = self.state.desktop_state().unwrap().epoch;
        if p.data[1] & u64::from(SIG_PEER_CLOSED) != 0 {
            self.retire();
            return;
        }
        match seat.read(&mut self.buf, self.port, seat.size.0, seat.size.1, epoch) {
            Ok(Some(frame)) => {
                self.state.received_frame(frame);
                #[cfg(feature = "desktop-tests")]
                if seat.submitted.is_some()
                    && (seat.hold_reply_until.is_some()
                        || std::env::args().any(|a| a == "fail-stuck"))
                {
                    let _ = debug_write(self.log, "accepted second image before driver reply");
                }
            }
            Ok(None) => {}
            Err(_) => self.retire(),
        }
    }
    /// Run one strip only after draining switch and prompt work. A zero
    /// timeout polls the port before the next strip. A quiet seat never polls.
    pub(super) fn seat_deadline(&self) -> u64 {
        // A failed send can revoke a desktop after advance_output. Do
        // not wait for another input packet to fence the previous view.
        if self.output.needs_fence(self.live_direct()) {
            return 0;
        }
        #[cfg(feature = "desktop-tests")]
        if let Some(changing) = &self.changing {
            return changing.until;
        }
        match &self.seat {
            #[cfg(feature = "desktop-tests")]
            Some(s) if s.hold_reply_until.is_some() => {
                s.hold_reply_until.unwrap().min(if s.blocked.is_some() {
                    s.retry
                } else {
                    WAIT_FOREVER
                })
            }
            Some(s) if s.blocked.is_some() => s.retry,
            Some(s) if s.submitted.is_some() && !self.output.busy() => {
                if self.state.shutting_down() {
                    WAIT_FOREVER
                } else {
                    s.submitted.unwrap().1.saturating_add(5 * SECOND)
                }
            }
            Some(s)
                if !self.output.busy()
                    && (s.copy.active()
                        || s.copy.pointer.as_ref().is_some_and(|p| p.waiting())) =>
            {
                0
            }
            _ => WAIT_FOREVER,
        }
    }
    pub(super) fn flush_control(&mut self) {
        let Some(seat) = self.seat.as_mut() else {
            return;
        };
        let now = clock_get();
        if seat.blocked.is_some() && now < seat.retry {
            return;
        }
        let mut sent = false;
        match seat.copy.flush_control(
            self.output.loss_pending(),
            &mut self.state,
            &mut self.buf,
            |b| channel_write(seat.end.0, b, &[]).inspect(|()| sent = true),
            || Error::Invalid,
        ) {
            Ok(true) => seat.blocked = None,
            Ok(false) => {}
            Err(Error::ShouldWait | Error::NoMemory) => {
                seat.blocked = blocked_since(seat.blocked, sent, now);
                if seat.blocked.is_none() {
                    self.retire();
                    return;
                }
                seat.retry = deadline_after(RESEND_NS);
            }
            Err(_) => self.retire(),
        }
    }

    fn discard_receipts(&mut self) {
        self.login_pending = None;
        self.review_pending = None;
        self.box_pending = None;
        self.phase = None;
    }
    /// Phase 9.11 K1 (decision 3, D7j) and K1d: the backdrop of a dialog on F6, a frozen copy
    /// of the desktop's frame on screen at the dialog's first paint on F6, then the rim. The copy
    /// is taken here once ([`dispd::dialog::Frozen::take`]), from the seat slot `dispd` last
    /// put on screen (by copy or direct scanout), into `dispd`'s own memory; every later call
    /// while a dialog stays up (the next box, the GPU's blank, a returned head, the sheet's
    /// redraw) paints that copy and reads no slot, so nothing the compositor draws afterwards
    /// is shown. It is let go when the last dialog on F6 closes ([`Display::release_backdrop`]).
    /// With no frame presented yet, or no copy to be had, it is the desk.
    pub(super) fn backdrop(&mut self) {
        if !self.frozen.taken() {
            let source = self.seat.as_ref().and_then(|s| {
                let slot = s.copy.shown?;
                Some((slot, s.pixels.get(usize::from(slot))?.0, s.size))
            });
            let taken = self
                .frozen
                .take(source.map(|(_, _, size)| size), |off, b| match source {
                    Some((_, pixels, _)) => vmo_read(pixels, off, b).map(|_| ()),
                    None => Err(Error::Invalid),
                });
            let slot = source.map(|(slot, _, _)| slot);
            match taken {
                dispd::dialog::Taken::Frame => {
                    if self.settings.test_log_frames {
                        self.say(format_args!("dialog backdrop frozen from slot {slot:?}"));
                    }
                }
                dispd::dialog::Taken::NoFrame => {
                    if self.settings.test_log_frames {
                        self.say(format_args!("dialog backdrop: no frame"));
                    }
                }
                dispd::dialog::Taken::NoMemory => {
                    if self.settings.test_log_frames {
                        self.say(format_args!("dialog backdrop: no memory, desk shown"));
                    }
                }
                dispd::dialog::Taken::Failed(e) => {
                    if self.settings.test_log_frames {
                        self.say(format_args!(
                            "dialog backdrop: read of slot {slot:?} failed {e:?}, desk shown"
                        ));
                    }
                }
            }
        }
        self.frozen.paint(
            self.fb,
            self.info.stride as usize,
            self.format,
            (self.width, self.info.height),
        );
        self.rim(0..self.info.height);
        // Whatever was drawn over the screen is gone: the sheet is painted again by the
        // `draw_review` that follows every caller (the admin box by its `Action::Box`).
        self.state.backdrop_painted();
    }

    /// Phase 9.11 K1d: lets the frozen backdrop go, freeing its memory, once no dialog is up
    /// on F6 (no admin box there, shown or waiting for F6 to come in front, and no consent
    /// sheet), or the desktop is gone. The next dialog takes a new copy.
    pub(super) fn release_backdrop(&mut self) {
        if self.frozen.taken() && (self.seat.is_none() || !self.state.desktop_dialog()) {
            self.frozen.release();
        }
    }

    /// The private image was cleared (the GPU's blank, a returned head): a dialog up on F6 is
    /// painted again whole, over the frozen backdrop ([`Display::backdrop`]), inside the rim,
    /// with the row.
    pub(super) fn repaint_dialog(&mut self) {
        if self.state.front() != dispd::state::DESKTOP || !self.state.rimmed() {
            return;
        }
        self.clear();
        self.row();
        self.draw_box(dispd::state::DESKTOP);
        self.draw_review();
    }

    pub(super) fn live_direct(&self) -> Option<(u64, u64)> {
        let seat = self.seat.as_ref()?;
        let state = self.state.desktop_state()?;
        #[cfg(feature = "desktop-tests")]
        if seat.resize.is_some() {
            return None;
        }
        (state.enabled && state.watch.is_none() && !self.state.stopping() && seat.direct)
            .then_some((seat.generation, state.epoch))
    }

    pub(super) fn advance_output(&mut self) {
        if self.output.take_return(&mut self.fb) {
            // The first private completion is a blank proof, never a
            // credential acknowledgement from the previous head.
            self.discard_receipts();
            self.repaint_dialog();
        }
        let live = self.live_direct();
        // An opt-in fixture withholds consumption, never the hardware
        // barrier. Preserve the wake until revocation or a bounded timeout.
        #[cfg(feature = "desktop-tests")]
        if let Some(s) = &mut self.seat
            && let Some(until) = s.hold_reply_until
        {
            if live.is_some()
                && !self.output.loss_pending()
                && !self.output.needs_fence(live)
                && clock_get() < until
            {
                return;
            }
            s.hold_reply_until = None;
        }
        let notified = std::mem::take(&mut self.output_woke);
        match self.output.advance(live, notified) {
            Ok(Some(Completion::Retired(Reader::Pointer { generation, epoch }, success))) => {
                // A retired epoch's reply follows the driver's blank
                // proof. Its earlier command completion alone cannot hide.
                if live == Some((generation, epoch)) {
                    let now = clock_get();
                    let Some(s) = &mut self.seat else { return };
                    let Some((p, command, ready)) = s
                        .copy
                        .pointer
                        .as_mut()
                        .and_then(|plane| plane.finish(success, now))
                    else {
                        self.retire();
                        return;
                    };
                    let op = match command {
                        Command::Cursor { .. } if success => Some("upload"),
                        Command::Move { visible: true, .. } if success => {
                            let sample = !s.sampled_move || p.serial.is_multiple_of(256);
                            s.sampled_move = true;
                            sample.then_some("move")
                        }
                        _ => {
                            if self.settings.test_log_frames {
                                let _ = debug_write(self.log, "cursor plane hidden");
                            }
                            Some("fallback")
                        }
                    };
                    if self.settings.test_log_frames
                        && let Some(op) = op
                    {
                        s.traces.push(Trace::Plane {
                            op,
                            generation,
                            epoch,
                            pointer: p,
                            ready,
                            done: now,
                        });
                    }
                }
            }
            Ok(Some(Completion::Retired(
                reader @ (Reader::Desktop(f) | Reader::Post(f)),
                presented,
            ))) => {
                let post = matches!(reader, Reader::Post(_));
                if let Some(s) = self.seat.as_mut().filter(|s| s.generation == f.generation)
                    && s.finish_frame(
                        f,
                        post,
                        live == Some((f.generation, f.epoch)),
                        presented,
                        self.settings.test_log_frames,
                        self.output_woke_ns,
                    )
                    .is_err()
                {
                    if post {
                        // A partial or contradictory result cannot release
                        // either credit. Withdraw and quarantine immediately.
                        self.output.lost(self.log, Error::Invalid);
                    } else {
                        self.retire();
                        return;
                    }
                }
            }
            Ok(Some(Completion::Retired(Reader::Private, _))) => {
                if let Some(s) = &mut self.seat
                    && s.copy.waiting_for_backend()
                {
                    s.copy.finished(clock_get());
                }
                self.state.clock(clock_get());
                if self.state.output_restored() {
                    self.discard_receipts();
                    // Report recovery only after the actual restored view
                    // has replaced the private blank and can receive input.
                    self.recovering_output = true;
                    // A fresh SetMode and private presentation prove the old
                    // driver can no longer read the quarantined attachment.
                    if let Some(s) = &mut self.seat
                        && let Some((frame, at)) = s.submitted.take()
                    {
                        if s.copy.retire_direct(frame, false, at, clock_get()).is_err() {
                            self.retire();
                            return;
                        }
                        #[cfg(feature = "desktop-tests")]
                        let _ = debug_format(
                            self.log,
                            format_args!(
                                "recovered generation={} epoch={} submission={} slot={} ready_ns={} retired_ns={}",
                                frame.generation,
                                frame.epoch,
                                frame.submission,
                                frame.slot,
                                at,
                                clock_get()
                            ),
                        );
                        let _ = debug_write(self.log, "GPU reader retired after recovery");
                    }
                } else {
                    self.arm_displayed();
                }
            }
            Ok(Some(Completion::Blank)) => {
                if let Some(plane) = self.seat.as_mut().and_then(|s| s.copy.pointer.as_mut())
                    && plane.withdrawn()
                    && self.settings.test_log_frames
                {
                    let _ = debug_write(self.log, "cursor plane hidden");
                }
                // The driver has stopped selecting the previous resource.
                // Never use an old private console or password as a backdrop.
                self.fb.fill(0);
                self.output.full();
                self.repaint_dialog();
                #[cfg(feature = "desktop-tests")]
                if !self.graphical
                    && std::env::args()
                        .any(|a| matches!(a.as_str(), "fail-detach" | "fail-unref" | "fail-unpin"))
                    && let Err(e) = self.output.release_pool(None)
                {
                    // Evict the idle import at the first console barrier.
                    self.output.lost(self.log, e);
                }
            }
            Ok(None) => {}
            Err(e) => self.output.lost(self.log, e),
        }
        if let Err(e) = self
            .output
            .release_pool(self.seat.as_ref().map(|s| s.generation))
        {
            self.output.lost(self.log, e);
        }
        self.withdraw_lost_output();
        #[cfg(feature = "desktop-tests")]
        self.change_mode();
    }

    pub(super) fn withdraw_lost_output(&mut self) {
        if self.output.take_loss(&mut self.fb) {
            self.discard_receipts();
            self.state.clock(clock_get());
            self.state.output_lost();
            if self
                .seat
                .as_ref()
                .is_some_and(|s| s.size != (self.width, self.info.height))
            {
                // A failed direct publish may have transferred ownership.
                // Never issue a release without a completed read. A small
                // fixture attachment cannot be reused with the boot stride.
                self.retire();
            } else if let Some(s) = &mut self.seat {
                if let Some(plane) = &mut s.copy.pointer {
                    plane.withdrawn();
                }
                s.copy.backend_lost();
            }
            #[cfg(feature = "desktop-tests")]
            if self.changing.is_some() {
                self.retire();
            }
        }
    }
    #[cfg(feature = "desktop-tests")]
    fn change_mode(&mut self) {
        if self
            .changing
            .as_ref()
            .is_some_and(|c| clock_get() >= c.until)
        {
            self.retire();
        }
        if self.output.busy() {
            return;
        }
        let enabled = self
            .state
            .desktop_state()
            .is_some_and(|s| s.enabled && s.watch.is_none())
            && !self.state.stopping();
        if self.output.small() && !enabled {
            self.retire();
            if let Err(e) = self.output.change_mode(false) {
                self.output.lost(self.log, e);
            }
            return;
        }
        let Some(old) = self.seat.as_mut() else {
            return;
        };
        let Some(req) = old.resize.take() else { return };
        let small = !self.output.small();
        let size = if small {
            (640, 480)
        } else {
            (self.width, self.info.height)
        };
        if !enabled
            || self.graphical
            || size != (req.width, req.height)
            || self
                .state
                .desktop_state()
                .is_none_or(|s| s.epoch != req.epoch)
        {
            self.retire();
            return;
        }
        // Unsupported backends negotiate the current geometry again.
        let size = if old.direct && self.output.capable() {
            match self.output.try_mode(small) {
                Ok(true) => size,
                Ok(false) => old.size,
                Err(e) => {
                    self.output.lost(self.log, e);
                    self.retire();
                    return;
                }
            }
        } else {
            old.size
        };
        // The peer checks the old quota before it accepts the replacement.
        old.pixels.clear();
        let event = seat::Reconfigure {
            generation: old.generation,
            epoch: req.epoch,
            width: size.0,
            height: size.1,
        };
        let Ok(n) = event.encode(&mut self.buf) else {
            self.retire();
            return;
        };
        if channel_write(old.end.0, &self.buf[..n], &[]).is_err() {
            self.retire();
            return;
        }
        self.changing = Some(Changing {
            owner: old.owner,
            previous: old.size,
            size,
            until: deadline_after(5 * SECOND),
        });
        self.seat = None;
    }
    /// Stamps the sampled lines whose replies `pump_seat` has just sent,
    /// and writes them once [`TRACE_DELAY`] has passed.
    pub(super) fn write_traces(&mut self) {
        let Some(s) = &mut self.seat else { return };
        if s.traces.is_empty() {
            return;
        }
        let now = clock_get();
        for t in &mut s.traces {
            if let Trace::Direct { replied, .. } = t
                && *replied == 0
            {
                *replied = now;
            }
        }
        let due = *s.traces_due.get_or_insert(now.saturating_add(TRACE_DELAY));
        if now >= due {
            s.traces_due = None;
            for t in s.traces.drain(..) {
                t.write(self.log);
            }
        }
    }

    /// When pending sampled lines are due, as a port deadline.
    pub(super) fn trace_deadline(&self) -> u64 {
        self.seat
            .as_ref()
            .and_then(|s| s.traces_due)
            .unwrap_or(WAIT_FOREVER)
    }

    pub(super) fn pump_seat(&mut self) {
        let live = self.live_direct();
        if self.output.needs_fence(live) {
            self.flush_control();
            return;
        }
        let Some(seat) = self.seat.as_mut() else {
            return;
        };
        let now = clock_get();
        if seat.blocked.is_some() && now < seat.retry {
            return;
        }
        if let Some((_, at)) = seat.submitted {
            // A failed reader cannot return credit until the new session
            // proves retirement. Bound the writer wait even if rebind fails.
            // After the final shutdown notice the supervisor owns the
            // bounded stop order. Keep the uncertain loan quarantined
            // without waking the producer or racing its STOP with a close.
            if !self.state.shutting_down() && now.saturating_sub(at) >= 5 * SECOND {
                self.retire();
            } else {
                self.flush_control();
            }
            return;
        }
        let state = self.state.desktop_state().unwrap();
        // Join a ready move to the next eligible direct read. An upload
        // or a legacy driver keeps the existing serialized operations.
        let pointer = if seat.copy.pointer_ready()
            && let Some(plane) = &mut seat.copy.pointer
        {
            let eligible = live
                .filter(|_| self.output.pointer_capable())
                .map(|(_, e)| e);
            plane.issue(eligible, now, output::cursor_pixels)
        } else {
            None
        };
        if seat.direct
            && !self.state.stopping()
            && self.output.capable()
            && let Some((frame, damage)) = seat.copy.direct(&state)
        {
            let handles = [seat.pixels[0].0, seat.pixels[1].0];
            seat.submitted = Some((frame, now));
            match self.output.submit(
                frame,
                seat.size,
                handles,
                damage,
                pointer.as_ref().map(|(cmd, _)| *cmd),
                self.log,
            ) {
                Ok(true) => {
                    #[cfg(feature = "desktop-tests")]
                    if frame.submission == 1
                        && !self.graphical
                        && std::env::args().any(|a| a == "delay-scanout")
                    {
                        seat.hold_reply_until = Some(deadline_after(1400 * MS));
                        let _ = debug_write(self.log, "holding first driver reply");
                    }
                    #[cfg(feature = "desktop-tests")]
                    if frame.submission == 1
                        && !self.graphical
                        && std::env::args().any(|a| a == "disconnect-scanout")
                    {
                        // Drop the reply deliberately after publication. This
                        // never runs in an interactive or production image.
                        self.output.lost(self.log, Error::PeerClosed);
                    }
                    self.flush_control();
                    return;
                }
                Ok(false) if pointer.is_some() => seat.submitted = None,
                Ok(false) => {
                    seat.submitted = None;
                    #[cfg(feature = "desktop-tests")]
                    if self.output.small() {
                        self.retire();
                        if let Err(e) = self.output.change_mode(false) {
                            self.output.lost(self.log, e);
                        }
                        return;
                    }
                    seat.direct = false;
                    let _ = debug_write(self.log, "GPU import unsupported, using private copy");
                }
                Err(e) => {
                    self.output.lost(self.log, e);
                    return;
                }
            }
        }
        if let Some((command, pixels)) = pointer {
            if let Err(e) = self
                .output
                .pointer(seat.generation, state.epoch, command, pixels)
            {
                self.output.lost(self.log, e);
            }
            self.flush_control();
            return;
        }
        let pixels = seat.pixels[seat.copy.slot()].0;
        let result = seat.copy.step(
            &state,
            Target {
                fb: self.fb,
                visible_rows: if state.watch.is_some() || self.state.stopping() {
                    self.height as usize
                } else {
                    self.info.height as usize
                },
                pitch: self.info.stride as usize,
                width: seat.size.0 as usize,
                scratch: &mut self.scratch,
            },
            |off, b| vmo_read(pixels, off, b).map(|_| ()).map_err(from_error),
            clock_get,
        );
        if result.is_err() {
            self.retire();
            return;
        }
        // Preserve the original full and partial byte checks. Correlate
        // sampled copies with the scene and release in test images.
        if self.settings.test_log_frames
            && result == Ok(true)
            && let Some(shown) = seat.copy.owed.as_ref().filter(|s| s.presented)
        {
            #[cfg(feature = "desktop-tests")]
            if shown.submission == 1 || shown.submission.is_multiple_of(256) {
                let _ = debug_format(
                    self.log,
                    format_args!(
                        "copy generation={} epoch={} submission={} slot={} start_ns={} copy_ns={} reads={} read={} wrote={}",
                        seat.generation,
                        seat.copy.copy_epoch,
                        shown.submission,
                        seat.copy.slot(),
                        seat.copy.copy_started_ns,
                        shown.time_ns,
                        seat.copy.read_calls,
                        seat.copy.read_bytes,
                        seat.copy.written_bytes
                    ),
                );
            }
            let partial = seat.copy.read_bytes <= 4096;
            if shown.submission == 1 || (partial && !seat.sampled_partial) {
                seat.sampled_partial |= partial;
                let _ = debug_format(
                    self.log,
                    format_args!(
                        "seat copy read={} wrote={}",
                        seat.copy.read_bytes, seat.copy.written_bytes
                    ),
                );
            }
        }
        if let Some(frame) = seat.copy.completed.take() {
            for r in frame.rects {
                self.output.damage(r);
            }
            self.output.finish_frame(self.log, self.view, self.fb);
            if self.output.busy() {
                self.flush_control();
                return;
            }
            if !self.output.safe() {
                seat.copy.backend_lost();
            } else {
                seat.copy.finished(clock_get());
            }
        }
        let mut sent = false;
        match seat.copy.flush(
            &mut self.state,
            &mut self.buf,
            |bytes| channel_write(seat.end.0, bytes, &[]).inspect(|()| sent = true),
            || Error::Invalid,
        ) {
            Ok(()) => seat.blocked = None,
            Err(Error::ShouldWait | Error::NoMemory) => {
                seat.blocked = blocked_since(seat.blocked, sent, now);
                if seat.blocked.is_none() {
                    self.retire();
                    return;
                }
                seat.retry = deadline_after(RESEND_NS);
            }
            Err(_) => self.retire(),
        }
    }
}
