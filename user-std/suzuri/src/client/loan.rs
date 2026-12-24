//! Suzuri is the endpoint of the existing tty borrow protocol.
//! The private request channel never leaves this process. Each borrow
//! gets a fresh pair of port keys so late signals cannot end a newer loan.
use super::{Error, Handle, IntoRawHandle, JOB_KEYS, OwnedHandle, Tty, arm, bad, own, raw};
use sumi_proto::{
    BUSY, Header, Status, from_error,
    header::set_txid,
    input,
    screen::{self as s, mods},
    window::LocalInput,
};
use sumi_rt::{
    MsgInfo, SIG_PEER_CLOSED, channel_create, channel_read, channel_write, clock_get,
    handle_duplicate, rights, vmo_create_charged, vmo_read, wait_async,
};
use suzuri::{
    Pane,
    pixels::{Geometry, Image, stuck},
};
pub const HOST: u64 = 6;
pub const BASE: u64 = 100;
const IDLE: u64 = 30_000_000_000;
pub struct Host {
    _sender: OwnedHandle,
    receiver: OwnedHandle,
    next: u64,
    loan: Option<Loan>,
}
struct Loan {
    key: u64,
    input: OwnedHandle,
    control: OwnedHandle,
    buffers: [OwnedHandle; 2],
    image: Image,
    waiting: bool,
    frame: Option<u64>,
    active: bool,
    deadline: u64,
}
fn pair() -> Result<(OwnedHandle, OwnedHandle), Error> {
    channel_create().map(|(a, b)| (own(a), own(b)))
}
impl Loan {
    fn make(
        key: u64,
        req: s::Borrow,
        size: (u32, u32),
        quota: OwnedHandle,
        port: Handle,
    ) -> Result<(Self, [OwnedHandle; 4], s::Borrowed), Status> {
        let (g, b) = Geometry::plan(req, size)?;
        let alloc = || {
            vmo_create_charged(raw(&quota), g.bytes() as u64)
                .map(own)
                .map_err(from_error)
        };
        let buffers = [alloc()?, alloc()?];
        let give = |v: &OwnedHandle| {
            handle_duplicate(
                raw(v),
                rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER,
            )
            .map(own)
            .map_err(from_error)
        };
        let (input, i) = pair().map_err(from_error)?;
        let (control, c) = pair().map_err(from_error)?;
        let ends = [give(&buffers[0])?, give(&buffers[1])?, i, c];
        let image = Image::new(g)?;
        arm(raw(&control), port, key).map_err(from_error)?;
        wait_async(raw(&input), SIG_PEER_CLOSED, port, key + 1).map_err(from_error)?;
        Ok((
            Self {
                key,
                input,
                control,
                buffers,
                image,
                waiting: false,
                frame: None,
                active: true,
                deadline: clock_get().saturating_add(IDLE),
            },
            ends,
            b,
        ))
    }
    fn send(&self, encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>) -> Result<(), Error> {
        let mut b = [0; 32];
        let n = encode(&mut b).map_err(bad)?;
        channel_write(raw(&self.control), &b[..n], &[])
    }
    fn control(&mut self, port: Handle, pane: &mut Pane) -> Result<(), Error> {
        let mut buf = [0; 2048];
        let mut info = MsgInfo::default();
        let conn = raw(&self.control);
        channel_read(conn, &mut buf, &mut [], &mut info)?;
        let b = &buf[..info.bytes as usize];
        match Header::decode(b).map_err(bad)?.ordinal {
            s::PRESENT if !self.waiting => {
                let p = s::Present::decode(b).map_err(bad)?;
                let v = raw(&self.buffers[p.buffer as usize]);
                self.image
                    .update(&p, |at, dst| {
                        vmo_read(v, at as u64, dst).map_err(from_error)
                    })
                    .map_err(bad)?;
                self.waiting = true;
                self.deadline = clock_get().saturating_add(IDLE);
                pane.invalidate()
            }
            s::SET_PALETTE => self.image.palette(s::SetPalette::decode(b).map_err(bad)?),
            _ => return Err(Error::Invalid),
        }
        arm(conn, port, self.key)
    }
}
impl Host {
    pub fn new(tty: &mut Tty) -> Result<Self, Error> {
        let (sender, receiver) = pair()?;
        tty.display = Some(raw(&sender));
        arm(raw(&receiver), tty.port, HOST)?;
        Ok(Self {
            _sender: sender,
            receiver,
            next: BASE,
            loan: None,
        })
    }
    pub fn request(&mut self, tty: &mut Tty, pane: &mut Pane, focused: bool) -> Result<(), Error> {
        let mut b = [0; 64];
        let mut handles = [Handle(0)];
        let mut info = MsgInfo::default();
        channel_read(raw(&self.receiver), &mut b, &mut handles, &mut info)?;
        let quota = (info.handles == 1).then(|| own(handles[0]));
        arm(raw(&self.receiver), tty.port, HOST)?;
        let msg = &b[..info.bytes as usize];
        let h = Header::decode(msg).map_err(bad)?;
        if h.ordinal == s::TAKE_BACK {
            s::TakeBack::decode(msg).map_err(bad)?;
            self.release(tty, pane, false);
            return Ok(());
        }
        let req = s::Borrow::decode(msg).map_err(bad)?;
        let mut reply = [0; 64];
        let made = if self.loan.is_some() || !focused || self.next >= JOB_KEYS - 1 {
            Err(BUSY)
        } else {
            let key = self.next;
            self.next += 2;
            Loan::make(
                key,
                req,
                pane.dimensions(),
                quota.ok_or(Error::Invalid)?,
                tty.port,
            )
        };
        match made {
            Ok((loan, ends, borrowed)) => {
                let n = borrowed.encode(&mut reply).map_err(bad)?;
                set_txid(&mut reply, h.txid).map_err(bad)?;
                let ends = ends.map(|v| Handle(v.into_raw_handle()));
                tty.borrow_reply(h.txid, &reply[..n], &ends);
                if tty.jobs.borrower().is_some() {
                    self.loan = Some(loan);
                    pane.clear();
                    pane.invalidate()
                }
            }
            Err(status) => {
                let n = h.reply(status).encode(&mut reply).map_err(bad)?;
                tty.borrow_reply(h.txid, &reply[..n], &[])
            }
        }
        Ok(())
    }
    pub fn signal(&mut self, key: u64, tty: &mut Tty, pane: &mut Pane) {
        let Some(l) = &mut self.loan else { return };
        if key == l.key + 1 || key == l.key && l.control(tty.port, pane).is_err() {
            self.release(tty, pane, false)
        }
    }
    fn release(&mut self, tty: &mut Tty, pane: &mut Pane, interrupt: bool) {
        if self.loan.take().is_none() {
            return;
        }
        if interrupt {
            let out = tty.jobs.taken_back();
            tty.apply(out)
        } else {
            tty.jobs.returned()
        }
        pane.invalidate()
    }
    pub fn tick(&mut self, tty: &mut Tty, pane: &mut Pane) {
        if self
            .loan
            .as_ref()
            .is_some_and(|l| stuck(l.active, l.waiting, clock_get(), l.deadline))
        {
            self.release(tty, pane, true)
        }
    }
    pub fn active(&self) -> bool {
        self.loan.is_some()
    }
    pub fn focus(&mut self, focused: bool, tty: &mut Tty, pane: &mut Pane) {
        let Some(l) = &mut self.loan else { return };
        if l.active == focused {
            return;
        }
        l.active = focused;
        l.deadline = clock_get().saturating_add(IDLE);
        pane.invalidate();
        let sent = if focused {
            l.send(|b| s::Regained.encode(b))
        } else {
            l.frame = None;
            l.send(|b| s::Lost.encode(b))
        };
        if sent.is_err() {
            self.release(tty, pane, false)
        }
    }
    pub fn input(&mut self, events: &[LocalInput], tty: &mut Tty, pane: &mut Pane) {
        let Some(l) = &self.loan else { return };
        if events.iter().any(|e| {
            e.kind == input::KEY && e.code == 0x2a && e.mods == mods::SUPER && e.value == 1
        }) {
            self.release(tty, pane, true);
            return;
        }
        let events: Vec<_> = events
            .iter()
            .filter_map(|e| {
                if !l.active || e.mods & mods::SUPER != 0 {
                    return None;
                }
                let code = match (e.kind, e.code) {
                    (input::REL, 4 | 3) => return None,
                    (input::REL, 5) => 0,
                    (input::REL, 6) => 1,
                    _ => e.code,
                };
                Some(s::ScreenInput {
                    code,
                    kind: e.kind,
                    time_ns: e.time_ns,
                    mods: e.mods,
                    value: e.value,
                })
            })
            .collect();
        if events.is_empty() {
            return;
        }
        let mut buf = [0; 2048];
        if (s::Input { events })
            .encode(&mut buf)
            .map_err(bad)
            .and_then(|n| channel_write(raw(&l.input), &buf[..n], &[]))
            .is_err()
        {
            self.release(tty, pane, true)
        }
    }
    pub fn draw(&self, dst: &mut [u32], pane: &Pane) -> Result<bool, Error> {
        let Some(l) = &self.loan else {
            return Ok(false);
        };
        l.image.draw(dst, pane.dimensions()).map_err(bad)?;
        Ok(true)
    }
    pub fn submitted(&mut self, id: u64) {
        if let Some(l) = &mut self.loan
            && l.waiting
            && l.active
        {
            l.frame = Some(id)
        }
    }
    pub fn shown(&mut self, id: u64, tty: &mut Tty, pane: &mut Pane) {
        let Some(l) = &mut self.loan else { return };
        if l.frame == Some(id) && l.active {
            l.waiting = false;
            l.frame = None;
            l.deadline = clock_get().saturating_add(IDLE);
            if l.send(|b| s::Presented.encode(b)).is_err() {
                self.release(tty, pane, false)
            }
        }
    }
}
