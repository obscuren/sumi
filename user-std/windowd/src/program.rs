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
    let quota = quota_create(MAX_PAGES)?;
    let monitor = handle_duplicate(quota, rights::READ)?;
    let mut buf = [0; 2048];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let mut request = [0; 32];
    let n = AttachDesktop {}
        .encode(&mut request)
        .map_err(|_| Error::Invalid)?;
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
    let layout = AttachedDesktop::decode(wire).map_err(|_| {
        let _ = debug_format(
            log,
            format_args!("registration refused: {:?}", Header::decode(wire)),
        );
        Error::Invalid
    })?;
    if reply.handles as usize != AttachedDesktop::HANDLES {
        return Err(Error::Invalid);
    }
    let (vmo, end) = (handles[0], handles[1]);
    #[cfg(feature = "desktop-tests")]
    checks::after(log, view, deadline)?;
    let len = mapping_len(&layout).ok_or(Error::Invalid)?;
    let pages = quota_used(monitor)?;
    if pages != len.div_ceil(4096) {
        return Err(Error::Invalid);
    }
    let addr = vm::map_anywhere(vmo, len, MAP_WRITE)?;
    handle_close(vmo)?;
    // SAFETY: this is our checked, page-aligned, writable mapping until
    // process exit. Only this thread writes it. dispd uses vmo_read.
    let pixels =
        unsafe { std::slice::from_raw_parts_mut(addr as usize as *mut u32, len as usize / 4) };
    let port = port_create()?;
    let mut desk = Desk::default();
    let mut ready = false;
    let mut first = true;
    #[cfg(feature = "desktop-tests")]
    let mut diagnostics = checks::Diagnostics::default();

    let mut hub = hub::Hub::new(port, log, layout.generation);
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
                                    "desk ready {}x{} stride {} quota {pages} pages",
                                    layout.width, layout.height, layout.stride
                                ),
                            );
                            ready = true;
                        }
                    }
                    SeatShown::OP if ready => {
                        let shown = SeatShown::decode(msg).map_err(invalid)?;
                        #[cfg(feature = "desktop-tests")]
                        let end = shown.time_ns;
                        let current = desk.shown(shown.clone()).map_err(invalid)?;
                        hub.shown(&shown, current);
                        if current {
                            if first {
                                first = false;
                                let _ = debug_write(log, "desk presented");
                            }
                            #[cfg(feature = "desktop-tests")]
                            diagnostics.complete(log, end, &mut desk);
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
        if let Some(frame) = desk.paint(&layout, pixels).map_err(invalid)? {
            let n = frame.encode(&mut buf).map_err(invalid)?;
            // One outstanding submission. A failed send retires this seat.
            #[cfg(feature = "desktop-tests")]
            diagnostics.stream.submit(&frame);
            hub.submitted(&frame, &desk);
            channel_write(end, &buf[..n], &[])?;
            #[cfg(feature = "desktop-tests")]
            hub.barrier(true)?;
        } else {
            #[cfg(feature = "desktop-tests")]
            diagnostics.no_submission(&desk);
        }
    }
}
