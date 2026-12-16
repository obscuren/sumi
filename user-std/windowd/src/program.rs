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

fn run(
    log: Handle,
    view: Handle,
    _outgoing: Option<Handle>,
    _check: Option<Handle>,
) -> Result<(), Error> {
    let deadline = deadline_after(START_NS);
    let (bootstrap, _) = ns::open_wait(view, PATH, 0, deadline).map_err(|status| {
        let _ = debug_format(log, format_args!("desktop open failed: {status}"));
        Error::AccessDenied
    })?;
    #[cfg(feature = "desktop-tests")]
    checks::before(view, bootstrap, deadline)?;
    let mut buf = [0; 2048];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let mut request = [0; 32];
    let invalid = |_| Error::Invalid;
    // Query before transferring a quota. Older dispd explicitly answers
    // unknown bootstrap ordinals with UNSUPPORTED.
    let n = seat::Query {
        min: seat::VERSION,
        max: seat::VERSION,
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
    let header = Header::decode(wire).map_err(invalid)?;
    let count = if header.ordinal == seat::Query::OP
        && header.status == sumi_proto::UNSUPPORTED
        && wire.len() == sumi_proto::HEADER_LEN
    {
        1
    } else {
        seat::Capabilities::decode(wire).map_err(invalid)?.slots as usize
    };
    let pooled = count == seat::SLOTS;
    #[cfg(feature = "desktop-tests")]
    if pooled {
        checks::saturated_reply(view, deadline, true)?;
    }
    let quota = quota_create(MAX_PAGES * count as u64)?;
    let monitor = handle_duplicate(quota, rights::READ)?;
    let n = if pooled {
        seat::Attach {
            version: seat::VERSION,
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
    checks::after(log, view, deadline)?;
    let len = mapping_len(&layout).ok_or(Error::Invalid)?;
    let pages = quota_used(monitor)?;
    handle_close(monitor)?;
    if pages != len.div_ceil(4096) * count as u64 {
        return Err(Error::Invalid);
    }
    let mut addresses = [0; seat::SLOTS];
    for (addr, &vmo) in addresses.iter_mut().zip(&handles[..count]) {
        *addr = vm::map_anywhere(vmo, len, MAP_WRITE)?;
        handle_close(vmo)?;
    }
    let port = port_create()?;
    let mut desk = Desk::with_pool(layout.generation, count).map_err(invalid)?;
    let mut ready = false;
    let mut first = true;
    // Scripted login checks which of the negotiated slots reached the
    // output. Never enable per-frame logging for an ordinary session.
    let mut trace_slots =
        [std::env::args().nth(1).as_deref() == Some("--frame-timings"); seat::SLOTS];
    #[cfg(feature = "desktop-tests")]
    let mut diagnostics = checks::Diagnostics::default();

    let limits = windowd::budget::Limits::for_seat(pages).map_err(invalid)?;
    let mut hub = hub::Hub::new(port, log, layout.generation, limits);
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
    wait_async(end, SIG_PEER_CLOSED | SIG_READABLE, port, SEAT)?;
    loop {
        let until = if ready { WAIT_FOREVER } else { deadline };
        let until = until.min(hub.deadline()).min(desk.chooser_deadline());
        let invalid = |_| Error::Invalid;
        let wake = port_wait(port, until);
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
                    layout: &layout,
                    desk: &mut desk,
                },
            ),
            Ok(p) if p.key != SEAT => hub.packet(&p, &mut desk, &layout, &seat),
            Ok(packet) => {
                if packet.key != SEAT || packet.data[1] & u64::from(SIG_PEER_CLOSED) != 0 {
                    return Err(Error::PeerClosed);
                }
                let mut info = MsgInfo::default();
                channel_read(end, &mut buf, &mut handles, &mut info)?;
                wait_async(end, SIG_PEER_CLOSED | SIG_READABLE, port, SEAT)?;
                if info.handles != 0 || info.stamp != reply.stamp {
                    return Err(Error::Invalid);
                }
                let msg = &buf[..info.bytes as usize];

                match Header::decode(msg).map_err(invalid)?.ordinal {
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
                                    "desk ready {}x{} stride {} quota {pages} pages slots={count}",
                                    layout.width, layout.height, layout.stride
                                ),
                            );
                            ready = true;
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
                    }
                    op if ready
                        && op
                            == if pooled {
                                seat::Outcome::OP
                            } else {
                                SeatShown::OP
                            } =>
                    {
                        let (shown, current, _backend) = if pooled {
                            let s = seat::Outcome::decode(msg).map_err(invalid)?;
                            let current = desk
                                .outcome(
                                    sumi_graphics::present::Frame {
                                        generation: s.generation,
                                        epoch: s.epoch,
                                        slot: s.slot,
                                        submission: s.submission,
                                    },
                                    s.presented,
                                )
                                .map_err(invalid)?;
                            let first_use = current
                                && s.presented
                                && std::mem::take(&mut trace_slots[s.slot as usize]);
                            if first_use
                                || (cfg!(feature = "desktop-tests")
                                    && (s.submission == 1 || s.submission.is_multiple_of(256)))
                            {
                                let _ = debug_format(
                                    log,
                                    format_args!(
                                        "seat generation={} epoch={} submission={} slot={} copy_ns={} backend_ns={}",
                                        s.generation,
                                        s.epoch,
                                        s.submission,
                                        s.slot,
                                        s.copy_ns,
                                        s.backend_ns
                                    ),
                                );
                            }
                            (
                                SeatShown {
                                    submission: s.submission,
                                    presented: s.presented,
                                    time_ns: s.copy_ns,
                                },
                                current,
                                Some(s.backend_ns),
                            )
                        } else {
                            let shown = SeatShown::decode(msg).map_err(invalid)?;
                            let current = desk.shown(shown.clone()).map_err(invalid)?;
                            (shown, current, None)
                        };
                        hub.shown(&shown, current);
                        if current {
                            if first {
                                first = false;
                                let _ = debug_write(log, "desk presented");
                            }
                            #[cfg(feature = "desktop-tests")]
                            diagnostics.complete(log, &shown, _backend, &mut desk);
                        }
                    }
                    SeatInput::OP if ready => {
                        let batch = SeatInput::decode(msg).map_err(invalid)?;
                        if !desk.accepts(batch.epoch) {
                            continue;
                        }
                        #[cfg(feature = "desktop-tests")]
                        if let Some(check) = _check {
                            checks::fault(&batch, check, log)?;
                        }
                        #[cfg(feature = "desktop-tests")]
                        if !hub.occupied() && diagnostics.input(log, &mut desk, &batch, &layout) {
                            let _ = debug_write(log, "test detach");
                            handle_close(end)?;
                            return Ok(());
                        }
                        #[cfg(feature = "desktop-tests")]
                        let allow_controls =
                            !desk.menu_open() && desk.chooser_deadline() == WAIT_FOREVER;
                        hub.route(desk.input(&layout, &batch));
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
        #[cfg(feature = "desktop-tests")]
        hub.barrier(false)?;
        if let Some(route) = desk.expire_chooser(sumi_rt::clock_get()) {
            hub.route(vec![route]);
        }
        hub.step(&mut desk, &layout, &seat);
        #[cfg(feature = "desktop-tests")]
        diagnostics.stream.next(&mut desk, &layout)?;
        let Some(slot) = desk.next_slot() else {
            continue;
        };
        // SAFETY: this is a checked mapping of the negotiated size. The
        // lease is writable, no reference survives this call, and no
        // further writes are made before the matching release.
        let pixels = unsafe {
            std::slice::from_raw_parts_mut(addresses[slot as usize] as *mut u32, len as usize / 4)
        };
        if let Some(frame) = desk.paint_slot(&layout, slot, pixels).map_err(invalid)? {
            #[cfg(feature = "desktop-tests")]
            diagnostics.stream.submit(&frame);
            hub.submitted(&frame, &desk);
            let n = if pooled {
                seat::Submit {
                    generation: layout.generation,
                    epoch: frame.epoch,
                    slot,
                    submission: frame.submission,
                    damage: frame.damage,
                }
                .encode(&mut buf)
            } else {
                frame.encode(&mut buf)
            }
            .map_err(invalid)?;
            // A failed send retires the entire attachment.
            channel_write(end, &buf[..n], &[])?;
            #[cfg(feature = "desktop-tests")]
            hub.barrier(true)?;
        } else {
            #[cfg(feature = "desktop-tests")]
            diagnostics.no_submission(&desk);
        }
    }
}
