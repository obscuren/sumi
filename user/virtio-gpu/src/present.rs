//! Frame and revoke work advances exclusively from validated used entries.
//! Both queues are serviced by the same port as the client and supervisor.
use super::*;
use resources::{POINTER, SEAT, backing};
use sumi_virtio::gpu::{DETACH, FLUSH, MOVE_CURSOR, UNREF, resource::Device, scanout::Next};

pub struct Present {
    pub header: Header,
    id: u32,
    mode: Mode,
    damage: Rect,
    offset: u64,
    switching: bool,
    started: u64,
    stage: u64,
    #[cfg(feature = "scanout-trace")]
    trace: Trace,
}

/// Correlate sampled direct jobs with the producer's epoch and submission.
/// A selection timestamp of zero means the resource was already selected.
#[cfg(feature = "scanout-trace")]
#[derive(Default)]
struct Trace {
    generation: u64,
    epoch: u64,
    submission: u64,
    transferred: u64,
    selected: u64,
}

pub struct Barrier {
    pub header: Header,
    deadline: u64,
}

pub struct Motion {
    pub header: Header,
    x: u32,
    y: u32,
    deadline: u64,
}

impl Motion {
    pub fn new(header: Header, x: u32, y: u32) -> Self {
        Self {
            header,
            x,
            y,
            deadline: clock_get().saturating_add(COMMAND_TIMEOUT),
        }
    }
}

#[derive(Default)]
pub struct Metrics {
    pub imports: u64,
    pub pins: u64,
    pub unpins: u64,
    pub switches: u64,
    pub direct: u64,
    frames: u64,
    bytes: u64,
    transfer: u64,
    select: u64,
    flush: u64,
    elapsed: u64,
    barriers: u64,
    cancelled: u64,
}

impl Metrics {
    pub fn live(&self) -> u64 {
        self.pins - self.unpins
    }
}

impl Driver<'_> {
    pub fn begin_present(
        &mut self,
        header: Header,
        id: u32,
        mode: Mode,
        mut damage: Rect,
    ) -> Result<(), Error> {
        let started = clock_get();
        // A host resize reasserts the authorized mode. Query display info
        // asynchronously, then select only after repopulating the resource.
        let resized = self.io.display_changed()?;
        let switching = resized || self.selected != Some(id);
        if resized || (switching && !SEAT.contains(&id)) {
            damage = mode.full();
        }
        let Rect { x, y, w, h } = damage;
        let offset = backing(mode)?
            .offset(x, y, w, h)
            .map_err(|_| Error::Invalid)?;
        self.present = Some(Present {
            header,
            id,
            mode,
            damage,
            offset,
            switching,
            started,
            stage: started,
            #[cfg(feature = "scanout-trace")]
            trace: Trace::default(),
        });
        let next = self
            .flow
            .present(resized, switching)
            .map_err(|_| Error::Invalid)?;
        self.publish(next)
    }

    #[cfg(feature = "scanout-trace")]
    pub fn trace_submission(&mut self, generation: u64, epoch: u64, submission: u64) {
        if let Some(job) = &mut self.present {
            job.trace.generation = generation;
            job.trace.epoch = epoch;
            job.trace.submission = submission;
        }
    }

    pub fn begin_move(&mut self, motion: Motion) -> Result<(), Error> {
        let Motion {
            header,
            x,
            y,
            deadline,
        } = motion;
        let (_, hx, hy) = self.cursor.as_ref().ok_or(Error::Invalid)?;
        self.flow.movement().map_err(|_| Error::Invalid)?;
        self.io
            .start(MOVE_CURSOR, &[0, x, y, 0, POINTER, *hx, *hy, 0], deadline)?;
        self.movement = Some(header);
        Ok(())
    }

    pub fn begin_barrier(&mut self, header: Header) -> Result<(), Error> {
        // Preserve the original deadline of an interrupted reader through
        // the proof of retirement. A timeout alone cannot release a VMO.
        self.barrier = Some(Barrier {
            header,
            deadline: self.io.drain_deadline(),
        });
        let next = self
            .flow
            .barrier(self.cursor.is_some())
            .map_err(|_| Error::Invalid)?;
        self.publish(next)
    }

    fn publish(&mut self, next: Next) -> Result<(), Error> {
        let Next::Send(op) = next else {
            return if next == Next::Wait {
                Ok(())
            } else {
                Err(Error::Invalid)
            };
        };
        // A drain has priority over any frame including one whose transfer
        // just completed. In particular SET_SCANOUT here can only blank.
        if let Some(b) = self.barrier.as_ref() {
            let body: &[u32] = match op {
                SET_SCANOUT => &[0; 6],
                UPDATE_CURSOR => &[0; 8],
                DETACH | UNREF => &[POINTER, 0],
                _ => return Err(Error::Invalid),
            };
            return self.io.start(op, body, b.deadline);
        }
        let job = self.present.as_mut().ok_or(Error::Invalid)?;
        let Rect { x, y, w, h } = job.damage;
        let full = job.mode.full();
        let id = job.id;
        let off = job.offset;
        let body: &[u32] = match op {
            GET_DISPLAY_INFO => &[],
            TRANSFER => &[x, y, w, h, off as u32, (off >> 32) as u32, id, 0],
            SET_SCANOUT => &[0, 0, full.w, full.h, 0, id],
            FLUSH if job.switching => &[0, 0, full.w, full.h, id, 0],
            FLUSH => &[x, y, w, h, id, 0],
            _ => return Err(Error::Invalid),
        };
        job.stage = clock_get();
        self.io
            .start(op, body, job.started.saturating_add(COMMAND_TIMEOUT))?;
        #[cfg(feature = "desktop-tests")]
        self.io.injection.published(self.log, id, op);
        Ok(())
    }

    fn measure(&mut self, op: u32, now: u64) {
        let Some(job) = &mut self.present else { return };
        #[cfg(feature = "scanout-trace")]
        match op {
            TRANSFER => job.trace.transferred = now,
            SET_SCANOUT => job.trace.selected = now,
            _ => {}
        }
        let duration = now.saturating_sub(job.stage);
        let m = &mut self.metrics;
        match op {
            TRANSFER => {
                m.transfer += duration;
                m.bytes += u64::from(job.damage.w) * u64::from(job.damage.h) * 4;
            }
            SET_SCANOUT => m.select += duration,
            FLUSH => m.flush += duration,
            _ => {}
        }
    }

    fn presented(&mut self, now: u64) -> Result<Header, Error> {
        let job = self.present.take().ok_or(Error::Invalid)?;
        self.selected = Some(job.id);
        let m = &mut self.metrics;
        m.frames += 1;
        m.elapsed += now.saturating_sub(job.started);
        m.switches += u64::from(job.switching);
        let direct = SEAT.contains(&job.id);
        m.direct += u64::from(direct);
        #[cfg(feature = "scanout-trace")]
        if direct && (job.trace.submission == 1 || job.trace.submission.is_multiple_of(256)) {
            let t = &job.trace;
            let _ = debug_format(
                self.log,
                format_args!(
                    "fence pool={} epoch={} submission={} start_ns={} transferred_ns={} selected_ns={} flushed_ns={}",
                    t.generation,
                    t.epoch,
                    t.submission,
                    job.started,
                    t.transferred,
                    t.selected,
                    now
                ),
            );
        }
        if m.frames == 1 || m.frames.is_multiple_of(256) || direct && m.direct <= 2 {
            let _ = debug_format(
                self.log,
                format_args!(
                    "presented {} bytes {} queue_us {} transfer_us {} flush_us {} select_us {}",
                    m.frames,
                    m.bytes,
                    m.elapsed / 1000,
                    m.transfer / 1000,
                    m.flush / 1000,
                    m.select / 1000,
                ),
            );
            let _ = debug_format(
                self.log,
                format_args!(
                    "frames={} direct={} switches={} imports={} pins={} live={} kicks={} irq={} barriers={} cancelled={}",
                    m.frames,
                    m.direct,
                    m.switches,
                    m.imports,
                    m.pins,
                    m.live(),
                    self.io.kicks,
                    self.io.interrupts,
                    m.barriers,
                    m.cancelled,
                ),
            );
        }
        Ok(job.header)
    }

    fn reply(&mut self, server: &mut Server, header: Header, status: Status) {
        // A failed send synchronously closes the peer. Never deliver a
        // pending completion to a replacement connection.
        if let Some((conn, _)) = self.client {
            server.send_reply(conn, Reply::status(&header, status), self);
        }
    }

    fn blanked(&mut self, server: &mut Server) -> Result<(), Error> {
        self.selected = None;
        if let Some((resource, _, _)) = self.cursor.take() {
            // The barrier completed UPDATE_CURSOR, DETACH and UNREF.
            self.unpin(resource.vmo)?;
        }
        self.metrics.barriers += 1;
        if let Some(job) = self.present.take() {
            self.metrics.cancelled += 1;
            self.reply(server, job.header, CANCELLED);
        }
        if let Some(movement) = self.movement.take() {
            self.reply(server, movement, CANCELLED);
        }
        if let Some(queued) = self.queued_move.take() {
            self.reply(server, queued.header, CANCELLED);
        }
        let barrier = self.barrier.take().ok_or(Error::Invalid)?;
        self.reply(server, barrier.header, OK);
        Ok(())
    }

    pub fn progress(&mut self, server: &mut Server) -> Result<(), Error> {
        for queue in [CONTROL, CURSOR] {
            let Some((request, words)) = self.io.poll(queue)? else {
                continue;
            };
            let now = clock_get();
            if now >= request.deadline {
                return Err(Error::TimedOut);
            }
            if self.client.is_none() && self.barrier.is_none() {
                // Disconnect or shutdown. Suppress every new selection.
                continue;
            }
            let op = request.command.op;
            if op == GET_DISPLAY_INFO {
                self.check_display(words)?;
            }
            if self.barrier.is_none() || op == TRANSFER {
                self.measure(op, now);
            }
            match self.flow.complete(op).map_err(|_| Error::Invalid)? {
                Next::FrameDone => {
                    let header = self.presented(now)?;
                    self.reply(server, header, OK);
                }
                Next::MoveDone => {
                    let header = self.movement.take().ok_or(Error::Invalid)?;
                    self.reply(server, header, OK);
                    if self.client.is_some()
                        && let Some(queued) = self.queued_move.take()
                    {
                        self.begin_move(queued)?;
                    }
                }
                Next::BarrierDone => self.blanked(server)?,
                next => self.publish(next)?,
            }
        }
        if self.client.is_none() && self.io.deadline().is_none() {
            self.present = None;
            self.movement = None;
            self.queued_move = None;
            self.barrier = None;
            self.flow = Flow::default();
            self.io.begin_setup();
            self.disable()?;
        }
        Ok(())
    }
}
