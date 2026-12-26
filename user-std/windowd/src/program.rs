//! A seat failure exits the job and reaps partial transfers and mappings.
//! A normal console switch never reconnects or rewrites an in-flight buffer.
use std::process::ExitCode;
use sumi_abi::MSG_MAX_HANDLES;
use sumi_proto::{Header, window::*};
use sumi_rt::{
    Error, Handle, MAP_WRITE, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, WAIT_FOREVER, bootstrap,
    call, channel_read, channel_write, deadline_after, debug_format, debug_write, handle_close,
    handle_duplicate, ns, port_create, port_wait, quota_create, quota_used, rights, vm, wait_async,
};
use windowd::{Desk, MAX_PAGES, mapping_len};

#[cfg(feature = "desktop-tests")]
mod bench;
#[cfg(feature = "desktop-tests")]
mod checks;
mod hub;

const START_NS: u64 = 10_000_000_000;
const SEAT: u64 = 1;
const PATH: &str = "/admin/display/desktop";

pub fn main() -> ExitCode {
    let mut boot = bootstrap();
    let (Some(log), Some(view)) = (boot.take("debug_log"), boot.take("ns")) else {
        return ExitCode::from(1);
    };
    match run(log, view, boot.take("outgoing"), boot.take("desk_check")) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let _ = debug_format(log, format_args!("desktop stopped: {e:?}"));
            ExitCode::from(2)
        }
    }
}

struct Attachment {
    stamp: sumi_proto::Stamp,
    layout: AttachedDesktop,
    count: usize,
    version: u16,
    #[cfg(feature = "desktop-tests")]
    can_resize: bool,
    pages: u64,
    len: u64,
    addresses: [u64; seat::SLOTS],
    end: Handle,
    #[cfg(feature = "desktop-tests")]
    monitor: Handle,
}

/// Reserve only the validated image extent. Mapping an entire object
/// would trust its actual size to match the peer's layout. A short
/// backing must fail before we construct any writable slice.
fn map_images(images: &[Handle], len: u64) -> Result<[u64; seat::SLOTS], Error> {
    let size = len.checked_next_multiple_of(4096).ok_or(Error::Invalid)?;
    if images.is_empty() || images.len() > seat::SLOTS || size == 0 {
        return Err(Error::Invalid);
    }
    let mut addresses = [0; seat::SLOTS];
    for (i, &image) in images.iter().enumerate() {
        let mapped = vm::reserve(size).ok_or(Error::NoMemory).and_then(|addr| {
            sumi_rt::vmo_map_range(image, addr, 0, size, MAP_WRITE)
                .map(|_| addr)
                .inspect_err(|_| vm::release(addr, size))
        });
        match mapped {
            Ok(addr) => addresses[i] = addr,
            Err(e) => {
                for &addr in &addresses[..i] {
                    vm::unmap_range(addr, size)?;
                }
                return Err(e);
            }
        }
    }
    Ok(addresses)
}

fn attach(
    log: Handle,
    view: Handle,
    previous: Option<sumi_proto::Stamp>,
    deadline: u64,
) -> Result<Attachment, Error> {
    let (bootstrap, _) = ns::open_wait(view, PATH, 0, deadline).map_err(|status| {
        let _ = debug_format(log, format_args!("desktop open failed: {status}"));
        Error::AccessDenied
    })?;
    #[cfg(feature = "desktop-tests")]
    if previous.is_none() {
        checks::before(view, bootstrap, deadline)?;
    }
    let mut buf = [0; 2048];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let mut request = [0; 32];
    let invalid = |_| Error::Invalid;
    // Query before transferring a quota. Older dispd explicitly answers
    // unknown bootstrap ordinals with UNSUPPORTED.
    let n = seat::Query {
        min: seat::VERSION,
        max: seat::POINTER_VERSION,
    }
    .encode(&mut request)
    .map_err(invalid)?;
    let query = call(
        bootstrap,
        &mut request[..n],
        &[],
        &mut buf,
        &mut [],
        deadline,
    )?;
    let wire = &buf[..query.bytes as usize];
    if previous.is_some_and(|s| s != query.stamp) {
        return Err(Error::AccessDenied);
    }
    let header = Header::decode(wire).map_err(invalid)?;
    let (version, count, _can_resize) = if header
        == Header::decode(&request[..n])
            .map_err(invalid)?
            .reply(sumi_proto::UNSUPPORTED)
        && wire.len() == sumi_proto::HEADER_LEN
    {
        (1, 1, false)
    } else {
        let caps = seat::Capabilities::decode(wire).map_err(invalid)?;
        (caps.version, caps.slots as usize, caps.test_resize())
    };
    let pooled = count == seat::SLOTS;
    #[cfg(feature = "desktop-tests")]
    if pooled && previous.is_none() {
        checks::saturated_reply(view, deadline, true)?;
    }
    let quota = quota_create(MAX_PAGES * count as u64)?;
    let monitor = handle_duplicate(quota, rights::READ)?;
    let n = if pooled {
        seat::Attach {
            version,
            slots: seat::SLOTS as u8,
        }
        .encode(&mut request)
    } else {
        AttachDesktop {}.encode(&mut request)
    }
    .map_err(invalid)?;
    let reply = call(
        bootstrap,
        &mut request[..n],
        &[quota],
        &mut buf,
        &mut handles,
        deadline,
    )?;
    handle_close(bootstrap)?;
    let wire = &buf[..reply.bytes as usize];
    let layout = if pooled {
        seat::Attached::decode(wire).and_then(|a| a.layout())
    } else {
        AttachedDesktop::decode(wire)
    }
    .map_err(|_| {
        let _ = debug_format(
            log,
            format_args!("registration refused: {:?}", Header::decode(wire)),
        );
        Error::Invalid
    })?;
    if reply.stamp != query.stamp || reply.handles as usize != count + 1 {
        return Err(Error::Invalid);
    }
    let end = handles[count];
    #[cfg(feature = "desktop-tests")]
    if previous.is_none() {
        checks::after(log, view, deadline)?;
    }
    let len = mapping_len(&layout).ok_or(Error::Invalid)?;
    let pages = quota_used(monitor)?;
    #[cfg(not(feature = "desktop-tests"))]
    handle_close(monitor)?;
    if pages != len.div_ceil(4096) * count as u64 {
        return Err(Error::Invalid);
    }
    let images = &handles[..count];
    #[cfg(feature = "desktop-tests")]
    if previous.is_none() {
        checks::mapping_rollback(log, images, len)?;
    }
    let addresses = map_images(images, len)?;
    for &vmo in images {
        handle_close(vmo)?;
    }
    Ok(Attachment {
        stamp: reply.stamp,
        layout,
        count,
        version,
        #[cfg(feature = "desktop-tests")]
        can_resize: _can_resize,
        pages,
        len,
        addresses,
        end,
        #[cfg(feature = "desktop-tests")]
        monitor,
    })
}

#[cfg(feature = "desktop-tests")]
impl Attachment {
    fn replace(
        self,
        log: Handle,
        view: Handle,
        event: seat::Reconfigure,
        deadline: u64,
    ) -> Result<Self, Error> {
        // The old wait was consumed by Reconfigure. No wait was rearmed
        // and no writable reference may span this operation.
        for &addr in &self.addresses[..self.count] {
            vm::unmap_range(addr, self.len)?;
        }
        handle_close(self.end)?;
        let next = attach(log, view, Some(self.stamp), deadline)?;
        let pages = quota_used(self.monitor)?;
        handle_close(self.monitor)?;
        let _ = debug_format(log, format_args!("mode retired pages={pages}"));
        if next.layout.generation == self.layout.generation
            || ![
                (event.width, event.height),
                (self.layout.width, self.layout.height),
            ]
            .contains(&(next.layout.width, next.layout.height))
            || pages != 0
        {
            return Err(Error::Invalid);
        }
        Ok(next)
    }
}

fn report_first(log: Handle, first: &mut bool, desk: &Desk) {
    if *first && desk.presentation_ready() {
        *first = false;
        let _ = debug_write(log, "desk presented");
    }
}

fn run(
    log: Handle,
    view: Handle,
    _outgoing: Option<Handle>,
    _check: Option<Handle>,
) -> Result<(), Error> {
    let deadline = deadline_after(START_NS);
    #[allow(unused_mut)]
    let mut active = attach(log, view, None, deadline)?;
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let mut buf = [0; 2048];
    let invalid = |_| Error::Invalid;
    let port = port_create()?;
    let mut desk =
        Desk::with_seat(active.layout.generation, active.count, active.version).map_err(invalid)?;
    let motion = !std::env::args().skip(1).any(|s| s == "--no-motion");
    desk.set_motion(motion);
    let mut ready = false;
    let mut adjacent = false;
    let mut first = true;
    // No display reports its refresh yet: pace a continuous stream of
    // frames to about 60 a second (Stage 1.5.4). `held` says a changed
    // scene is waiting for the pace.
    let mut pace = windowd::pace::Pace::default();
    let mut held = false;
    // Scripted login checks which of the negotiated slots reached the
    // output. Never enable per-frame logging for an ordinary session.
    let mut trace_slots = [std::env::args().skip(1).any(|s| s == "--frame-timings"); seat::SLOTS];
    let mut frames = trace_slots[0].then(windowd::slide::Frames::default);
    #[cfg(feature = "desktop-tests")]
    let mut diagnostics = checks::Diagnostics::default();

    #[cfg(feature = "desktop-tests")]
    let original = (active.layout.width, active.layout.height);
    let limits = if std::env::args().skip(1).any(|s| s == "--desktop-capacity") {
        windowd::budget::Limits::desktop()
    } else {
        windowd::budget::Limits::fixture()
    }
    .with_seat(active.pages)
    .map_err(invalid)?;
    let mut hub = hub::Hub::new(port, log, active.layout.generation, limits);
    let mut server = sumi_rt::serve::Server::new(port, _outgoing.ok_or(Error::Invalid)?)?;
    let mut seat = SeatState {
        watch: None,
        epoch: 0,
        foreground: false,
        enabled: false,
    };
    const STOP: u64 = 2;
    let own = sumi_rt::lifecycle::take();
    if let Some(h) = own {
        sumi_rt::lifecycle::watch(h, port, STOP)?;
    }
    wait_async(active.end, SIG_PEER_CLOSED | SIG_READABLE, port, SEAT)?;
    loop {
        for note in desk.drag_notes() {
            let _ = debug_format(log, format_args!("{note}"));
        }
        if desk.take_dropped(sumi_rt::clock_get()) {
            let _ = debug_write(log, "keys dropped");
        }
        #[cfg(feature = "desktop-tests")]
        if let Some(why) = desk.take_why() {
            let _ = debug_format(log, format_args!("a key did not wait: {why}"));
        }
        let Attachment {
            ref layout,
            count,
            pages,
            len,
            ref addresses,
            end,
            ..
        } = active;
        let pooled = count == seat::SLOTS;
        let until = if ready { WAIT_FOREVER } else { deadline };
        #[cfg(feature = "desktop-tests")]
        let until = {
            use windowd::mode::Mode;
            match hub.mode {
                Mode::Idle => until,
                _ if sumi_rt::clock_get() >= hub.mode.deadline() => return Err(Error::TimedOut),
                _ => hub.mode.deadline(),
            }
        };
        let until = until
            .min(hub.deadline())
            .min(desk.chooser_deadline())
            .min(desk.kept_deadline())
            .min(desk.dropped_deadline())
            .min(desk.start_deadline())
            .min(desk.pointer_deadline())
            .min(desk.pull_deadline())
            .min(pace.step(desk.sliding(), sumi_rt::clock_get))
            // A held frame keeps its wakeup, even one already due, through
            // packets that end an iteration before the frame decision.
            .min(pace.deadline(held));
        let invalid = |_| Error::Invalid;
        // Feedback and release are independent. If the matching release
        // is already queued, process it before selecting a writable slot
        // to avoid a needless full scanout switch for tiny damage. A
        // withheld release must never prevent work on the other slot.
        let wake = port_wait(
            port,
            if std::mem::take(&mut adjacent) {
                0
            } else {
                until
            },
        );
        desk.clock(sumi_rt::clock_get());
        #[cfg(feature = "desktop-tests")]
        diagnostics.wake();
        match wake {
            Err(Error::TimedOut) if ready => {}
            Err(e) => return Err(e),
            Ok(p) if p.key == STOP => {
                if own.is_some_and(|h| sumi_rt::lifecycle::on_packet(h, port, STOP).is_some()) {
                    return Ok(());
                }
            }
            Ok(p) if server.owns(p.key) => server.dispatch(
                &p,
                &mut hub::Dispatch {
                    hub: &mut hub,
                    layout,
                    desk: &mut desk,
                },
            ),
            Ok(p) if p.key != SEAT => hub.packet(&p, &mut desk, layout, &seat),
            Ok(packet) => {
                #[cfg(feature = "desktop-tests")]
                let resizing = matches!(hub.mode, windowd::mode::Mode::Requested(..));
                #[cfg(not(feature = "desktop-tests"))]
                let resizing = false;
                if !resizing && packet.data[1] & u64::from(SIG_PEER_CLOSED) != 0 {
                    return Err(Error::PeerClosed);
                }
                let mut info = MsgInfo::default();
                channel_read(end, &mut buf, &mut handles, &mut info)?;
                if info.handles != 0 || info.stamp != active.stamp {
                    return Err(Error::Invalid);
                }
                let msg = &buf[..info.bytes as usize];

                let op = Header::decode(msg).map_err(invalid)?.ordinal;
                #[cfg(feature = "desktop-tests")]
                if active.can_resize && op == seat::Reconfigure::OP {
                    let event = seat::Reconfigure::decode(msg).map_err(invalid)?;
                    hub.mode.confirm(layout, &seat, &event).map_err(invalid)?;
                    active = active.replace(log, view, event, hub.mode.deadline())?;
                    diagnostics = checks::Diagnostics::default();
                    hub.replace_seat(active.pages)?;
                    desk = Desk::with_seat(active.layout.generation, active.count, active.version)
                        .map_err(invalid)?;
                    desk.set_motion(motion);
                    seat = SeatState {
                        epoch: 0,
                        watch: None,
                        enabled: false,
                        foreground: false,
                    };
                    ready = false;
                    held = false;
                    trace_slots.fill(true);
                    wait_async(active.end, SIG_PEER_CLOSED | SIG_READABLE, port, SEAT)?;
                    continue;
                }
                wait_async(end, SIG_PEER_CLOSED | SIG_READABLE, port, SEAT)?;
                match op {
                    SeatState::OP => {
                        let state = SeatState::decode(msg).map_err(invalid)?;
                        #[cfg(feature = "desktop-tests")]
                        diagnostics.reset(&mut desk);
                        first = true;
                        hub.state(&state);
                        seat = state.clone();
                        desk.state(state).map_err(invalid)?;
                        if !ready {
                            let _ = debug_format(
                                log,
                                format_args!(
                                    "desk ready {}x{} stride {} quota {pages} pages slots={count} version={}",
                                    layout.width, layout.height, layout.stride, active.version
                                ),
                            );
                            ready = true;
                        }
                    }
                    seat::PointerDone::OP if ready && active.version == seat::POINTER_VERSION => {
                        let done = seat::PointerDone::decode(msg).map_err(invalid)?;
                        let current = desk.pointer_done(&done).map_err(invalid)?;
                        if current {
                            report_first(log, &mut first, &desk);
                        }
                        // A pure acknowledgement with no pending work can
                        // return to the port directly. Client reads, output
                        // retries, timers and mode changes all set deadlines.
                        let can_wait = current && done.presented && until == WAIT_FOREVER;
                        #[cfg(feature = "desktop-tests")]
                        let can_wait = can_wait && !diagnostics.stream.active();
                        #[cfg(feature = "desktop-tests")]
                        diagnostics.pointer_done(log, &done, current, &mut desk);
                        if can_wait && desk.pointer_settled() {
                            continue;
                        }
                    }
                    seat::Release::OP if ready && pooled => {
                        let r = seat::Release::decode(msg).map_err(invalid)?;
                        desk.release(sumi_graphics::present::Frame {
                            generation: r.generation,
                            epoch: r.epoch,
                            slot: r.slot,
                            submission: r.submission,
                        })
                        .map_err(invalid)?;
                        #[cfg(feature = "desktop-tests")]
                        diagnostics.release(log, &r);
                    }
                    op if ready
                        && ((!pooled && op == SeatShown::OP)
                            || (pooled && op == seat::Outcome::OP)
                            || (matches!(
                                active.version,
                                seat::DIRECT_VERSION | seat::POINTER_VERSION
                            ) && op == seat::DirectDone::OP)
                            || (active.version == seat::POINTER_VERSION
                                && op == seat::PostDone::OP)) =>
                    {
                        let direct = matches!(op, seat::DirectDone::OP | seat::PostDone::OP);
                        let (shown, current, _backend) = if pooled {
                            let (key, presented, start, end) = if direct {
                                let d = if op == seat::PostDone::OP {
                                    let (d, p) =
                                        seat::PostDone::decode(msg).map_err(invalid)?.parts();
                                    let _current = desk.pointer_done(&p).map_err(invalid)?;
                                    #[cfg(feature = "desktop-tests")]
                                    diagnostics.pointer_done(log, &p, _current, &mut desk);
                                    d
                                } else {
                                    seat::DirectDone::decode(msg).map_err(invalid)?
                                };
                                (d.release(), true, d.ready_ns, d.backend_ns)
                            } else {
                                let s = seat::Outcome::decode(msg).map_err(invalid)?;
                                (
                                    seat::Release {
                                        generation: s.generation,
                                        epoch: s.epoch,
                                        slot: s.slot,
                                        submission: s.submission,
                                    },
                                    s.presented,
                                    s.copy_ns,
                                    s.backend_ns,
                                )
                            };
                            let frame = sumi_graphics::present::Frame {
                                generation: key.generation,
                                epoch: key.epoch,
                                slot: key.slot,
                                submission: key.submission,
                            };
                            let current = if direct {
                                let current = desk.direct_done(frame).map_err(invalid)?;
                                #[cfg(feature = "desktop-tests")]
                                diagnostics.release(log, &key);
                                current
                            } else {
                                desk.outcome(frame, presented).map_err(invalid)?
                            };
                            let first_use = current
                                && presented
                                && std::mem::take(&mut trace_slots[key.slot as usize]);
                            if first_use
                                || (cfg!(feature = "desktop-tests")
                                    && (key.submission == 1 || key.submission.is_multiple_of(256)))
                            {
                                let clock = if direct { "ready_ns" } else { "copy_ns" };
                                let _ = debug_format(
                                    log,
                                    format_args!(
                                        "seat generation={} epoch={} submission={} slot={} {clock}={start} backend_ns={end}",
                                        key.generation, key.epoch, key.submission, key.slot
                                    ),
                                );
                            }
                            (
                                SeatShown {
                                    submission: key.submission,
                                    presented,
                                    time_ns: start,
                                },
                                current,
                                Some(end),
                            )
                        } else {
                            let shown = SeatShown::decode(msg).map_err(invalid)?;
                            let current = desk.shown(shown.clone()).map_err(invalid)?;
                            (shown, current, None)
                        };
                        // Only the backend clock acknowledges completion.
                        // A direct image has no intermediate seat copy.
                        let mut completed = shown.clone();
                        completed.time_ns = _backend.unwrap_or(shown.time_ns);
                        hub.shown(&completed, current, &desk, &seat);
                        #[cfg(feature = "desktop-tests")]
                        diagnostics.outcome(&shown, pooled, current);
                        if current {
                            desk.seen_at(completed.time_ns);
                            report_first(log, &mut first, &desk);
                            #[cfg(feature = "desktop-tests")]
                            diagnostics.complete(log, &shown, direct, _backend, &mut desk);
                            if pooled && !direct && desk.next_slot().is_some() {
                                adjacent = true;
                                continue;
                            }
                        }
                    }
                    SeatInput::OP if ready => {
                        let batch = SeatInput::decode(msg).map_err(invalid)?;
                        if !desk.accepts(batch.epoch) {
                            continue;
                        }
                        #[cfg(feature = "desktop-tests")]
                        diagnostics.received_input();
                        #[cfg(feature = "desktop-tests")]
                        if !matches!(hub.mode, windowd::mode::Mode::Idle) {
                            continue;
                        }
                        #[cfg(feature = "desktop-tests")]
                        if active.can_resize
                            && hub.can_resize()
                            && desk.idle()
                            && !diagnostics.stream.active()
                            && !diagnostics.pipeline.active()
                            && seat.watch.is_none()
                            && checks::press(&batch, 0x45)
                        {
                            let q = hub
                                .mode
                                .request(layout, &seat, original, deadline_after(START_NS))
                                .map_err(invalid)?;
                            let n = q.encode(&mut buf).map_err(invalid)?;
                            channel_write(end, &buf[..n], &[])?;
                            let _ = debug_format(
                                log,
                                format_args!("mode request {}x{}", q.width, q.height),
                            );
                            continue;
                        }
                        #[cfg(feature = "desktop-tests")]
                        if let Some(check) = _check {
                            checks::fault(&batch, check, log)?;
                        }
                        #[cfg(feature = "desktop-tests")]
                        if !hub.occupied() && diagnostics.input(log, &mut desk, &batch, layout) {
                            let _ = debug_write(log, "test detach");
                            handle_close(end)?;
                            return Ok(());
                        }
                        #[cfg(feature = "desktop-tests")]
                        let allow_controls =
                            !desk.menu_open() && desk.chooser_deadline() == WAIT_FOREVER;
                        #[cfg(feature = "desktop-tests")]
                        let empty = desk.front().is_none();
                        hub.route(desk.seat_input(layout, &batch));
                        #[cfg(feature = "desktop-tests")]
                        if empty {
                            desk.forget_loss();
                        }
                        #[cfg(feature = "desktop-tests")]
                        hub.input(
                            &batch,
                            &server,
                            desk.front(),
                            allow_controls
                                && !desk.menu_open()
                                && desk.chooser_deadline() == WAIT_FOREVER,
                            &mut desk,
                        );
                    }
                    _ => return Err(Error::Invalid),
                }
            }
        }
        // Decided again below. The paths that skip the decision from here on
        // wait for a mode change, a cursor retry or a slot release, and must
        // not spin on a held frame's wakeup once it is due.
        held = false;
        #[cfg(feature = "desktop-tests")]
        if matches!(hub.mode, windowd::mode::Mode::Requested(..)) {
            continue;
        }
        #[cfg(feature = "desktop-tests")]
        hub.barrier(false)?;
        if let Some(route) = desk.expire_chooser(sumi_rt::clock_get()) {
            hub.route(vec![route]);
        }
        if desk.start_turn(layout, sumi_rt::clock_get()).is_some()
            && let Some(conn) = hub.sheet()
        {
            // Its broker sees the end of the connection, and starts another one.
            let _ = debug_write(log, "sheet drew nothing for 3 s");
            let mut dispatch = hub::Dispatch {
                hub: &mut hub,
                layout,
                desk: &mut desk,
            };
            server.close(conn, &mut dispatch);
        }
        if let Some(route) = desk.take_launcher_begin() {
            hub.route(vec![route]);
        }
        hub.step(&mut desk, layout, &seat);
        // The step above told a new window that it has the focus, so the
        // keys that waited for it can follow. Send them in this turn.
        if let Some(route) = desk.take_kept(sumi_rt::clock_get()) {
            hub.route(vec![route]);
            hub.step(&mut desk, layout, &seat);
        }
        let shown = [
            ("sheet", desk.take_sheet_shown()),
            ("launcher", desk.take_launcher_shown()),
        ];
        for (what, took) in shown {
            if let Some(took) = took.filter(|_| frames.is_some()) {
                let took = took / 1_000_000;
                let _ = debug_format(log, format_args!("{what} shown after {took} ms"));
            }
        }
        #[cfg(feature = "desktop-tests")]
        diagnostics.stream.next(log, &mut desk, layout)?;
        #[cfg(feature = "desktop-tests")]
        diagnostics.pipeline.next(&mut desk);
        // Exercises that measure capacity run unpaced.
        #[cfg(feature = "desktop-tests")]
        let paced = diagnostics.paced();
        #[cfg(not(feature = "desktop-tests"))]
        let paced = true;
        let mut send = |desk: &mut Desk, image: Option<(u8, SeatDamage)>| {
            let submit = if let Some((slot, frame)) = image {
                #[cfg(feature = "desktop-tests")]
                diagnostics.stream.submit(&frame);
                #[cfg(feature = "desktop-tests")]
                diagnostics.pipeline.submit(&frame);
                hub.submitted(&frame, desk);
                if !pooled {
                    let n = frame.encode(&mut buf).map_err(invalid)?;
                    return channel_write(end, &buf[..n], &[]);
                }
                Some(seat::Submit {
                    generation: layout.generation,
                    epoch: frame.epoch,
                    slot,
                    submission: frame.submission,
                    damage: frame.damage,
                })
            } else {
                None
            };
            desk.send_update(submit, &mut buf, sumi_rt::clock_get, |wire, _pointer| {
                #[cfg(feature = "desktop-tests")]
                let sent = _pointer.map(|serial| (serial, sumi_rt::clock_get()));
                channel_write(end, wire, &[])?;
                #[cfg(feature = "desktop-tests")]
                if let Some((serial, sent)) = sent {
                    diagnostics.pointer_sent(serial, sent);
                }
                Ok(())
            })
        };
        // A cursor never waits for a slot. Retry a blocked cursor before
        // making an irrevocable image reservation on the same channel.
        let slot = desk.next_slot();
        if slot.is_none() || desk.pointer_deadline() != u64::MAX {
            send(&mut desk, None)?;
            if desk.pointer_deadline() != u64::MAX {
                continue;
            }
        }
        let Some(slot) = slot else {
            continue;
        };
        let now = sumi_rt::clock_get();
        held = paced && !pace.ready(now) && desk.changed(layout);
        if held {
            // The cursor plane is not paced.
            send(&mut desk, None)?;
            continue;
        }
        #[cfg(feature = "desktop-tests")]
        let snapshot = sumi_rt::clock_get();
        // SAFETY: this is a checked mapping of the negotiated size. The
        // lease is writable, no reference survives this call, and no
        // further writes are made before the matching release.
        let pixels = unsafe {
            std::slice::from_raw_parts_mut(addresses[slot as usize] as *mut u32, len as usize / 4)
        };
        if let Some(frame) = desk.paint_slot(layout, slot, pixels).map_err(invalid)? {
            pace.painted(now);
            let told = frames
                .as_mut()
                .and_then(|f| f.painted(desk.sliding(), now, sumi_rt::clock_get()));
            #[cfg(feature = "desktop-tests")]
            let offered = sumi_graphics::present::Frame {
                generation: layout.generation,
                epoch: frame.epoch,
                submission: frame.submission,
                slot,
            };
            send(&mut desk, Some((slot, frame)))?;
            if let Some(slide) = told {
                let _ = debug_format(log, format_args!("{slide}"));
            }
            #[cfg(feature = "desktop-tests")]
            {
                diagnostics.offered(log, offered, snapshot);
                hub.barrier(true)?;
            }
        } else {
            send(&mut desk, None)?;
            #[cfg(feature = "desktop-tests")]
            {
                diagnostics.no_submission(log, &desk);
                // A repeat resize can only start once the new first frame
                // has both an authoritative outcome and a safe release.
                if desk.empty_presented() && hub.mode.presented() {
                    let _ = debug_format(
                        log,
                        format_args!(
                            "mode ready {}x{} slots={count}",
                            layout.width, layout.height
                        ),
                    );
                }
            }
        }
        // The pipelined exercise makes its next change as soon as a slot
        // is free, without waiting for the device's reply.
        #[cfg(feature = "desktop-tests")]
        if ready && diagnostics.pipeline.wants_slot(&desk) {
            adjacent = true;
        }
    }
}
