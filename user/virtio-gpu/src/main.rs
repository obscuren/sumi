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

const GET_DISPLAY_INFO: u32 = 0x100;
const CREATE_2D: u32 = 0x101;
const UNREF: u32 = 0x102;
const SET_SCANOUT: u32 = 0x103;
const FLUSH: u32 = 0x104;
const TRANSFER: u32 = 0x105;
const ATTACH: u32 = 0x106;
const DETACH: u32 = 0x107;
const UPDATE_CURSOR: u32 = 0x300;
const MOVE_CURSOR: u32 = 0x301;
const FRAME: u32 = 1;
const POINTER: u32 = 2;

struct Vmo(Handle);
impl Drop for Vmo {
    fn drop(&mut self) {
        let _ = handle_close(self.0);
    }
}
struct Driver<'a> {
    io: Transport<'a>,
    log: Handle,
    node: Option<u64>,
    client: Option<u64>,
    mode: Option<(Mode, Vmo)>,
    cursor: Option<(Vmo, u32, u32)>,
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
                    m.bytes().map_err(|_| Error::Invalid)?,
                    m.stride,
                    m.height,
                    m.format,
                )?;
                self.scanout(m)?;
                self.mode = Some((m, v));
                let _ = debug_format(
                    self.log,
                    format_args!(
                        "resource {}x{} stride {} bound",
                        m.width, m.height, m.stride
                    ),
                );
            }
            Command::Present(mut r) => {
                let start = clock_get();
                let m = self.mode.as_ref().ok_or(Error::Invalid)?.0;
                // Reassert the client's fixed logical mode after host resize.
                if self.io.display_changed()? {
                    self.display()?;
                    self.scanout(m)?;
                    r = m.full();
                }
                let off = m.offset(r).map_err(|_| Error::Invalid)?;
                let Rect { x, y, w, h } = r;
                self.io.submit(
                    TRANSFER,
                    &[x, y, w, h, off as u32, (off >> 32) as u32, FRAME, 0],
                )?;
                self.io.submit(FLUSH, &[x, y, w, h, FRAME, 0])?;
                self.frames += 1;
                self.elapsed += clock_get().saturating_sub(start);
                self.bytes += u64::from(w) * u64::from(h) * 4;
                if self.frames == 1 || self.frames.is_multiple_of(256) {
                    let _ = debug_format(
                        self.log,
                        format_args!(
                            "presented {} bytes {} queue_us {}",
                            self.frames,
                            self.bytes,
                            self.elapsed / 1000
                        ),
                    );
                }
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
            Command::Move { x, y, visible } => {
                let (_, hx, hy) = self.cursor.as_ref().ok_or(Error::Invalid)?;
                if visible {
                    self.io
                        .submit(MOVE_CURSOR, &[0, x, y, 0, POINTER, *hx, *hy, 0])?;
                } else {
                    self.clear_cursor()?;
                }
            }
            Command::Disable => self.disable()?,
        }
        Ok(())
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
                if self.client.is_some() {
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
            if let Err(e) = self.disable() {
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
        frames: 0,
        bytes: 0,
        elapsed: 0,
    };
    driver.display()?;
    let _ = raise_priority();
    let mut server = Server::new(port_create()?, outgoing)?;
    server.set_log(log);
    let result = server.run_until_stop(&mut driver, lifecycle::take());
    driver.disable()?;
    driver.io.reset()?;
    result.map(|_| ())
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
