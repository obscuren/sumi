//! Modern PCI VirtIO GPU. No namespace or rendering policy. Only dispd's
//! view contains the GPU node. The server serializes all queue ownership.
#![no_std]
#![no_main]
extern crate alloc;
mod transport;
use alloc::{vec, vec::Vec};
use sumi_proto::{
    BAD_MESSAGE, BUSY, NOT_FOUND, OK, Status, UNAVAILABLE,
    device::Bus,
    dir,
    header::Header,
    kind,
    scanout::{CAP_CURSOR, CAP_MODE, Command, Mode},
    screen::Rect,
};
use sumi_rt::{
    Error, Handle, MsgInfo, bootstrap, clock_get, debug_format, debug_write,
    driver::{holds_no_namespace, raise_priority, take_device},
    handle_close, lifecycle, port_create,
    serve::{Handler, OpenRequest, Reply, Server},
};
use sumi_virtio::{pci::Caps, queue::PAGE};
use transport::Transport;

use sumi_rt::{WAIT_FOREVER, port_wait, serve::STOP_KEY};
use sumi_virtio::gpu::{
    ATTACH, CONTROL, CREATE_2D, CURSOR, DETACH, FLUSH, GET_DISPLAY_INFO, MOVE_CURSOR, SET_SCANOUT,
    TRANSFER, UNREF, UPDATE_CURSOR,
};
use transport::{COMMAND_TIMEOUT, IRQ_KEY};
const FRAME: u32 = 1;
const POINTER: u32 = 2;

/// A 2D resource includes stride padding. Only the logical rectangle
/// may ever be transferred to the visible scanout.
fn backing(mode: Mode) -> Result<sumi_graphics::image::Image, Error> {
    use sumi_graphics::image::{CPU_WRITE, Format, Image, TRANSFER};
    use sumi_proto::scanout::{BGRX, RGBX};
    let format = match mode.format {
        BGRX => Format::Bgrx,
        RGBX => Format::Rgbx,
        _ => return Err(Error::Invalid),
    };
    Image::linear(
        mode.width,
        mode.height,
        mode.stride,
        format,
        CPU_WRITE | TRANSFER,
    )
    .map_err(|_| Error::Invalid)
}

struct Vmo(Handle);
impl Drop for Vmo {
    fn drop(&mut self) {
        let _ = handle_close(self.0);
    }
}
struct Present {
    header: Header,
    damage: Rect,
    started: u64,
    transferred: Option<u64>,
}

struct Driver<'a> {
    io: Transport<'a>,
    log: Handle,
    node: Option<u64>,
    client: Option<u64>,
    mode: Option<(Mode, Vmo)>,
    cursor: Option<(Vmo, u32, u32)>,
    initialized: bool,
    present: Option<Present>,
    movement: Option<Header>,
    transfers: u64,
    frames: u64,
    bytes: u64,
    elapsed: u64,
}

impl Driver<'_> {
    fn display(&mut self) -> Result<(), Error> {
        let r = self.io.submit(GET_DISPLAY_INFO, &[])?;
        if r[10] == 0 || r[8] == 0 || r[9] == 0 {
            return Err(Error::Invalid);
        }
        let _ = debug_format(
            self.log,
            format_args!("scanout 0 connected {}x{}", r[8], r[9]),
        );
        Ok(())
    }
    fn create(
        &mut self,
        id: u32,
        vmo: &Vmo,
        size: u64,
        width: u32,
        height: u32,
        format: u32,
    ) -> Result<(), Error> {
        let pages = self.io.dma.pin(vmo.0, size)?;
        if pages.len() as u64 != size.div_ceil(PAGE as u64) {
            // Nothing has been published to the device yet.
            self.io.dma.unpin(vmo.0)?;
            return Err(Error::Invalid);
        }
        let mut entries = Vec::with_capacity(2 + 4 * pages.len());
        entries.extend([id, pages.len() as u32]);
        let mut left = size;
        for addr in pages {
            let n = left.min(PAGE as u64);
            entries.extend([addr as u32, (addr >> 32) as u32, n as u32, 0]);
            left -= n;
        }
        self.io.submit(CREATE_2D, &[id, format, width, height])?;
        self.io.submit(ATTACH, &entries)?;
        Ok(())
    }
    fn release(&mut self, id: u32, vmo: Vmo) -> Result<(), Error> {
        // The detach fence completes before DMA authority is relinquished.
        self.io.submit(DETACH, &[id, 0])?;
        self.io.submit(UNREF, &[id, 0])?;
        self.io.dma.unpin(vmo.0)
    }
    fn clear_cursor(&mut self) -> Result<(), Error> {
        if let Some((vmo, _, _)) = self.cursor.take() {
            self.io.submit(UPDATE_CURSOR, &[0; 8])?;
            self.release(POINTER, vmo)?;
        }
        Ok(())
    }
    fn disable(&mut self) -> Result<(), Error> {
        self.clear_cursor()?;
        if let Some((_, vmo)) = self.mode.take() {
            self.io.submit(SET_SCANOUT, &[0; 6])?;
            self.release(FRAME, vmo)?;
        }
        Ok(())
    }
    fn scanout(&mut self, m: Mode) -> Result<(), Error> {
        self.io
            .submit(SET_SCANOUT, &[0, 0, m.width, m.height, 0, FRAME])?;
        Ok(())
    }
    fn execute(&mut self, cmd: Command, vmo: Option<Vmo>) -> Result<(), Error> {
        match cmd {
            Command::SetMode(m) => {
                let v = vmo.ok_or(Error::Invalid)?;
                self.disable()?;
                self.create(
                    FRAME,
                    &v,
                    backing(m)?.linear_bytes().map_err(|_| Error::Invalid)?,
                    m.stride,
                    m.height,
                    m.format,
                )?;
                self.scanout(m)?;
                self.mode = Some((m, v));
                self.initialized = false;
                let _ = debug_format(
                    self.log,
                    format_args!(
                        "resource {}x{} stride {} bound",
                        m.width, m.height, m.stride
                    ),
                );
            }
            // The request handler admits these on the asynchronous path.
            Command::Present(_) | Command::Move { visible: true, .. } => {
                return Err(Error::Invalid);
            }
            Command::Cursor { x, y, hot_x, hot_y } => {
                let v = vmo.ok_or(Error::Invalid)?;
                self.clear_cursor()?;
                self.create(POINTER, &v, 64 * 64 * 4, 64, 64, 1)?;
                self.io
                    .submit(TRANSFER, &[0, 0, 64, 64, 0, 0, POINTER, 0])?;
                self.io
                    .submit(UPDATE_CURSOR, &[0, x, y, 0, POINTER, hot_x, hot_y, 0])?;
                self.cursor = Some((v, hot_x, hot_y));
            }
            Command::Move { visible: false, .. } => self.clear_cursor()?,
            Command::Disable => self.disable()?,
        }
        Ok(())
    }
    fn begin_present(&mut self, header: Header, mut r: Rect) -> Result<(), Error> {
        let started = clock_get();
        let m = self.mode.as_ref().ok_or(Error::Invalid)?.0;
        // A host resize does not change the authorized guest mode.
        if self.io.display_changed()? {
            self.display()?;
            self.scanout(m)?;
            r = m.full();
        }
        if !self.initialized {
            // An incremental first present has no prior resource contents.
            r = m.full();
        }
        let Rect { x, y, w, h } = r;
        let off = backing(m)?.offset(x, y, w, h).map_err(|_| Error::Invalid)?;
        self.io.start(
            TRANSFER,
            &[x, y, w, h, off as u32, (off >> 32) as u32, FRAME, 0],
            started.saturating_add(COMMAND_TIMEOUT),
        )?;
        self.present = Some(Present {
            header,
            damage: r,
            started,
            transferred: None,
        });
        Ok(())
    }

    fn begin_move(&mut self, header: Header, x: u32, y: u32) -> Result<(), Error> {
        let (_, hx, hy) = self.cursor.as_ref().ok_or(Error::Invalid)?;
        self.io.start(
            MOVE_CURSOR,
            &[0, x, y, 0, POINTER, *hx, *hy, 0],
            clock_get().saturating_add(COMMAND_TIMEOUT),
        )?;
        self.movement = Some(header);
        Ok(())
    }

    /// The two queues share an MSI-X vector. Progress both even after an
    /// unrelated port wake. Never wait here or dispatch an unbounded batch.
    fn progress(&mut self, server: &mut Server) -> Result<(), Error> {
        for queue in [CONTROL, CURSOR] {
            let Some((request, _)) = self.io.poll(queue)? else {
                continue;
            };
            let now = clock_get();
            let reply = match request.command.op {
                TRANSFER => {
                    let job = self.present.as_mut().ok_or(Error::Invalid)?;
                    if job.transferred.replace(now).is_some() {
                        return Err(Error::Invalid);
                    }
                    let Rect { x, y, w, h } = job.damage;
                    // The transfer fence, not notification order, permits
                    // the flush. Both commands share one absolute deadline.
                    self.io
                        .start(FLUSH, &[x, y, w, h, FRAME, 0], request.deadline)?;
                    continue;
                }
                FLUSH => {
                    let job = self.present.take().ok_or(Error::Invalid)?;
                    let transfer = job.transferred.ok_or(Error::Invalid)?;
                    self.initialized = true;
                    self.frames += 1;
                    self.elapsed += now.saturating_sub(job.started);
                    self.transfers += transfer.saturating_sub(job.started);
                    self.bytes += u64::from(job.damage.w) * u64::from(job.damage.h) * 4;
                    if self.frames == 1 || self.frames.is_multiple_of(256) {
                        let _ = debug_format(
                            self.log,
                            format_args!(
                                "presented {} bytes {} queue_us {} transfer_us {} flush_us {}",
                                self.frames,
                                self.bytes,
                                self.elapsed / 1000,
                                self.transfers / 1000,
                                self.elapsed.saturating_sub(self.transfers) / 1000,
                            ),
                        );
                    }
                    job.header
                }
                MOVE_CURSOR => self.movement.take().ok_or(Error::Invalid)?,
                _ => return Err(Error::Invalid),
            };
            // A dropped connection never transfers the reply or the job
            // to a later client. Server may synchronously call closed().
            if let Some(conn) = self.client {
                server.send_reply(conn, Reply::status(&reply, OK), self);
            }
        }
        if self.client.is_none() && self.io.deadline().is_none() && self.mode.is_some() {
            self.disable()?;
        }
        Ok(())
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
            let deadline = self.io.deadline().unwrap_or(WAIT_FOREVER);
            if stopping && deadline == WAIT_FOREVER {
                return Ok(());
            }
            if clock_get() >= deadline {
                return Err(Error::TimedOut);
            }
            let packet = port_wait(port, deadline)?;
            match (packet.key, own) {
                (STOP_KEY, Some(h)) => {
                    if lifecycle::read_stop(h).is_some() {
                        stopping = true;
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
    fn valid(&self, cmd: Command) -> bool {
        match cmd {
            Command::SetMode(_) | Command::Disable => true,
            Command::Present(r) => self.mode.as_ref().is_some_and(|(m, _)| m.contains(r)),
            Command::Cursor { x, y, .. } | Command::Move { x, y, .. } => {
                self.mode
                    .as_ref()
                    .is_some_and(|(m, _)| x < m.width && y < m.height)
                    && (!matches!(cmd, Command::Move { .. }) || self.cursor.is_some())
            }
        }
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
                self.client = Some(o.conn);
            }
            _ => return Err(NOT_FOUND),
        }
        Ok(kind::SERVICE)
    }
    fn request(&mut self, conn: u64, msg: &[u8], _: &MsgInfo, handles: &[Handle]) -> Option<Reply> {
        let mut received = handles.iter().copied().map(Vmo).collect::<Vec<_>>();
        let header = Header::decode(msg).ok()?;
        if self.client != Some(conn) {
            return Some(Reply::status(&header, UNAVAILABLE));
        }
        let Ok(cmd) = Command::decode(msg, handles.len()) else {
            return Some(Reply::status(&header, BAD_MESSAGE));
        };
        if !self.valid(cmd) {
            return Some(Reply::status(&header, BAD_MESSAGE));
        }
        // Mode changes, teardown and cursor upload are barriers. A move
        // uses the independent cursor queue and may overlap a frame.
        let visible_move = matches!(cmd, Command::Move { visible: true, .. });
        if self.movement.is_some() || (self.present.is_some() && !visible_move) {
            return Some(Reply::status(&header, BUSY));
        }
        match cmd {
            Command::Present(r) => {
                if let Err(e) = self.begin_present(header, r) {
                    self.failed(e);
                }
                return None;
            }
            Command::Move {
                x,
                y,
                visible: true,
            } => {
                if let Err(e) = self.begin_move(header, x, y) {
                    self.failed(e);
                }
                return None;
            }
            _ => {}
        }
        if let Err(e) = self.execute(cmd, received.pop()) {
            self.failed(e)
        }
        if matches!(cmd, Command::SetMode(_)) {
            let mut bytes = vec![0; 20];
            header.reply(OK).encode(&mut bytes).ok()?;
            bytes[16..].copy_from_slice(&(CAP_MODE | CAP_CURSOR).to_le_bytes());
            return Some(Reply {
                bytes,
                handles: Vec::new(),
            });
        }
        Some(Reply::status(&header, OK))
    }
    fn closed(&mut self, conn: u64) {
        if self.node == Some(conn) {
            self.node = None
        }
        if self.client == Some(conn) {
            self.client = None;
            // The last DMA reader can outlive its IPC peer. Progress
            // retires the resources after both queues have drained.
            if self.io.deadline().is_none()
                && let Err(e) = self.disable()
            {
                self.failed(e)
            }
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
        initialized: false,
        present: None,
        movement: None,
        transfers: 0,
        frames: 0,
        bytes: 0,
        elapsed: 0,
    };
    if let Err(e) = driver.display() {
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
