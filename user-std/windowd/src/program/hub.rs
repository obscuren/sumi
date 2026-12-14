//! Test-image admission. Only the two named supervisor nodes may forward
//! opens. The basic leaf mints a fresh raw endpoint. A caller never proves
//! ownership merely by possessing either end of an application connection.
use super::*;
use sumi_proto::window::fixture::*;
use sumi_proto::{BAD_MESSAGE, BUSY, NOT_FOUND, OK, Stamp, Status, dir, from_error, kind};
use sumi_rt::{
    Packet,
    serve::{Handler, OpenRequest, Reply, Server},
};
use windowd::client::Client;

pub(super) struct Hub {
    port: Handle,
    log: Handle,
    generation: u64,
    seq: u64,
    control_node: Option<u64>,
    basic_node: Option<u64>,
    control: Option<(u64, Stamp)>,
    basic: Option<u64>,
    connected: bool,
    requested: bool,
    binding: Option<Binding>,
    client: Option<Client>,
    retired: bool,
    erase: Option<u64>,
}

impl Hub {
    pub fn new(port: Handle, log: Handle, generation: u64) -> Self {
        Self {
            port,
            log,
            generation,
            seq: 0,
            control_node: None,
            basic_node: None,
            control: None,
            basic: None,
            connected: false,
            requested: false,
            binding: None,
            client: None,
            retired: false,
            erase: None,
        }
    }
    fn base(&self) -> Binding {
        Binding {
            generation: self.generation,
            ..Default::default()
        }
    }
    fn retire(&mut self) {
        if let Some(client) = self.client.take() {
            if client.binding.pid == 0 && client.expired() {
                self.binding = None;
            }
            self.retired |= client.mapped();
            let _ = debug_format(
                self.log,
                format_args!("retired launch {}", client.binding.launch),
            );
        }
    }
    fn command(
        &mut self,
        conn: u64,
        h: Header,
        stamp: Stamp,
        b: Binding,
    ) -> Result<(Binding, Vec<Handle>), Status> {
        let (control, owner) = self.control.ok_or(NOT_FOUND)?;
        if owner != stamp {
            return Err(from_error(Error::AccessDenied));
        }
        let mut handles = Vec::new();
        let reply = match h.ordinal {
            CONNECT if control == conn && !self.connected => {
                self.connected = true;
                let _ = debug_format(
                    self.log,
                    format_args!("controller pid {} app {}", owner.pid, owner.app),
                );
                self.base()
            }
            TAKE if Some(conn) == self.basic
                && self.connected
                && self.requested
                && self.binding.is_none()
                && b == self.base() =>
            {
                self.seq = self
                    .seq
                    .checked_add(1)
                    .filter(|n| *n < (sumi_rt::serve::KEY_BASE - 8) / 2)
                    .ok_or(sumi_proto::NO_SPACE)?;
                let reservation = Binding {
                    launch: self.seq,
                    ..self.base()
                };
                let (client, end) =
                    Client::reserve(self.port, self.log, reservation).map_err(from_error)?;
                self.binding = Some(reservation);
                self.client = Some(client);
                self.requested = false;
                handles.push(end);
                reservation
            }
            BIND if control == conn
                && b.pid != 0
                && b.app != 0
                && b.pid != owner.pid
                && b.app != owner.app =>
            {
                let c = self.client.as_mut().ok_or(NOT_FOUND)?;
                if c.binding.pid != 0
                    || c.binding.launch != b.launch
                    || c.binding.generation != b.generation
                    || c.expired()
                {
                    return Err(NOT_FOUND);
                }
                c.binding = b;
                self.binding = Some(b);
                b
            }
            EXIT if control == conn && self.binding == Some(b) => {
                self.retire();
                self.binding = None;
                b
            }
            _ => return Err(NOT_FOUND),
        };
        Ok((reply, handles))
    }
    pub fn deadline(&self) -> u64 {
        self.client.as_ref().map_or(WAIT_FOREVER, Client::deadline)
    }
    pub fn occupied(&self) -> bool {
        self.binding.is_some()
    }
    pub fn input(&mut self, batch: &SeatInput, server: &Server, desk: &Desk) {
        if let Some(c) = &mut self.client {
            let result = if super::checks::press(batch, 0x3d) {
                c.request_close()
            } else {
                c.input(batch, desk)
            };
            if result.is_err() {
                self.retire();
            }
        } else if self.binding.is_none()
            && self.connected
            && !self.requested
            && self.erase.is_none()
            && !self.retired
            && let Some(key) = (0x3a..=0x3e).find(|&k| k != 0x3d && super::checks::press(batch, k))
            && let Some((conn, _)) = self.control
        {
            let op = match key {
                0x3a => EARLY,
                0x3b => HOLD,
                0x3c => TRANSFER,
                _ => LAUNCH,
            };
            self.requested = server
                .send_event(conn, &self.base().encode(Header::new(op)))
                .is_ok();
        }
    }
    pub fn state(&mut self, s: &SeatState) {
        if let Some(c) = &mut self.client
            && c.state(s).is_err()
        {
            self.retire();
        }
    }
    pub fn packet(&mut self, packet: &Packet, layout: &AttachedDesktop, state: &SeatState) {
        if let Some(c) = &mut self.client
            && c.packet(packet, layout, state).is_err()
        {
            self.retire();
        }
    }
    pub fn step(&mut self, desk: &mut Desk, layout: &AttachedDesktop, state: &SeatState) {
        if let Some(c) = &mut self.client {
            if c.expired() {
                if c.binding.pid == 0 {
                    self.binding = None;
                }
                self.retire();
            } else if c.step(desk, layout, state).is_err() {
                self.retire();
            }
        }
        if self.retired {
            self.retired = false;
            desk.remove();
            self.erase = (!desk.empty_presented()).then_some(0);
        }
    }
    pub fn submitted(&mut self, frame: &SeatDamage) {
        if self.erase == Some(0) {
            self.erase = Some(frame.submission);
        }
        if let Some(c) = &mut self.client {
            c.submitted(frame);
        }
    }
    pub fn shown(&mut self, msg: &SeatShown, current: bool) {
        if self.erase == Some(msg.submission) {
            if current {
                self.erase = None;
                let _ = debug_write(self.log, "empty desk presented");
            } else {
                self.erase = Some(0);
            }
        }
        if let Some(c) = &mut self.client
            && c.shown(msg, current).is_err()
        {
            self.retire();
        }
    }
}

impl Handler for Hub {
    fn open(&mut self, o: &OpenRequest<'_>) -> Result<u32, Status> {
        if o.from.is_none() && o.flags == dir::NODE && o.on_behalf_of.is_none() {
            match o.path {
                "basic" => self.basic_node = Some(o.conn),
                "control" => self.control_node = Some(o.conn),
                _ => return Err(NOT_FOUND),
            }
            return Ok(kind::SERVICE);
        }
        let stamp = o
            .on_behalf_of
            .copied()
            .filter(|s| s.pid != 0)
            .ok_or(NOT_FOUND)?;
        if o.from.is_none() || o.flags != 0 || !o.path.is_empty() {
            return Err(NOT_FOUND);
        }
        if o.from == self.control_node {
            if self.control.is_some() {
                return Err(BUSY);
            }
            self.control = Some((o.conn, stamp));
        } else if o.from == self.basic_node && self.control.is_some_and(|(_, s)| s == stamp) {
            if self.basic.is_some() {
                return Err(BUSY);
            }
            self.basic = Some(o.conn);
        } else {
            return Err(NOT_FOUND);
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
        for h in handles {
            let _ = handle_close(*h);
        }
        let h = Header::decode(msg).ok()?;
        let result = if !handles.is_empty() || h.txid == 0 || h.flags != 0 || h.status != OK {
            Err(BAD_MESSAGE)
        } else {
            Binding::decode(msg).and_then(|b| self.command(conn, h, info.stamp, b))
        };
        Some(match result {
            Ok((b, handles)) => Reply {
                bytes: b.encode(h.reply(OK)).to_vec(),
                handles,
            },
            Err(s) => Reply::status(&h, s),
        })
    }
    fn closed(&mut self, conn: u64) {
        if Some(conn) == self.basic {
            self.basic = None;
        }
        if self.control.is_some_and(|(id, _)| id == conn) {
            self.control = None;
            self.connected = false;
            self.binding = None;
            self.requested = false;
            self.retire();
        }
    }
}
