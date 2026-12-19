//! Modern PCI VirtIO GPU. No namespace or rendering policy. Only dispd's
//! view contains the GPU node. The server serializes all queue ownership.
#![no_std]
#![no_main]
extern crate alloc;
#[cfg(feature = "desktop-tests")]
mod fault;
mod present;
mod resources;
mod transport;
use alloc::{vec, vec::Vec};
#[cfg(feature = "desktop-tests")]
use fault::{Fault, Injection};
use present::{Barrier, Metrics, Motion, Present};
use resources::{Failure, Resource, SEAT, Seat, Vmo};
use sumi_proto::{
    BAD_MESSAGE, BUSY, CANCELLED, NOT_FOUND, OK, Status, UNAVAILABLE, UNSUPPORTED,
    device::Bus,
    dir,
    header::Header,
    kind,
    scanout::{
        CAP_CURSOR, CAP_MODE, Command, Mode,
        pool::{CAP_PAIR, CAP_POOL, CAP_POST, Caps as PoolCaps, Request, SLOTS, is_pool},
    },
    screen::Rect,
};
use sumi_rt::{
    Error, Handle, MsgInfo, Stamp, WAIT_FOREVER, bootstrap, clock_get, debug_format, debug_write,
    driver::{holds_no_namespace, raise_priority, take_device},
    handle_close, lifecycle, port_create, port_wait,
    serve::{Handler, OpenRequest, Reply, STOP_KEY, Server},
};
use sumi_virtio::gpu::scanout::Regions;
use sumi_virtio::{
    gpu::{
        CONTROL, CURSOR, GET_DISPLAY_INFO, SET_SCANOUT, TRANSFER, UPDATE_CURSOR,
        scanout::{Flow, Pool},
    },
    pci::Caps,
};
use transport::{COMMAND_TIMEOUT, IRQ_KEY, Transport};

struct Driver<'a> {
    io: Transport<'a>,
    log: Handle,
    node: Option<u64>,
    client: Option<(u64, Stamp)>,
    mode: Option<(Mode, Resource)>,
    cursor: Option<(Resource, u32, u32)>,
    queried: bool,
    last_generation: u64,
    seat: Option<Seat>,
    selected: Option<u32>,
    flow: Flow,
    present: Option<Present>,
    movement: Option<Header>,
    queued_move: Option<Motion>,
    barrier: Option<Barrier>,
    metrics: Metrics,
    report: Option<present::Report>,
}

fn region(Rect { x, y, w, h }: Rect) -> [u32; 4] {
    [x, y, w, h]
}

impl Driver<'_> {
    fn submit_seat(
        &mut self,
        header: Header,
        generation: u64,
        epoch: u64,
        submission: u64,
        slot: u8,
        damage: Regions,
    ) -> Result<(), Failure> {
        let seat = self.seat.as_mut().ok_or(Failure::Refused(BAD_MESSAGE))?;
        let damage = seat
            .state
            .submit_regions(generation, epoch, submission, slot, damage)
            .map_err(|_| Failure::Refused(BAD_MESSAGE))?;
        let mode = seat.mode;
        self.begin_present(header, SEAT[usize::from(slot)], mode, damage)?;
        #[cfg(feature = "scanout-trace")]
        self.trace_submission(generation, epoch, submission);
        Ok(())
    }

    fn check_display(&self, r: [u32; 12]) -> Result<(), Error> {
        if r[10] == 0 || r[8] == 0 || r[9] == 0 {
            return Err(Error::Invalid);
        }
        let _ = debug_format(
            self.log,
            format_args!("scanout 0 connected {}x{}", r[8], r[9]),
        );
        Ok(())
    }

    fn pool_request(
        &mut self,
        header: Header,
        req: Request,
        vmos: Vec<Vmo>,
    ) -> Result<Option<Reply>, Failure> {
        let mode = self.mode.as_ref().ok_or(Failure::Refused(BAD_MESSAGE))?.0;
        if !self.queried && req != Request::Query {
            return Err(Failure::Refused(BAD_MESSAGE));
        }
        // No queued admission may delay a generation barrier. The driver
        // invalidates the epoch immediately, then drains both rings.
        match req {
            Request::Barrier { generation, epoch } => {
                self.seat
                    .as_mut()
                    .ok_or(Failure::Refused(BAD_MESSAGE))?
                    .state
                    .barrier(generation, epoch)
                    .map_err(|_| Failure::Refused(BAD_MESSAGE))?;
                self.begin_barrier(header)?;
                return Ok(None);
            }
            _ if self.present.is_some() || self.movement.is_some() => {
                return Err(Failure::Refused(BUSY));
            }
            Request::Query => {
                let bytes = PoolCaps::new(mode)
                    .encode(&header)
                    .map_err(Failure::Refused)?;
                self.queried = true;
                return Ok(Some(Reply {
                    bytes: bytes.to_vec(),
                    handles: Vec::new(),
                }));
            }
            Request::TestMode(m) => {
                self.test_mode(m)?;
            }
            Request::Import { generation, mode } => {
                let pair = vmos.try_into().map_err(|_| Failure::Refused(BAD_MESSAGE))?;
                self.import(generation, mode, pair)?;
            }
            Request::Submit {
                generation,
                epoch,
                submission,
                slot,
                damage,
            } => {
                self.submit_seat(
                    header,
                    generation,
                    epoch,
                    submission,
                    slot,
                    Regions::one(region(damage)),
                )?;
                return Ok(None);
            }
            Request::Pair {
                generation,
                epoch,
                submission,
                slot,
                damage: [a, b],
            }
            | Request::Post {
                generation,
                epoch,
                submission,
                slot,
                damage: [a, b],
                ..
            } => {
                let motion = if let Request::Post { x, y, .. } = req {
                    let (x, y) = (u32::from(x), u32::from(y));
                    self.check_cursor(x, y)?;
                    if self.cursor.is_none() {
                        return Err(Failure::Refused(BAD_MESSAGE));
                    }
                    Some((x, y))
                } else {
                    None
                };
                self.submit_seat(
                    header,
                    generation,
                    epoch,
                    submission,
                    slot,
                    Regions {
                        first: region(a),
                        second: (a != b).then_some(region(b)),
                    },
                )?;
                if let Some((x, y)) = motion {
                    self.join_motion(x, y)?;
                }
                return Ok(None);
            }
            Request::Retire { generation } => {
                let seat = self.seat.as_ref().ok_or(Failure::Refused(BAD_MESSAGE))?;
                if generation != seat.state.generation() {
                    return Err(Failure::Refused(BAD_MESSAGE));
                }
                if seat.state.active() {
                    return Err(Failure::Refused(BUSY));
                }
                self.retire()?;
            }
        }
        Ok(Some(Reply::status(&header, OK)))
    }

    fn command(
        &mut self,
        header: Header,
        msg: &[u8],
        mut vmos: Vec<Vmo>,
    ) -> Result<Option<Reply>, Failure> {
        if self.barrier.is_some()
            || self
                .present
                .as_ref()
                .is_some_and(|job| job.header.txid == header.txid)
            || self.movement.is_some_and(|m| m.txid == header.txid)
            || self
                .queued_move
                .as_ref()
                .is_some_and(|m| m.header.txid == header.txid)
        {
            return Err(Failure::Refused(BUSY));
        }
        #[cfg(feature = "desktop-tests")]
        if let Some(fault) = Fault::from_ordinal(header.ordinal) {
            fault
                .decode_request(msg, vmos.len())
                .map_err(Failure::Refused)?;
            if !self.queried {
                return Err(Failure::Refused(BAD_MESSAGE));
            }
            if self.seat.is_some()
                || self.io.deadline().is_some()
                || self.io.injection != Injection::Idle
            {
                return Err(Failure::Refused(BUSY));
            }
            self.io.injection = Injection::Armed(fault);
            return Ok(Some(Reply::status(&header, OK)));
        }
        if is_pool(header.ordinal) {
            let req = Request::decode(msg, vmos.len()).map_err(Failure::Refused)?;
            return self.pool_request(header, req, vmos);
        }
        let cmd = Command::decode(msg, vmos.len()).map_err(Failure::Refused)?;
        if (self.movement.is_some() || self.present.is_some())
            && (self.flow.joined() || !matches!(cmd, Command::Move { visible: true, .. }))
        {
            return Err(Failure::Refused(BUSY));
        }
        match cmd {
            Command::SetMode(m) => {
                self.set_mode(m, vmos.pop().ok_or(Failure::Refused(BAD_MESSAGE))?)?;
                let mut bytes = vec![0; 20];
                header
                    .reply(OK)
                    .encode(&mut bytes)
                    .map_err(Failure::Refused)?;
                bytes[16..].copy_from_slice(
                    &(CAP_MODE | CAP_CURSOR | CAP_POOL | CAP_PAIR | CAP_POST).to_le_bytes(),
                );
                return Ok(Some(Reply {
                    bytes,
                    handles: Vec::new(),
                }));
            }
            Command::Present(damage) => {
                if self.seat.as_ref().is_some_and(|seat| seat.state.active()) {
                    return Err(Failure::Refused(BUSY));
                }
                let (mode, image) = self.mode.as_ref().ok_or(Failure::Refused(BAD_MESSAGE))?;
                if !mode.contains(damage) {
                    return Err(Failure::Refused(BAD_MESSAGE));
                }
                self.begin_present(header, image.id, *mode, Regions::one(region(damage)))?;
                return Ok(None);
            }
            Command::Cursor { x, y, hot_x, hot_y } => {
                self.check_cursor(x, y)?;
                self.upload(
                    vmos.pop().ok_or(Failure::Refused(BAD_MESSAGE))?,
                    x,
                    y,
                    hot_x,
                    hot_y,
                )?;
            }
            Command::Move { x, y, visible } => {
                self.check_cursor(x, y)?;
                if self.cursor.is_none() {
                    return Err(Failure::Refused(BAD_MESSAGE));
                }
                if visible {
                    let motion = Motion::new(header, x, y);
                    if self.movement.is_some() {
                        // Keep only the latest unissued position. Answer
                        // the superseded txid on the same connection.
                        return Ok(self
                            .queued_move
                            .replace(motion)
                            .map(|old| Reply::status(&old.header, CANCELLED)));
                    }
                    self.begin_move(motion)?;
                    return Ok(None);
                }
                self.clear_cursor()?;
            }
            Command::Disable => self.disable()?,
        }
        Ok(Some(Reply::status(&header, OK)))
    }

    fn check_cursor(&self, x: u32, y: u32) -> Result<(), Failure> {
        if self
            .mode
            .as_ref()
            .is_some_and(|(m, _)| x < m.width && y < m.height)
        {
            Ok(())
        } else {
            Err(Failure::Refused(BAD_MESSAGE))
        }
    }

    fn serve(
        &mut self,
        port: Handle,
        server: &mut Server,
        own: Option<Handle>,
    ) -> Result<(), Error> {
        if let Some(h) = own {
            lifecycle::watch(h, port, STOP_KEY)?;
        }
        self.io.arm(port)?;
        let mut stopping = false;
        loop {
            let until = match (self.io.next_wake()?, self.report_due()) {
                (Some(a), Some(b)) => a.min(b),
                (Some(a), None) | (None, Some(a)) => a,
                (None, None) if stopping => return Ok(()),
                (None, None) => WAIT_FOREVER,
            };
            let packet = match port_wait(port, until) {
                Ok(p) => p,
                Err(Error::TimedOut) => {
                    let now = clock_get();
                    // A due report is written even while a later command is
                    // with the device. Only traced frames (the first and every
                    // 256th) are held, for `REPORT_DELAY`, so that command is
                    // in practice an untraced one.
                    if self.report_due().is_some_and(|d| now >= d) {
                        self.flush_report();
                    }
                    match self.io.deadline() {
                        // No command is pending: nothing timed out.
                        None => continue,
                        Some(d) if now < d => {
                            #[cfg(feature = "desktop-tests")]
                            self.io.injection.timed_recheck();
                            self.progress(server)?;
                            continue;
                        }
                        Some(_) => return Err(Error::TimedOut),
                    }
                }
                Err(e) => return Err(e),
            };
            match (packet.key, own) {
                (STOP_KEY, Some(h)) => {
                    if lifecycle::read_stop(h).is_some() {
                        stopping = true;
                        self.client = None;
                    } else {
                        lifecycle::watch(h, port, STOP_KEY)?;
                    }
                }
                (IRQ_KEY, _) => {
                    self.io.acknowledge()?;
                    self.progress(server)?;
                    self.io.arm(port)?;
                }
                _ if !stopping && server.owns(packet.key) => server.dispatch(&packet, self),
                _ => {}
            }
            // Catch a completion racing acknowledgement and rearm, or one
            // already visible immediately after publishing the descriptor.
            self.progress(server)?;
        }
    }

    fn failed(&self, err: Error) -> ! {
        let _ = debug_format(self.log, format_args!("scanout failed {err:?}, resetting"));
        // No further commands or unpins after a failed fence. devd also
        // disables bus mastering before the process pins can be released.
        let _ = self.io.reset();
        sumi_rt::exit(3)
    }
}

impl Handler for Driver<'_> {
    fn open(&mut self, o: &OpenRequest<'_>) -> Result<u32, Status> {
        let node = o.flags & dir::NODE != 0;
        match o.from {
            None if node && o.path == "gpu" => self.node = Some(o.conn),
            Some(n) if !node && Some(n) == self.node && o.path.is_empty() => {
                if self.client.is_some() || self.io.deadline().is_some() {
                    return Err(BUSY);
                }
                let stamp = o.on_behalf_of.copied().ok_or(UNAVAILABLE)?;
                self.client = Some((o.conn, stamp));
                self.last_generation = 0;
            }
            _ => return Err(NOT_FOUND),
        }
        Ok(kind::SERVICE)
    }

    fn request(
        &mut self,
        conn: u64,
        msg: &[u8],
        info: &MsgInfo,
        handles: &[Handle],
    ) -> Option<Reply> {
        // Own every received handle even when header parsing fails.
        let received = handles.iter().copied().map(Vmo).collect();
        let header = Header::decode(msg).ok()?;
        if self.client != Some((conn, info.stamp)) {
            return Some(Reply::status(&header, UNAVAILABLE));
        }
        self.io.begin_setup();
        match self.command(header, msg, received) {
            Ok(reply) => reply,
            Err(Failure::Refused(status)) => Some(Reply::status(&header, status)),
            Err(Failure::Lost(err)) => self.failed(err),
        }
    }

    fn closed(&mut self, conn: u64) {
        if self.node == Some(conn) {
            self.node = None
        }
        if self.client.is_some_and(|(id, _)| id == conn) {
            // Progress retires all resources only after both queues drain.
            self.client = None;
            #[cfg(feature = "desktop-tests")]
            self.io.injection.disarm();
        }
    }
}

fn run(mut boot: sumi_rt::Bootstrap, log: Handle) -> Result<(), Error> {
    if !holds_no_namespace(&mut boot) {
        return Err(Error::AccessDenied);
    }
    let outgoing = boot.take("outgoing").ok_or(Error::Invalid)?;
    let (info, handles) = take_device(&mut boot)?;
    let Bus::Pci {
        vendor: 0x1af4,
        device: 0x1050,
        bdf: 0x30,
        config,
        ..
    } = info.bus
    else {
        return Err(Error::Invalid);
    };
    let caps = Caps::parse(|off| config[usize::from(off / 4)]).map_err(|_| Error::Invalid)?;
    let bars = transport::map(&info, &handles)?;
    let io = Transport::new(&info, &handles, caps, &bars, log)?;
    let mut driver = Driver {
        io,
        log,
        node: None,
        client: None,
        mode: None,
        cursor: None,
        queried: false,
        last_generation: 0,
        seat: None,
        selected: None,
        flow: Flow::default(),
        barrier: None,
        present: None,
        movement: None,
        queued_move: None,
        metrics: Metrics::default(),
        report: None,
    };
    if let Err(e) = driver
        .io
        .submit(GET_DISPLAY_INFO, &[])
        .and_then(|r| driver.check_display(r))
    {
        driver.failed(e);
    }
    let _ = raise_priority();
    let port = port_create()?;
    let mut server = Server::new(port, outgoing)?;
    server.set_log(log);
    if let Err(e) = driver
        .serve(port, &mut server, lifecycle::take())
        .and_then(|_| driver.disable())
    {
        driver.failed(e);
    }
    driver.io.reset()
}
#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return 1;
    };
    match run(boot, log) {
        Ok(()) => {
            let _ = debug_write(log, "scanout stopped");
            0
        }
        Err(e) => {
            let _ = debug_format(log, format_args!("virtio GPU error {e:?}"));
            1
        }
    }
}
