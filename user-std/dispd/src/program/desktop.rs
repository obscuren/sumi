//! The registration reply transfers two handles. Its raw endpoint is the
//! lifetime token: if Server sheds the reply, it closes both, waking our
//! peer-closed watch. Closing the bootstrap after success has no effect.
use super::*;
use dispd::seat::{Presentation, Target, acquire};
use sumi_proto::{Stamp, window::*};

// Port keys in [2^20,2^40) never overlap the fixed timers or borrow keys.
// Never reuse a key, even following failed setup.
const FIRST_KEY: u64 = 1 << 20;
const BLOCKED_NS: u64 = 2 * SECOND;

struct Owned(Handle);
impl Drop for Owned {
    fn drop(&mut self) {
        close(&[self.0]);
    }
}
impl Owned {
    fn give(self) -> Handle {
        let h = self.0;
        std::mem::forget(self);
        h
    }
}

pub(super) struct Seat {
    key: u64,
    owner: Stamp,
    end: Owned,
    pixels: Owned,
    copy: Presentation,
    blocked: Option<u64>,
    retry: u64,
    sampled_partial: bool,
}
impl Seat {
    fn read(
        &mut self,
        buf: &mut [u8],
        port: Handle,
        w: u32,
        h: u32,
        epoch: u64,
    ) -> Result<u64, Status> {
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        let mut info = MsgInfo::default();
        channel_read(self.end.0, buf, &mut handles, &mut info).map_err(from_error)?;
        close(&handles[..(info.handles as usize).min(MSG_MAX_HANDLES)]);
        if info.stamp != self.owner || info.handles != 0 {
            return Err(BAD_MESSAGE);
        }
        let msg = SeatDamage::decode(buf.get(..info.bytes as usize).ok_or(BAD_MESSAGE)?)?;
        let submitted = msg.epoch;
        self.copy.submit(msg, w, h, epoch)?;
        wait_async(self.end.0, SIG_READABLE | SIG_PEER_CLOSED, port, self.key)
            .map_err(from_error)?;
        Ok(submitted)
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
        if header.ordinal != AttachDesktop::OP {
            return Err(UNSUPPORTED);
        }
        AttachDesktop::decode(msg)?;
        let [quota] = handles else {
            return Err(BAD_MESSAGE);
        };
        if self.seat.is_some() {
            return Err(sumi_proto::BUSY);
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
            width: self.width,
            height: self.info.height,
            stride: self.width,
            red_shift: self.format.red_shift,
            green_shift: self.format.green_shift,
            blue_shift: self.format.blue_shift,
        };
        let mut bytes = vec![0; 64];
        let len = layout.encode(&mut bytes)?;
        set_txid(&mut bytes, header.txid)?;
        bytes.truncate(len);
        let size = u64::from(self.width) * 4 * u64::from(self.info.height);
        let [pixels, end, theirs, peer] = acquire(
            || vmo_create_charged(*quota, size).map(Owned),
            |v| handle_duplicate(v.0, rights::READ).map(Owned),
            |v| {
                handle_duplicate(
                    v.0,
                    rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER,
                )
                .map(Owned)
            },
            || channel_create().map(|(a, b)| (Owned(a), Owned(b))),
            |ch| wait_async(ch.0, SIG_READABLE | SIG_PEER_CLOSED, self.port, key),
        )
        .map_err(from_error)?;

        self.seat = Some(Seat {
            key,
            owner,
            end,
            pixels,
            copy: Presentation::default(),
            blocked: None,
            retry: 0,
            sampled_partial: false,
        });
        Ok(Reply {
            bytes,
            handles: vec![theirs.give(), peer.give()],
        })
    }
    /// Server::dispatch writes the reply before returning. A failed write
    /// closes its handles synchronously. Do not expose a failed registration,
    /// even to a key already queued in the same drain.
    pub(super) fn finish_registration(&mut self) {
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
        if self.seat.take().is_some() {
            if self.state.has_desktop() {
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
        match seat.read(
            &mut self.buf,
            self.port,
            self.width,
            self.info.height,
            epoch,
        ) {
            Ok(frame) => self.state.received_frame(frame),
            Err(_) => self.retire(),
        }
    }
    /// Run one strip only after draining switch and prompt work. A zero
    /// timeout polls the port before the next strip. A quiet seat never polls.
    pub(super) fn seat_deadline(&self) -> u64 {
        match &self.seat {
            Some(s) if s.blocked.is_some() => s.retry,
            Some(s) if s.copy.active() => 0,
            _ => WAIT_FOREVER,
        }
    }
    pub(super) fn pump_seat(&mut self) {
        let Some(seat) = self.seat.as_mut() else {
            return;
        };
        let now = clock_get();
        if let Some(start) = seat.blocked {
            if now.saturating_sub(start) >= BLOCKED_NS {
                self.retire();
                return;
            }
            if now < seat.retry {
                return;
            }
        }
        let state = self.state.desktop_state().unwrap();
        let pixels = seat.pixels.0;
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
                width: self.width as usize,
                scratch: &mut self.scratch,
            },
            |off, b| vmo_read(pixels, off, b).map(|_| ()).map_err(from_error),
            clock_get,
        );
        if result.is_err() {
            self.retire();
            return;
        }
        // At most two samples per test seat. Count actual reads in step,
        // independently of the compositor's requested damage.
        if self.settings.test_log_frames
            && result == Ok(true)
            && let Some(shown) = seat.copy.owed.as_ref().filter(|s| s.presented)
        {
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
        }
        match seat.copy.flush(
            &mut self.state,
            &mut self.buf,
            |bytes| channel_write(seat.end.0, bytes, &[]),
            || Error::Invalid,
        ) {
            Ok(()) => seat.blocked = None,
            Err(Error::ShouldWait | Error::NoMemory) => {
                seat.blocked.get_or_insert(now);
                seat.retry = deadline_after(RESEND_NS);
            }
            Err(_) => self.retire(),
        }
    }
}
