//! One authenticated driver session. Setup/teardown are exclusive. Steady
//! state submits reads and returns to dispd's port without waiting.
use super::*;
use dispd::scanout::{Event, Frame, Reader, Stream};
use sumi_proto::scanout::pool::{CAP_POOL, Caps, LEN, Request, SLOTS};

#[derive(Default)]
pub(in crate::program) struct Link {
    pub(super) stream: Stream,
    pub(super) port: Option<Handle>,
    pub(super) owner: Option<sumi_proto::Stamp>,
    pub(super) caps: u32,
    pub(super) imported: Option<u64>,
    pub(super) generation: u64,
    pub(super) failed: bool,
    pub(super) armed: bool,
    pub(super) reset_needed: bool,
    pub(super) returning: bool,
    #[cfg(feature = "desktop-tests")]
    pub(super) small: bool,
}
impl Link {
    pub(super) fn capable(&self) -> bool {
        self.caps & CAP_POOL != 0
    }

    pub(super) fn cursor(&self) -> bool {
        self.capable() && self.caps & sumi_proto::scanout::CAP_CURSOR != 0
    }

    pub(super) fn configure(
        &mut self,
        ch: Handle,
        mode: Mode,
        pixels: Handle,
    ) -> Result<Option<u32>, Error> {
        let Some((caps, stamp)) = exchange_owned(self, ch, Command::SetMode(mode), pixels)? else {
            return Ok(None);
        };
        self.owner = Some(stamp);
        self.caps = 0;
        if caps & CAP_POOL != 0 {
            let mut query = Request::Query.encode(1).map_err(|_| Error::Invalid)?;
            let mut reply = [0; LEN];
            let info = sumi_rt::call(
                ch,
                &mut query,
                &[],
                &mut reply,
                &mut [],
                deadline_after(2 * SECOND),
            )?;
            let txid = Header::decode(&query).map_err(|_| Error::Invalid)?.txid;
            if info.stamp != stamp
                || info.bytes as usize != LEN
                || Caps::decode(&reply, txid) != Ok(Caps::new(mode))
            {
                return Err(Error::Invalid);
            }
            self.caps = caps;
        }
        Ok(Some(caps))
    }

    #[cfg(feature = "desktop-tests")]
    pub(super) fn inject(
        &mut self,
        ch: Handle,
        fault: sumi_proto::scanout::fault::Fault,
    ) -> Result<(), Error> {
        if !self.capable() || self.stream.pending() {
            return Err(Error::Invalid);
        }
        let h = self.stream.fresh(fault.ordinal()).ok_or(Error::Invalid)?;
        let mut bytes = [0; sumi_proto::header::HEADER_LEN];
        h.encode(&mut bytes).map_err(|_| Error::Invalid)?;
        channel_write(ch, &bytes, &[])?;
        wait_one(
            ch,
            SIG_READABLE | SIG_PEER_CLOSED,
            deadline_after(2 * SECOND),
        )?;
        if self.receive(ch)? != h.reply(OK) {
            return Err(Error::Invalid);
        }
        Ok(())
    }

    fn arm(&mut self, ch: Handle) -> Result<(), Error> {
        if !self.armed {
            wait_async(
                ch,
                SIG_READABLE | SIG_PEER_CLOSED,
                self.port.ok_or(Error::Invalid)?,
                KEY_SCANOUT,
            )?;
            self.armed = true;
        }
        Ok(())
    }

    pub(super) fn private(&mut self, ch: Handle, r: Rect) -> Result<(), Error> {
        let mut bytes = Command::Present(r).encode().map_err(|_| Error::Invalid)?;
        let h = self
            .stream
            .start(
                Reader::Private,
                sumi_proto::scanout::PRESENT,
                deadline_after(2 * SECOND),
            )
            .ok_or(Error::Invalid)?;
        h.encode(&mut bytes).map_err(|_| Error::Invalid)?;
        channel_write(ch, &bytes, &[])?;
        self.arm(ch)
    }

    // Only on a quiescent connection. A successful channel write transfers
    // both handles even if reading the reply subsequently fails.
    pub(super) fn control(
        &mut self,
        ch: Handle,
        req: Request,
        vm: &[Handle],
    ) -> Result<Status, Error> {
        if self.stream.pending() || !self.capable() || vm.len() != req.handles() {
            return Err(Error::Invalid);
        }
        let h = self.stream.fresh(req.ordinal()).ok_or(Error::Invalid)?;
        let bytes = req.encode(h.txid).map_err(|_| Error::Invalid)?;
        let mut handles = [Handle(0); SLOTS];
        for (i, &v) in vm.iter().enumerate() {
            handles[i] = handle_duplicate(v, rights::READ | rights::WRITE | rights::TRANSFER)
                .inspect_err(|_| close(&handles[..i]))?;
        }
        let handles = &handles[..vm.len()];
        channel_write(ch, &bytes, handles).inspect_err(|_| close(handles))?;
        wait_one(
            ch,
            SIG_READABLE | SIG_PEER_CLOSED,
            deadline_after(2 * SECOND),
        )?;
        let reply = self.receive(ch)?;
        if reply != h.reply(reply.status) {
            return Err(Error::Invalid);
        }
        Ok(reply.status)
    }
    pub(super) fn retire(&mut self, ch: Handle) -> Result<(), Error> {
        if self.imported.is_some() {
            if self.stream.visible().is_some()
                || self.control(
                    ch,
                    Request::Retire {
                        generation: self.generation,
                    },
                    &[],
                )? != OK
            {
                return Err(Error::Invalid);
            }
            self.imported = None;
        }
        Ok(())
    }
    pub(super) fn import(
        &mut self,
        ch: Handle,
        mode: Mode,
        seat_id: u64,
        vm: [Handle; SLOTS],
    ) -> Result<bool, Error> {
        if !self.capable() {
            return Ok(false);
        }
        if self.imported == Some(seat_id) {
            return Ok(true);
        }
        self.retire(ch)?;
        self.generation = self.generation.checked_add(1).ok_or(Error::Invalid)?;
        let req = Request::Import {
            generation: self.generation,
            mode,
        };
        match self.control(ch, req, &vm)? {
            OK => {
                self.imported = Some(seat_id);
                Ok(true)
            }
            // Refusal applies to this allocation. The negotiated control
            // protocol is still needed for rollback and later generations.
            UNSUPPORTED => Ok(false),
            _ => Err(Error::Invalid),
        }
    }

    pub(super) fn submit(
        &mut self,
        ch: Handle,
        f: Frame,
        damage: dispd::scanout::DirectDamage,
        movement: Option<Command>,
    ) -> Result<bool, Error> {
        if self.imported != Some(f.generation) {
            return Err(Error::Invalid);
        }
        let (reader, req) = if let Some(cmd) = movement {
            let Some(post) = damage.post(f, self.generation, self.caps, cmd) else {
                return Ok(false);
            };
            (Reader::Post(f), post)
        } else {
            (
                Reader::Desktop(f),
                damage.request(f, self.generation, self.caps),
            )
        };
        let h = self
            .stream
            .start(reader, req.ordinal(), deadline_after(2 * SECOND))
            .ok_or(Error::Invalid)?;
        channel_write(ch, &req.encode(h.txid).map_err(|_| Error::Invalid)?, &[])?;
        self.arm(ch)?;
        Ok(true)
    }

    pub(super) fn pointer(
        &mut self,
        ch: Handle,
        generation: u64,
        epoch: u64,
        command: Command,
        pixels: Option<Owned>,
    ) -> Result<(), Error> {
        if self.imported != Some(generation)
            || !self.cursor()
            || command.handles() != pixels.as_slice().len()
        {
            return Err(Error::Invalid);
        }
        let mut bytes = command.encode().map_err(|_| Error::Invalid)?;
        let ordinal = Header::decode(&bytes).map_err(|_| Error::Invalid)?.ordinal;
        let h = self
            .stream
            .start(
                Reader::Pointer { generation, epoch },
                ordinal,
                deadline_after(2 * SECOND),
            )
            .ok_or(Error::Invalid)?;
        h.encode(&mut bytes).map_err(|_| Error::Invalid)?;
        if let Some(vmo) = pixels {
            channel_write(ch, &bytes, &[vmo.0])?;
            vmo.give();
        } else {
            channel_write(ch, &bytes, &[])?;
        }
        self.arm(ch)
    }

    pub(super) fn fence(&mut self, ch: Handle, live: Option<(u64, u64)>) -> Result<(), Error> {
        if let Some(Request::Barrier { epoch, .. }) = self.stream.barrier_needed(live) {
            let h = self
                .stream
                .fence(deadline_after(2 * SECOND))
                .ok_or(Error::Invalid)?;
            let bytes = Request::Barrier {
                generation: self.generation,
                epoch,
            }
            .encode(h.txid)
            .map_err(|_| Error::Invalid)?;
            channel_write(ch, &bytes, &[])?;
            self.arm(ch)?;
        }
        Ok(())
    }
    fn receive(&self, ch: Handle) -> Result<Header, Error> {
        let mut reply = [0; 16];
        let mut info = MsgInfo::default();
        channel_read(ch, &mut reply, &mut [], &mut info)?;
        if Some(info.stamp) != self.owner || info.bytes != 16 || info.handles != 0 {
            return Err(Error::Invalid);
        }
        Header::decode(&reply).map_err(|_| Error::Invalid)
    }
    pub(super) fn poll(&mut self, ch: Handle, notified: bool) -> Result<Option<Event>, Error> {
        if notified {
            self.armed = false
        }
        if !self.stream.pending() {
            return Ok(None);
        }
        if self.stream.deadline().is_some_and(|at| clock_get() >= at) {
            return Err(Error::TimedOut);
        }
        if !notified {
            return Ok(None);
        }
        let h = match self.receive(ch) {
            Err(Error::ShouldWait) => {
                self.arm(ch)?;
                return Ok(None);
            }
            other => other?,
        };
        let event = self.stream.complete(h).ok_or(Error::Invalid)?;
        if self.stream.pending() {
            self.arm(ch)?
        }
        Ok(Some(event))
    }
}
