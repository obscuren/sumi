//! One application connection, one dedicated surface channel. No blocking
//! waits. The port loop services at most one candidate strip per turn.
use crate::Desk;
use crate::buffers::Candidate;
use crate::interaction::{Action, Routing};
use crate::outbox::{Outbox, Quiet};
use crate::state::{Geometry, Image, Phase, Surface};
use sumi_abi::MSG_MAX_HANDLES;
use sumi_proto::window::admission::{Binding, Component};
use sumi_proto::{BAD_MESSAGE, BUSY, OK, Status, UNSUPPORTED, from_error, header::set_txid};
use sumi_proto::{Header, window::*};
use sumi_rt::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, WAIT_FOREVER, channel_read,
    channel_write, deadline_after, debug_format, handle_close, handle_duplicate, rights,
    wait_async,
};
use sumi_rt::{Packet, channel_create, clock_get, vmo_create_charged, vmo_read};

struct Owned(Handle);
impl Drop for Owned {
    fn drop(&mut self) {
        let _ = handle_close(self.0);
    }
}
fn pair(port: Handle, key: u64) -> Result<(Owned, Owned), Error> {
    let (a, b) = channel_create()?;
    let ends = (Owned(a), Owned(b));
    wait_async(a, SIG_READABLE | SIG_PEER_CLOSED, port, key)?;
    Ok(ends)
}
fn wire(f: impl FnOnce(&mut [u8]) -> Result<usize, Status>) -> Result<Vec<u8>, Status> {
    let mut b = vec![0; 4096];
    let n = f(&mut b)?;
    b.truncate(n);
    Ok(b)
}
fn reply(h: Header, status: Status) -> Vec<u8> {
    let mut b = vec![0; 16];
    h.reply(status).encode(&mut b).unwrap();
    b
}
fn transfer(end: Handle, msg: &[u8], handle: Option<Owned>) -> Result<(), Error> {
    let list = handle.as_ref().map(|h| [h.0]);
    channel_write(end, msg, list.as_ref().map_or(&[], |l| &l[..]))?;
    if let Some(h) = handle {
        std::mem::forget(h);
    }
    Ok(())
}

struct Work {
    _credit: crate::budget::Credit,
    source: Handle,
    candidate: Candidate,
}

#[derive(Default)]
struct FrameTiming {
    edits: crate::edit_timing::EditTiming,
    started: u64,
    read_ns: u64,
    submitted: u64,
    size: (u32, u32, u64),
}

struct Live {
    pool: crate::budget::Copies,
    owed: crate::owed::Owed,
    end: Owned,
    state: Surface<Owned>,
    title: String,
    shape: bool,
    initial: Option<Geometry>,
    restore: Option<crate::restore::Placement>,
    activity: Option<Activity>,
    work: Option<Work>,
    mapped: bool,
    covered: bool,
    focused: bool,
    resize_at: Option<u64>,
    told: crate::sheet::Told,
    unseen: crate::sheet::Unseen,
    closing: bool,
    output: Outbox<Owned>,
    quiet: Quiet,
    /// It has still to hear whether it has the keys.
    focus_due: bool,
    input_epoch: u64,
    keyboard: crate::keyboard::Keyboard,
    lost: bool,
    /// Keys did not go to it, and the desk has not heard of that.
    lost_keys: bool,
    timing: Option<FrameTiming>,
}
impl Live {
    fn standing(&self) -> crate::observe::Standing {
        crate::observe::Standing {
            focused: self.focused,
            mapped: self.mapped,
            lost: self.lost,
        }
    }
    fn configure(&mut self, g: Geometry) -> Result<(), Error> {
        let old = self.state.geometry.content;
        let r = g.content;
        if (r.w, r.h) != (old.w, old.h) || g.mode != self.state.geometry.mode {
            // Stop a partial read before changing its dimensions. A
            // submitted seat image is still frozen until SeatShown.
            if !matches!(
                self.state.pending.map(|p| p.phase),
                Some(Phase::Submitted(_))
            ) {
                self.discard(RECONFIGURED)?;
            }
            self.resize_at
                .get_or_insert_with(|| deadline_after(16_000_000));
        }
        self.state.geometry = g;

        Ok(())
    }
    fn fullscreen(
        &mut self,
        desk: &mut Desk,
        layout: &AttachedDesktop,
        req: &RequestFullscreen,
    ) -> Result<Geometry, Status> {
        if self.mapped {
            return desk.request_fullscreen(layout, self.state.id, req.enabled);
        }
        let g = self.state.geometry;
        if req.enabled && g.mode != FULLSCREEN {
            let full = desk.initial_fullscreen(layout, g)?;
            self.initial = Some(g);
            Ok(full)
        } else if !req.enabled && g.mode == FULLSCREEN {
            self.initial.take().ok_or(BAD_MESSAGE)
        } else {
            Ok(g)
        }
    }

    fn event(&mut self, f: impl FnOnce(&mut [u8]) -> Result<usize, Status>) -> Result<(), Error> {
        self.output.push(wire(f).map_err(|_| Error::Invalid)?, None)
    }
    fn flush(&mut self) -> Result<(), Error> {
        self.output.flush(clock_get(), |bytes, handle| {
            let list = handle.map(|h| [h.0]);
            channel_write(self.end.0, bytes, list.as_ref().map_or(&[], |l| &l[..]))?;
            if let Some(t) = &mut self.timing {
                t.edits.sent(clock_get);
            }
            Ok(())
        })
    }
    fn reset_edits(&mut self) {
        if let Some(t) = &mut self.timing {
            t.edits.reset();
        }
    }
    fn focus(&mut self, enabled: bool) -> Result<(), Error> {
        self.reset_edits();
        self.input_epoch = self.input_epoch.checked_add(1).ok_or(Error::Invalid)?;
        self.lost = false;
        self.focus_due = false;
        self.keyboard.reset();
        let epoch = self.input_epoch;
        self.event(|b| {
            Focus {
                epoch,
                focused: enabled,
                reset: true,
            }
            .encode(b)
        })
    }
    /// Whether it has the keys, if that is news.
    fn tell_focus(&mut self, desk: &Desk, seat: &SeatState) -> Result<(), Error> {
        let key = desk.focused(self.state.id);
        if key != self.focused {
            self.focused = key;
            self.focus_due = true;
            // Nothing that it was allowed by a key counts any more.
            self.keyboard.reset();
        }
        if self.focus_due && self.quiet.tell() {
            self.focus(seat.enabled && key)?;
        }
        Ok(())
    }
    fn release(&mut self) -> Result<(), Error> {
        if let Some(r) = self.state.release() {
            self.event(|b| r.encode(b))?;
        }
        Ok(())
    }
    /// Tells the client to draw if it is owed that and the picture would be taken.
    fn redraw(&mut self, seat: &SeatState) -> Result<(), Error> {
        let view = crate::owed::View {
            seat: seat.enabled,
            mapped: self.mapped,
            covered: self.covered,
            pending: self.state.pending.is_some(),
            room: self.output.can_input(),
        };
        if self.owed.take(view, |pages| self.pool.available(pages)) {
            self.event(|b| Redraw {}.encode(b))?;
        }
        Ok(())
    }
    fn discard(&mut self, reason: u8) -> Result<(), Error> {
        self.reset_edits();
        self.work = None;
        self.release()?;
        if let Some(d) = self.state.discard(reason) {
            self.event(|b| d.encode(b))?;
        }
        Ok(())
    }

    fn request(
        &mut self,
        h: Header,
        msg: &[u8],
        handle: Option<Owned>,
        seat: &SeatState,
        layout: &AttachedDesktop,
        features: u64,
    ) -> Result<(Vec<u8>, Option<Owned>), Status> {
        if !self.output.can_admit() {
            return Err(BUSY);
        }
        if handle.is_some() != (h.ordinal == RegisterBuffer::OP) {
            return Err(BAD_MESSAGE);
        }
        if h.ordinal == Commit::OP && (!seat.enabled || self.covered) {
            return Err(sumi_proto::UNAVAILABLE);
        }
        if self.resize_at.is_some() && matches!(h.ordinal, RegisterBuffer::OP | Commit::OP) {
            return Err(sumi_proto::UNAVAILABLE);
        }
        match h.ordinal {
            SetTitle::OP if features & FEATURE_TITLE != 0 => {
                // Publication rebuilds the caption and damages the outer frame.
                self.title = SetTitle::decode(msg)?.title;
            }
            SetShape::OP if features & FEATURE_SHAPE != 0 && self.state.geometry.role == 0 => {
                let q = SetShape::decode(msg)?;
                if self.resize_at.is_some() || self.covered {
                    return Err(BUSY);
                }
                self.state
                    .geometry
                    .shape(&q, (layout.width, layout.height))?;
                self.shape = true;
            }
            RegisterBuffer::OP => {
                let req = RegisterBuffer::decode(msg)?;
                let quota = handle.ok_or(BAD_MESSAGE)?;
                let mut writer = None;
                let registered = self.state.register(&req, |len| {
                    let original = Owned(vmo_create_charged(quota.0, len).map_err(from_error)?);
                    let read =
                        Owned(handle_duplicate(original.0, rights::READ).map_err(from_error)?);
                    writer = Some(Owned(
                        handle_duplicate(
                            original.0,
                            rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER,
                        )
                        .map_err(from_error)?,
                    ));
                    Ok(read)
                })?;
                let mut b = wire(|b| registered.encode(b))?;
                set_txid(&mut b, h.txid)?;
                return Ok((b, writer));
            }
            Commit::OP => {
                let c = Commit::decode(msg)?;
                let alpha = self.state.format(c.buffer)? == ARGB8888;
                let (source, (candidate, credit)) = self.state.accept(&c, seat.epoch, |r| {
                    let pages = (u64::from(r.w) * u64::from(r.h) * 4).div_ceil(4096);
                    let credit = self
                        .pool
                        .reserve(pages)
                        .inspect_err(|_| self.owed.short(pages))?;
                    Ok((Candidate::with_alpha(r, alpha)?, credit))
                })?;
                let source = source.0;
                self.owed.clear();
                if let Some(t) = &mut self.timing {
                    t.started = clock_get();
                    t.edits.accepted(c.commit);
                }
                self.work = Some(Work {
                    _credit: credit,
                    source,
                    candidate,
                });
            }
            Unregister::OP => self.state.unregister(Unregister::decode(msg)?.buffer)?,
            Destroy::OP => {
                Destroy::decode(msg)?;
                self.closing = true;
            }
            RequestFrame::OP => {
                RequestFrame::decode(msg)?;
                self.owed.requested();
            }
            _ => return Err(UNSUPPORTED),
        }
        Ok((reply(h, OK), None))
    }
}

pub struct Client {
    permit: u32,
    watching: bool,
    component: Option<Component>,
    supplied: Option<(Owned, Owned)>,
    said: crate::leaving::Said,
    panel_click_until: u64,
    panel_child: bool,
    _transient: Option<crate::family::Reservation>,
    pool: crate::budget::Copies,
    pub observer: crate::observe::Observer,
    pub binding: Binding,
    pub id: u64,
    pub child: Option<Box<Client>>,
    sequence: u32,
    basic: Option<Owned>,
    port: Handle,
    log: Handle,
    key: u64,
    expires: u64,
    hello: bool,
    pub initial_offset: (u32, u32),
    pub identity: Option<crate::restore::Key>,
    pub saved: Option<crate::restore::Saved>,
    features: u64,
    live: Option<Live>,
}

pub struct Usage {
    pub handles: usize,
    pub queued: usize,
    pub buffer_pages: u64,
    pub copy_pages: u64,
}

impl Client {
    pub fn usage(&self) -> Usage {
        let mut handles =
            usize::from(self.basic.is_some()) + 2 * usize::from(self.supplied.is_some());
        let (mut queued, mut buffer_pages, mut copy_pages) = (0, 0, 0);
        if let Some(s) = &self.live {
            let (pending, transfers) = s.output.usage();
            let (buffers, pages) = s.state.buffer_usage();
            handles += 1 + transfers + buffers;
            queued = pending;
            buffer_pages = pages;
            copy_pages = s.work.as_ref().map_or(0, |w| w._credit.pages());
        }
        Usage {
            handles,
            queued,
            buffer_pages,
            copy_pages,
        }
    }

    pub fn reserve(
        port: Handle,
        log: Handle,
        binding: Binding,
        pool: crate::budget::Copies,
    ) -> Result<(Self, Handle), Error> {
        let key = 4 + 2 * binding.launch;
        let (basic, other) = pair(port, key)?;
        Ok(Self::from_pair(port, log, binding, pool, basic, other))
    }
    /// The caller passes ownership of both pairs, even on failure. Never
    /// replace an invalid pair with a queue owned by the display service.
    pub fn component(
        port: Handle,
        log: Handle,
        binding: Binding,
        pool: crate::budget::Copies,
        profile: Component,
        ends: [Handle; 4],
    ) -> Result<(Self, Handle), Error> {
        let [a, b, c, d] = ends.map(Owned);
        wait_async(
            a.0,
            SIG_READABLE | SIG_PEER_CLOSED,
            port,
            4 + 2 * binding.launch,
        )?;
        let (mut client, end) = Self::from_pair(port, log, binding, pool, a, b);
        client.supplied = Some((c, d));
        client.component = Some(profile);
        client.observer.grants = crate::budget::grants(profile);
        Ok((client, end))
    }
    fn from_pair(
        port: Handle,
        log: Handle,
        binding: Binding,
        pool: crate::budget::Copies,
        basic: Owned,
        other: Owned,
    ) -> (Self, Handle) {
        let key = 4 + 2 * binding.launch;
        let client = Self {
            component: None,
            permit: 0,
            watching: false,
            supplied: None,
            said: Default::default(),
            panel_click_until: 0,
            panel_child: false,
            _transient: None,
            pool,
            id: binding.launch,
            child: None,
            sequence: 0,
            observer: Default::default(),
            binding,
            basic: Some(basic),
            port,
            log,
            key,
            expires: deadline_after(8_000_000_000),
            hello: false,
            initial_offset: (0, 0),
            identity: None,
            saved: None,
            features: 0,
            live: None,
        };
        let h = other.0;
        std::mem::forget(other);
        (client, h)
    }
    #[cfg(feature = "desktop-tests")]
    pub fn at_barrier(&self, after_submit: bool, require_resize: bool) -> bool {
        self.live.as_ref().is_some_and(|s| {
            if require_resize && s.state.serial == 1 {
                return false;
            }
            if after_submit {
                matches!(s.state.pending.map(|p| p.phase), Some(Phase::Submitted(_)))
            } else {
                s.work.is_some()
            }
        })
    }
    /// Intersect with broker policy. Old messages already delivered cannot
    /// be recalled. No future observation, registration or frame can exercise
    /// a removed grant. Observation survives loss of a drawing role.
    pub fn exchange(
        &mut self,
        desk: &mut Desk,
        launch: u64,
        q: sumi_proto::window::admission::Evidence,
    ) -> Result<(), Status> {
        use sumi_proto::window::admission::Purpose;
        let s = self.live.as_mut().ok_or(sumi_proto::UNAVAILABLE)?;
        if matches!(q.purpose, Purpose::Hover | Purpose::Drop | Purpose::Deliver) {
            let now = clock_get();
            if s.mapped && !s.lost && !desk.suspended {
                return desk.drag_target(s.state.id, q, now);
            }
            desk.drag_refused(s.state.id, q, now);
            return Err(sumi_proto::UNAVAILABLE);
        }
        if !desk.active(s.state.id, s.standing()) {
            return Err(sumi_proto::UNAVAILABLE);
        }
        if q.purpose == sumi_proto::window::admission::Purpose::Active {
            return Ok(());
        }
        let now = clock_get();
        s.keyboard.exchange(q, now)?;
        if q.purpose == Purpose::Drag {
            desk.drag_start(s.state.id, launch, q, now)?;
        }
        Ok(())
    }
    /// `exchange`, and a line in the log if it was about the clipboard.
    pub fn answer(
        &mut self,
        desk: &mut Desk,
        launch: u64,
        q: sumi_proto::window::admission::Evidence,
    ) -> Result<(), Status> {
        let pressed = self.live.as_ref().and_then(|s| s.keyboard.pressed(&q));
        let answer = self.exchange(desk, launch, q);
        if let Some(s) = self.live.as_mut()
            && let Some(note) = s.keyboard.note(&q, pressed, clock_get(), answer.is_ok())
        {
            let _ = sumi_rt::debug_format(self.log, format_args!("{note}"));
        }
        answer
    }
    pub fn consume_permission(
        &mut self,
        desk: &Desk,
        q: sumi_proto::app::permissions::Request,
    ) -> Result<(), Status> {
        let s = self.live.as_mut().ok_or(sumi_proto::UNAVAILABLE)?;
        if !desk.active(s.state.id, s.standing()) {
            return Err(sumi_proto::UNAVAILABLE);
        }
        s.keyboard.consume(
            &Activate {
                epoch: q.epoch,
                serial: q.serial,
                target: s.state.id,
            },
            clock_get(),
        )
    }
    pub fn restrict(
        &mut self,
        desk: &mut Desk,
        remaining: crate::observe::Grants,
    ) -> Result<(), Error> {
        self.observer.revoke(remaining);
        let grants = self.observer.grants;
        desk.keep_keys(self.id, grants);
        if !grants.pick || grants.fields & desktop::GEOMETRY == 0 {
            let _ = desk.cancel_pick(self.id);
        }
        if let Some(s) = self.live.as_mut() {
            let role = s.state.geometry.role;
            if role != 0 && !grants.role(role) {
                if !matches!(s.state.pending.map(|p| p.phase), Some(Phase::Submitted(_))) {
                    s.discard(HIDDEN)?;
                }
                if s.mapped {
                    desk.detach_role(self.id);
                    s.mapped = false;
                    s.covered = false;
                }
            }
        }
        Ok(())
    }
    /// More rights. A picture for a role it did not have was refused.
    pub fn widen(&mut self, grants: crate::observe::Grants) {
        self.observer.grants = grants;
        if let Some(s) = self.live.as_mut() {
            s.owed.again();
        }
    }
    pub fn restore_before_hello(&mut self, saved: crate::restore::Saved) -> Result<(), Status> {
        if self.hello || self.live.is_some() || self.saved.is_some() {
            return Err(sumi_proto::BUSY);
        }
        self.saved = Some(saved);
        Ok(())
    }
    /// None before the client makes its window.
    pub fn standing(&self) -> Option<crate::observe::Standing> {
        self.live.as_ref().map(Live::standing)
    }
    pub fn mapped(&self) -> bool {
        self.live.as_ref().is_some_and(|s| s.mapped)
    }
    /// In words for the log, after `e` ended this client.
    pub fn leaving(&self, e: Error) -> &'static str {
        let closing = self.live.as_ref().is_some_and(|s| s.closing);
        crate::leaving::reason(e, closing, !self.expired())
    }
    pub fn awaiting_hello(&self) -> bool {
        !self.hello && !self.expired()
    }
    pub fn expired(&self) -> bool {
        !self.hello && clock_get() >= self.expires
    }
    pub fn deadline(&self) -> u64 {
        if !self.hello {
            return self.expires;
        }
        if let Some(s) = &self.live {
            if s.work.is_some() {
                return 0;
            }
            if let Some(at) = s.output.deadline() {
                return at;
            }
            // A client that does not read is not told where the sheet is.
            let told = s.told.deadline().filter(|_| s.output.can_input());
            return s.quiet.wake([s.resize_at, told], s.unseen.deadline());
        }
        WAIT_FOREVER
    }
    fn install(&mut self, g: Geometry, title: String) -> Result<Owned, Status> {
        if let Some(profile) = self.component {
            crate::budget::check(profile, g)?;
        }
        let (end, peer) = if self.panel_child || self.component.is_some() {
            let (a, b) = self.supplied.take().ok_or(BAD_MESSAGE)?;
            wait_async(a.0, SIG_READABLE | SIG_PEER_CLOSED, self.port, self.key + 1)
                .map_err(from_error)?;
            (a, b)
        } else {
            pair(self.port, self.key + 1).map_err(from_error)?
        };

        let mut s = Live {
            end,
            pool: self.pool.clone(),
            owed: Default::default(),
            state: Surface::negotiated(self.id, g, self.features),
            // Both ways to create a window come through here. `SetTitle` refuses
            // such characters itself.
            title: crate::caption::clean(title),
            shape: false,
            initial: None,
            restore: None,
            activity: None,
            work: None,
            mapped: false,
            covered: false,
            // `sync` tells it, once a frame has shown it.
            focused: false,
            resize_at: None,
            told: Default::default(),
            unseen: Default::default(),
            closing: false,
            output: Outbox::new(),
            quiet: Quiet::default(),
            focus_due: false,
            input_epoch: 0,
            keyboard: Default::default(),
            lost: false,
            lost_keys: false,
            timing: (std::env::args().skip(1).any(|s| s == "--frame-timings"))
                .then(FrameTiming::default),
        };
        let r = g.content;
        let configure = Configure {
            serial: 1,
            width: r.w,
            height: r.h,
            scale: 1,
            state: g.mode,
        };
        s.event(|b| configure.encode(b)).map_err(from_error)?;
        s.focus(false).map_err(from_error)?;
        self.live = Some(s);

        Ok(peer)
    }
    fn bootstrap(
        &mut self,
        h: Header,
        msg: &[u8],
        desk: &mut Desk,
        l: &AttachedDesktop,
        seat: &SeatState,
        supplied: Option<(Owned, Owned)>,
    ) -> Result<(Vec<u8>, Option<Owned>), Status> {
        let mut endpoint = None;
        let mut bytes = match h.ordinal {
            Hello::OP if !self.hello => {
                let mut welcome = Hello::decode(msg)?.negotiate(self.binding.generation)?;
                if self.component.is_some() {
                    if welcome.features & (FEATURE_POLICY | desktop::FEATURE_DESKTOP)
                        != FEATURE_POLICY | desktop::FEATURE_DESKTOP
                    {
                        return Err(UNSUPPORTED);
                    }
                    welcome.features &= !(FEATURE_FULLSCREEN | FEATURE_SHAPE);
                    if self.component != Some(Component::Panel) {
                        welcome.features &= !FEATURE_FAMILY;
                    }
                }
                self.hello = true;
                self.features = welcome.features;
                wire(|b| welcome.encode(b))?
            }
            CreateChild::OP if self.hello && self.features & FEATURE_FAMILY != 0 => {
                let req = CreateChild::decode(msg)?;
                let panel = self.component == Some(Component::Panel);
                if panel
                    && (supplied.is_none()
                        || req.role != POPUP
                        || clock_get() >= self.panel_click_until)
                {
                    return Err(sumi_proto::UNAVAILABLE);
                }
                let parent = self
                    .live
                    .as_ref()
                    .filter(|s| {
                        s.mapped && !s.closing && !s.covered && (s.focused || panel) && seat.enabled
                    })
                    .ok_or(sumi_proto::UNAVAILABLE)?;
                let seq = self.sequence.checked_add(1).ok_or(sumi_proto::NO_SPACE)?;
                let (id, g, credit) = crate::family::Parent {
                    id: self.id,
                    geometry: parent.state.geometry,
                    occupied: self.child.is_some(),
                    panel,
                }
                .reserve(&self.pool, seq, &req, (l.width, l.height))?;
                let mut child = Box::new(Client {
                    component: None,
                    permit: 0,
                    watching: false,
                    supplied: None,
                    said: self.said.child(),
                    panel_click_until: 0,
                    panel_child: false,
                    _transient: credit,
                    pool: self.pool.clone(),
                    binding: self.binding,
                    id,
                    child: None,
                    sequence: 0,
                    observer: Default::default(),
                    basic: None,
                    port: self.port,
                    log: self.log,
                    key: 4 + 2 * id,
                    expires: 0,
                    hello: true,
                    initial_offset: (0, 0),
                    identity: None,
                    saved: None,
                    features: self.features & (FEATURE_ALPHA | FEATURE_INPUT),
                    live: None,
                });
                if panel {
                    child.supplied = supplied;
                    child.panel_child = true;
                    self.panel_click_until = 0;
                }
                endpoint = Some(child.install(g, req.title)?);
                desk.child_made(id, req.y);
                self.sequence = seq;
                self.child = Some(child);
                wire(|b| ChildCreated { surface: id }.encode(b))?
            }
            CreateSurface::OP if self.hello => {
                let req = CreateSurface::decode(msg)?;
                if self.live.is_some() {
                    return Err(BUSY);
                }
                let mut g = if let Some(profile) = self.component {
                    crate::budget::initial(profile, (l.width, l.height), (req.width, req.height))?
                } else {
                    Geometry::initial((l.width, l.height), req.width, req.height, self.features)?
                };
                g.policy = self.features & FEATURE_POLICY != 0;
                if self.component.is_none() {
                    let r = &mut g.content;
                    r.x =
                        r.x.saturating_add(self.initial_offset.0)
                            .min(l.width - r.w - 4);
                    r.y =
                        r.y.saturating_add(self.initial_offset.1)
                            .min(l.height - r.h - 4);
                }
                let restore = self.saved.and_then(|s| s.seat(l)).filter(|_| g.policy);
                if let Some(p) = restore {
                    g = p.geometry(g, false).ok_or(BAD_MESSAGE)?;
                }
                endpoint = Some(self.install(g, req.title)?);
                if let Some(s) = self.live.as_mut() {
                    s.restore = restore;
                }
                wire(|b| {
                    Created {
                        surface: self.binding.launch,
                    }
                    .encode(b)
                })?
            }
            _ => return Err(UNSUPPORTED),
        };
        set_txid(&mut bytes, h.txid)?;
        Ok((bytes, endpoint))
    }
    pub fn surface_packet(&self, p: &Packet) -> bool {
        p.key == self.key + 1
    }
    pub fn packet(
        &mut self,
        p: &Packet,
        desk: &mut Desk,
        l: &AttachedDesktop,
        seat: &SeatState,
        target: Option<&Client>,
    ) -> Result<(), Error> {
        let session = self.basic.is_some() && p.key == self.key;
        let end = if session {
            self.basic.as_ref().ok_or(Error::Invalid)?.0
        } else if p.key == self.key + 1
            && let Some(s) = &self.live
        {
            s.end.0
        } else {
            return Ok(());
        }; // retired key
        if p.data[1] & u64::from(SIG_PEER_CLOSED) != 0 {
            return Err(Error::PeerClosed);
        }
        let mut buf = [0; 2048];
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        let mut info = MsgInfo::default();
        // An oversized message stays queued. Terminate this client on any
        // read error, so the unread handles die with the channel.
        channel_read(end, &mut buf, &mut handles, &mut info)?;
        let mut given = handles[..info.handles as usize]
            .iter()
            .copied()
            .map(Owned)
            .collect::<Vec<_>>();
        let msg = &buf[..info.bytes as usize];
        let h = Header::decode(msg).map_err(|_| Error::Invalid)?;
        if h.txid == 0 || h.flags != 0 || h.status != OK {
            return Err(Error::Invalid);
        }
        if !self.binding.matches(&info.stamp) {
            channel_write(end, &reply(h, from_error(Error::AccessDenied)), &[])?;
            if self.hello || !session {
                return Err(Error::AccessDenied);
            }
        } else if session {
            let result = if given.is_empty() {
                self.bootstrap(h, msg, desk, l, seat, None)
            } else if given.len() == 2
                && h.ordinal == CreateChild::OP
                && self.component == Some(Component::Panel)
            {
                let partner = given.pop().unwrap();
                self.bootstrap(h, msg, desk, l, seat, Some((given.pop().unwrap(), partner)))
            } else {
                Err(BAD_MESSAGE)
            };
            let (bytes, handle) = result.unwrap_or_else(|e| (reply(h, e), None));
            transfer(end, &bytes, handle)?;
        } else {
            let s = self.live.as_mut().unwrap();
            if s.closing {
                return Err(Error::PeerClosed);
            }
            s.quiet.heard();
            if matches!(
                h.ordinal,
                watch::ReadTile::OP | watch::Perform::OP | watch::PermitCommand::OP
            ) {
                // Sensitive replies and synthetic commands never wait in
                // an outbox across a change of seat. Preserve FIFO order.
                let result = (|| -> Result<Vec<u8>, Status> {
                    if !given.is_empty() {
                        return Err(BAD_MESSAGE);
                    }
                    if self.features & watch::FEATURE_WATCH == 0
                        || self.basic.is_none()
                        || self.component.is_some()
                    {
                        return Err(UNSUPPORTED);
                    }
                    if h.ordinal == watch::PermitCommand::OP {
                        self.permit = watch::PermitCommand::decode(msg)?.command;
                        return Ok(reply(h, OK));
                    }
                    if !s.output.is_empty() {
                        return Err(BUSY);
                    }
                    let other = target
                        .filter(|c| {
                            c.component.is_none()
                                && c.binding.uid == self.binding.uid
                                && c.binding.generation == self.binding.generation
                        })
                        .ok_or(sumi_proto::UNAVAILABLE)?;
                    let live = other
                        .live
                        .as_ref()
                        .filter(|v| v.mapped && !v.closing)
                        .ok_or(sumi_proto::UNAVAILABLE)?;
                    if h.ordinal == watch::ReadTile::OP {
                        let q = watch::ReadTile::decode(msg)?;
                        let tile = desk.tile(self.id, self.binding.generation, &q)?;
                        let mut b = vec![0; 4160];
                        let n = tile.encode(&mut b)?;
                        set_txid(&mut b, h.txid)?;
                        b.truncate(n);
                        return Ok(b);
                    }
                    let q = watch::Perform::decode(msg)?;
                    let event =
                        desk.synthetic(self.id, self.binding.generation, &q, other.permit)?;
                    if !live.output.is_empty() {
                        return Err(BUSY);
                    }
                    channel_write(live.end.0, &wire(|b| event.encode(b))?, &[])
                        .map_err(from_error)?;
                    Ok(reply(h, OK))
                })();
                match result {
                    Ok(bytes) if s.output.is_empty() => channel_write(end, &bytes, &[])?,
                    Ok(bytes) => s.output.push(bytes, None)?,
                    Err(status) => s.output.push(reply(h, status), None)?,
                }
                return wait_async(end, SIG_READABLE | SIG_PEER_CLOSED, self.port, p.key);
            }
            let result = if matches!(h.ordinal, desktop::Manage::OP | desktop::Role::OP) {
                let ready = if !given.is_empty() {
                    Err(BAD_MESSAGE)
                } else if self.features & desktop::FEATURE_DESKTOP == 0 || self.basic.is_none() {
                    Err(UNSUPPORTED)
                } else if !s.output.can_admit() {
                    Err(BUSY)
                } else if !seat.enabled {
                    Err(sumi_proto::UNAVAILABLE)
                } else {
                    Ok(())
                };
                if h.ordinal == desktop::Manage::OP {
                    // The desk counts the switcher's answers, refused or not.
                    desktop::Manage::decode(msg)
                        .map_err(|e| ready.err().unwrap_or(e))
                        .and_then(|q| {
                            let (rights, generation) =
                                (self.observer.grants, self.binding.generation);
                            desk.manage_by(self.id, l, rights, generation, &q, ready)
                        })
                        .map(|()| (reply(h, OK), None))
                } else if let Err(e) = ready {
                    Err(e)
                } else {
                    let by = crate::Asked {
                        id: self.id,
                        geometry: s.state.geometry,
                        before: s.initial,
                        busy: s.state.pending.is_some()
                            || s.restore.is_some()
                            || s.mapped && s.state.geometry.role == 0,
                        saved: s.restore,
                    };
                    let mut gives_up = false;
                    match desktop::Role::decode(msg).and_then(|q| {
                        let (rights, generation) = (self.observer.grants, self.binding.generation);
                        gives_up = q.role == desktop::SHEET && desk.gives_up(self.id, q.x);
                        let g = desk.ask_role(l, rights, generation, &q, by)?;
                        if let Some(profile) = self.component {
                            crate::budget::check(profile, g)?;
                        }
                        Ok((q.role, g))
                    }) {
                        Ok((desktop::SHEET, g)) => {
                            if gives_up {
                                let _ = sumi_rt::debug_write(
                                    self.log,
                                    "sheet closed without a picture",
                                );
                            }
                            // `desk` has it all now, and gives a window form its
                            // state and its place.
                            (s.restore, s.initial) = (None, None);
                            s.configure(g)?;
                            let key = desk.sheet_keys(self.id);
                            if key != s.focused {
                                s.focused = key;
                                s.focus(key)?;
                            }
                            s.told.asked();
                            Ok((reply(h, OK), None))
                        }
                        Ok((_, g)) => {
                            s.configure(g)?;
                            if s.focused
                                && !matches!(
                                    self.component,
                                    Some(Component::Launcher | Component::Switcher)
                                )
                            {
                                s.focused = false;
                                s.focus(false)?
                            }
                            if s.mapped {
                                desk.apply_shape(s.state.id, g);
                            }
                            Ok((reply(h, OK), None))
                        }
                        Err(e) => Err(e),
                    }
                }
            } else if matches!(h.ordinal, desktop::Observe::OP | desktop::Hotkey::OP) {
                use desktop::*;
                if !given.is_empty() {
                    Err(BAD_MESSAGE)
                } else if self.features & FEATURE_DESKTOP == 0 || self.basic.is_none() {
                    Err(UNSUPPORTED)
                } else if !s.output.can_admit() {
                    Err(BUSY)
                } else if !seat.enabled {
                    Err(sumi_proto::UNAVAILABLE)
                } else {
                    let generation = self.binding.generation;
                    let response = if h.ordinal == Hotkey::OP {
                        Hotkey::decode(msg).and_then(|q| {
                            if q.generation != generation {
                                return Err(sumi_proto::UNAVAILABLE);
                            }
                            if q.action == chooser::SHOW_LAUNCHER
                                && self.component == Some(Component::Panel)
                            {
                                if q.key != chooser::SPACE
                                    || q.mods != sumi_proto::screen::mods::SUPER
                                    || !self.observer.grants.role(PANEL)
                                    || s.state.geometry.role != PANEL
                                    || !s.mapped
                                    || s.lost
                                {
                                    return Err(sumi_proto::UNAVAILABLE);
                                }
                                desk.request_start(l, sumi_rt::clock_get())?;
                                return Ok(None);
                            }
                            desk.bind_key(self.id, self.observer.grants, &q)?;
                            // Session verification can precede the launcher's
                            // initial scan. Mark registration, never keystrokes.
                            if s.timing.is_some() && self.component == Some(Component::Launcher) {
                                let _ =
                                    sumi_rt::debug_write(self.log, "launcher shortcuts registered");
                            } else if s.timing.is_some()
                                && self.observer.grants.role(SHEET)
                                && q.action != 0
                            {
                                let _ =
                                    sumi_rt::debug_write(self.log, "sheet shortcuts registered");
                            }
                            Ok(None)
                        })
                    } else {
                        Observe::decode(msg).and_then(|q| {
                            self.observer.check(generation, &q)?;
                            match q.query {
                                PICK => desk.start_pick(self.id, q.fields).map(|()| None),
                                CANCEL_PICK => desk.cancel_pick(self.id).map(|()| None),
                                _ => self.observer.query(desk, generation, &q),
                            }
                        })
                    };
                    match response {
                        Ok(event) => {
                            if let Some(v) = event {
                                s.event(|b| v.encode(b))?;
                            }
                            Ok((reply(h, OK), None))
                        }
                        Err(e) => Err(e),
                    }
                }
            } else if matches!(h.ordinal, SetTextInput::OP | SetPointer::OP | Activate::OP) {
                if !given.is_empty() {
                    Err(BAD_MESSAGE)
                } else if self.features & FEATURE_INPUT == 0 {
                    Err(UNSUPPORTED)
                } else if !s.output.can_admit() {
                    Err(BUSY)
                } else if !seat.enabled
                    || s.lost
                    || !crate::keyboard::may_ask(
                        h.ordinal,
                        s.focused && s.mapped && desk.focused(s.state.id),
                    )
                {
                    Err(sumi_proto::UNAVAILABLE)
                } else {
                    let mut mode = None;
                    let status = match h.ordinal {
                        SetTextInput::OP => SetTextInput::decode(msg).map(|q| {
                            if !q.enabled {
                                s.reset_edits();
                            }
                            s.keyboard.set_text(q.enabled);
                        }),
                        SetPointer::OP if self.component.is_some() => Err(UNSUPPORTED),
                        SetPointer::OP => SetPointer::decode(msg).and_then(|q| {
                            desk.constrain(s.state.id, q.mode)?;
                            mode = Some(q.mode);
                            Ok(())
                        }),
                        _ => Activate::decode(msg).and_then(|q| {
                            s.keyboard.consume(&q, clock_get())?;
                            desk.activate_family(s.state.id, q.target)
                        }),
                    };
                    if let Some(mode) = mode {
                        s.event(|b| PointerMode { mode }.encode(b))?;
                    }
                    status.map(|()| (reply(h, OK), None))
                }
            } else if h.ordinal == RequestFullscreen::OP {
                let request = if !given.is_empty() {
                    Err(BAD_MESSAGE)
                } else if self.features & FEATURE_FULLSCREEN == 0 || self.basic.is_none() {
                    Err(UNSUPPORTED)
                } else if !s.output.can_admit() {
                    Err(BUSY)
                } else if !seat.enabled {
                    Err(sumi_proto::UNAVAILABLE)
                } else {
                    RequestFullscreen::decode(msg).and_then(|req| s.fullscreen(desk, l, &req))
                };
                match request {
                    Ok(g) => {
                        s.configure(g)?;
                        Ok((reply(h, OK), None))
                    }
                    Err(e) => Err(e),
                }
            } else if h.ordinal == Commit::OP
                && s.state.geometry.role != 0
                && (!self.observer.grants.role(s.state.geometry.role)
                    || (matches!(
                        self.component,
                        Some(Component::Launcher | Component::Switcher)
                    ) && !desk.choosing(self.id)))
            {
                Err(sumi_proto::UNAVAILABLE)
            } else if h.ordinal == SetShape::OP
                && (desk.is_sheet(s.state.id)
                    || desk.focused(s.state.id) && desk.pointer.mode != FREE_POINTER)
            {
                Err(BUSY)
            } else if given.len() > 1 {
                Err(BAD_MESSAGE)
            } else {
                let result = s.request(h, msg, given.pop(), seat, l, self.features);
                // At once: the next message or a drag is answered with the place
                // in the layer, and that replaces this copy.
                if std::mem::take(&mut s.shape)
                    && s.mapped
                    && let Some(g) = desk.placement_with(self.id, Some(s.state.geometry))
                {
                    s.configure(g)?;
                }
                result
            };
            let refused = h.ordinal == RegisterBuffer::OP
                && result
                    .as_ref()
                    .is_err_and(|e| *e == from_error(Error::NoMemory));
            if self.said.shortage(refused, s.state.drawable()) {
                let r = s.state.geometry.content;
                let _ = debug_format(
                    self.log,
                    format_args!(
                        "launch {} got no memory for a picture of {}x{} ({} pages)",
                        self.binding.launch,
                        r.w,
                        r.h,
                        (u64::from(r.w) * u64::from(r.h) * 4).div_ceil(4096)
                    ),
                );
            }
            let away = h.ordinal == Commit::OP
                && !seat.enabled
                && result
                    .as_ref()
                    .is_err_and(|e| *e == sumi_proto::UNAVAILABLE);
            if self.said.away(away, s.mapped) {
                let _ = debug_format(
                    self.log,
                    format_args!(
                        "launch {} waits for the seat with its first picture",
                        self.binding.launch
                    ),
                );
            }
            let (bytes, handle) = result.unwrap_or_else(|e| (reply(h, e), None));
            if s.closing {
                s.discard(HIDDEN)?;
            }
            s.output.push(bytes, handle)?;
        }
        wait_async(end, SIG_READABLE | SIG_PEER_CLOSED, self.port, p.key)
    }

    /// In the slow fixture only, exercise a real blocked channel and
    /// lose the final release. No fake timer or input wakes the retry.
    #[cfg(feature = "desktop-tests")]
    pub fn blocked_reader(&mut self) -> Result<(), Error> {
        for _ in 0..sumi_abi::CHANNEL_QUEUE_MAX + 6 {
            let events = vec![LocalInput {
                time_ns: clock_get(),
                kind: KEY,
                code: 4,
                value: 0,
                mods: 0,
                position: None,
            }];
            self.input(Routing {
                geometry: None,
                actions: vec![Action::Input(events)],
            })?;
            let s = self.live.as_mut().ok_or(Error::Invalid)?;
            s.flush()?;
            if s.lost {
                let _ = sumi_rt::debug_write(self.log, "client pressure reset owed");
                return Ok(());
            }
        }
        Err(Error::Invalid)
    }
    pub fn request_close(&mut self) -> Result<(), Error> {
        if let Some(s) = self.live.as_mut().filter(|s| s.mapped && !s.closing) {
            s.event(|b| CloseRequested {}.encode(b))?;
        }
        Ok(())
    }
    pub fn input(&mut self, routing: Routing) -> Result<(), Error> {
        let Some(s) = self.live.as_mut() else {
            return Ok(());
        };
        if s.closing {
            // It has given its window back and reads nothing more. The window can
            // still be in front, so the person has to pause for the next one.
            for action in &routing.actions {
                if let Action::Input(events) = action {
                    s.lost_keys |= crate::keyboard::types(events);
                }
            }
            return Ok(());
        }
        if !s.mapped && !matches!(routing.actions.as_slice(), [Action::Shortcut(_)]) {
            return Ok(());
        }
        if let Some(g) = routing.geometry {
            s.configure(g)?;
        }
        let gestures = self.features & FEATURE_INPUT != 0;
        for action in routing.actions.into_iter().flat_map(|action| match action {
            Action::Input(events) if gestures => crate::keyboard::parts(events)
                .into_iter()
                .map(Action::Input)
                .collect(),
            action => vec![action],
        }) {
            match action {
                Action::Focus(on) => {
                    s.focused = on;
                    s.focus_due = true;
                    s.keyboard.reset();
                    if s.quiet.tell() {
                        s.focus(on)?;
                    }
                }
                Action::Dismiss => {
                    let _ = sumi_rt::debug_write(self.log, "surface dismissed");
                    return Err(Error::PeerClosed);
                }
                Action::Shortcut(action) => s.event(|b| {
                    desktop::Shortcut {
                        generation: self.binding.generation,
                        action,
                    }
                    .encode(b)
                })?,
                Action::Pointer(mode) => s.event(|b| PointerMode { mode }.encode(b))?,
                Action::Close => s.event(|b| CloseRequested {}.encode(b))?,
                Action::Input(events) => {
                    // Several parts of one batch are no sign of a client that
                    // does not read.
                    if !s.output.can_input() {
                        s.flush()?;
                    }
                    if !s.output.takes_input(&mut s.lost) {
                        s.lost_keys |= crate::keyboard::types(&events);
                        s.reset_edits();
                        continue;
                    }
                    if s.focus_due {
                        s.focus(s.focused)?;
                    }
                    if self.component == Some(Component::Panel)
                        && events.iter().any(|e| {
                            e.kind == BUTTON
                                && e.value == 0
                                && e.position.is_some_and(|(x, y)| {
                                    (x as u32) < s.state.geometry.content.w
                                        && (y as u32) < s.state.geometry.content.h
                                })
                        })
                    {
                        self.panel_click_until = deadline_after(2_000_000_000);
                    }
                    let epoch = s.input_epoch;
                    let (edits, gesture) = if self.features & FEATURE_INPUT != 0 && s.focused {
                        (
                            s.keyboard.edits(&events),
                            s.keyboard
                                .issue(epoch, clock_get(), &events)
                                .map_err(|_| Error::Invalid)?,
                        )
                    } else {
                        (Vec::new(), None)
                    };
                    // Protected prompts belong to dispd. Only sample ordinary
                    // focused application roots on the current input epoch.
                    let measure = s.timing.is_some()
                        && self.component.is_none()
                        && self.id == self.binding.launch
                        && s.focused
                        && !s.covered
                        && s.state.geometry.role == 0
                        && edits.iter().any(|e| e.kind == COMMIT_TEXT);
                    if self.features & FEATURE_ORDERED != 0 && !edits.is_empty() {
                        s.event(|b| {
                            OrderedInput {
                                epoch,
                                events,
                                edits,
                            }
                            .encode(b)
                        })?;
                    } else {
                        s.event(|b| WindowInput { epoch, events }.encode(b))?;
                        if !edits.is_empty() {
                            s.event(|b| TextInput { epoch, edits }.encode(b))?;
                        }
                    }
                    // Both ordered and separate text input enqueue edits last,
                    // before any gesture. Delivery can be delayed by backpressure.
                    if measure && let Some(t) = &mut s.timing {
                        t.edits.queued(s.output.usage().0);
                    }
                    if let Some(g) = gesture {
                        s.event(|b| g.encode(b))?;
                    }
                }
            }
        }
        Ok(())
    }
    pub fn state(&mut self, state: &SeatState) -> Result<(), Error> {
        self.panel_click_until = 0;
        if self.panel_child {
            return Err(Error::PeerClosed);
        }
        if let Some(s) = &mut self.live {
            s.discard(HIDDEN)?;
            s.focus(state.enabled && s.focused)?;
            // Withdraw immediately. Announce new authority in sync only
            // after the matching watched scene has reached the display.
            if std::mem::take(&mut self.watching) {
                s.event(|b| {
                    watch::WatchChanged {
                        epoch: state.epoch,
                        operation: 0,
                        target: 0,
                    }
                    .encode(b)
                })?;
            }
            if state.enabled {
                s.owed.again();
            }
        }
        Ok(())
    }
    /// Called after membership or order changes and before painting. A
    /// frozen submission still receives its real outcome if later covered.
    pub fn sync(&mut self, desk: &mut Desk, seat: &SeatState) -> Result<(), Error> {
        if let Some(s) = self.live.as_mut().filter(|s| !s.closing) {
            let generation = self.binding.generation;
            if self.features & watch::FEATURE_WATCH != 0
                && !self.watching
                && let Some(w) = seat.watch
                && desk
                    .watched_layer(self.id, generation, w.target, seat.epoch, w.operation)
                    .is_ok()
            {
                s.event(|b| {
                    watch::WatchChanged {
                        epoch: seat.epoch,
                        operation: w.operation,
                        target: w.target,
                    }
                    .encode(b)
                })?;
                self.watching = true;
            }
            if let Some((fields, id)) = desk.controls.answers.remove(&self.id) {
                let v = self
                    .observer
                    .pick(desk, generation, fields, id.filter(|_| seat.enabled))
                    .map_err(|_| Error::Invalid)?;
                s.event(|b| v.encode(b))?;
            }
            if seat.enabled
                && let Some(v) = self
                    .observer
                    .changes(desk, generation, s.output.can_input())
                    .map_err(|_| Error::Invalid)?
            {
                s.event(|b| v.encode(b))?;
            }
            if seat.enabled
                && self.features & desktop::FEATURE_WORKSPACE != 0
                && let Some(v) = self
                    .observer
                    .workspace(desk, generation, s.output.can_input())
            {
                s.event(|b| v.encode(b))?;
            }
            if !s.mapped {
                // Its first picture may have been refused.
                s.redraw(seat)?;
                return s.flush();
            }
        }
        let Some(s) = self.live.as_mut().filter(|s| s.mapped && !s.closing) else {
            return Ok(());
        };
        if desk.take_dismissed(self.id) {
            let _ = sumi_rt::debug_write(self.log, "surface dismissed");
            return Err(Error::PeerClosed);
        }
        if let Some(g) = desk.placement(self.id) {
            if let Some(profile) = self.component {
                crate::budget::check(profile, g).map_err(|_| Error::Invalid)?;
            }
            s.configure(g)?;
        }
        s.tell_focus(desk, seat)?;
        if let Some(lost) = desk.take_reset(s.state.id) {
            if lost.pointer {
                let mode = FREE_POINTER;
                s.event(|b| PointerMode { mode }.encode(b))?;
            }
            if lost.keys {
                s.focus(seat.enabled && s.focused)?;
            }
        }
        // Only the root publishes family activity. Child messages can be
        // read independently without inventing a second app activation.
        if self.basic.is_some() && self.features & FEATURE_ACTIVITY != 0 {
            let id = s.state.id;
            let child = self
                .child
                .as_ref()
                .filter(|c| c.mapped())
                .map_or(0, |c| c.id);
            let had = s.activity.as_ref().map_or(0, |a| a.key);
            let key = if seat.enabled {
                desk.key_in_family(id, child, had)
            } else {
                0
            };
            let visibility = |id| {
                if id == 0 || !seat.enabled || !desk.on_desktop(id) {
                    OFF_DESK
                } else if desk.visible(id) {
                    VISIBLE
                } else {
                    OBSCURED
                }
            };
            let mut snapshot = Activity {
                generation: self.binding.generation,
                serial: s.activity.as_ref().map_or(0, |a| a.serial),
                main: id,
                key,
                child,
                main_visibility: visibility(id),
                child_visibility: visibility(child),
            };
            if s.activity.as_ref() != Some(&snapshot) && s.quiet.tell() {
                snapshot.serial = snapshot.serial.checked_add(1).ok_or(Error::Invalid)?;
                s.event(|b| snapshot.encode(b))?;
                s.activity = Some(snapshot);
            }
        }
        s.told.see(desk.sheet_at(s.state.id));
        let ready = || s.output.can_input() && s.quiet.tell();
        if let Some((position, height)) = s.told.take(clock_get(), ready) {
            s.event(|b| {
                desktop::SheetAt {
                    generation: self.binding.generation,
                    position,
                    height,
                }
                .encode(b)
            })?;
        }
        let hidden = desk.hides(s.state.id);
        if hidden != s.covered {
            s.reset_edits();
            s.covered = hidden;
            if hidden {
                s.owed.clear();
            } else {
                s.owed.again();
            }
            if hidden && !matches!(s.state.pending.map(|p| p.phase), Some(Phase::Submitted(_))) {
                s.discard(HIDDEN)?;
            }
            #[cfg(feature = "desktop-tests")]
            let _ = debug_format(
                self.log,
                format_args!("layer {} covered={hidden}", s.state.id),
            );
        }
        s.redraw(seat)?;
        s.flush()
    }
    pub fn step(
        &mut self,
        desk: &mut Desk,
        layout: &AttachedDesktop,
        seat: &SeatState,
    ) -> Result<(), Error> {
        let Some(s) = &mut self.live else {
            return Ok(());
        };
        // In the turn of the loss, so before windowd reads another key.
        if std::mem::take(&mut s.lost_keys) {
            desk.keys_lost();
        }
        s.quiet.turn(clock_get(), desk.has_sheet());
        // Withdraw even if the client hangs. An already-submitted
        // buffer keeps its true presentation result. A partially read
        // buffer may never resurrect the dismissed overlay.
        if matches!(
            self.component,
            Some(Component::Launcher | Component::Switcher)
        ) && !desk.choosing(self.id)
        {
            if s.state
                .pending
                .is_some_and(|p| !matches!(p.phase, Phase::Submitted(_)))
            {
                s.discard(HIDDEN)?;
            }
            if s.mapped {
                desk.detach_role(self.id);
                s.mapped = false;
                s.covered = false;
                if s.focused {
                    s.focused = false;
                    s.focus(false)?;
                }
            }
        }
        if !s.closing && s.mapped {
            if let Some(g) = desk.placement(self.id) {
                s.configure(g)?;
            }
            if desk.close_requests.remove(&self.id) {
                s.event(|b| CloseRequested {}.encode(b))?;
            }
        }
        // A successful retry may unblock an owed reset or redraw. Queue it
        // in this turn, even if the device will send no further input.
        s.flush()?;
        if s.closing {
            return if s.output.is_empty() {
                Err(Error::PeerClosed)
            } else {
                Ok(())
            };
        }
        if s.lost {
            if desk.focused(s.state.id) {
                desk.reset_grab();
            }
            if s.output.can_input() {
                s.focus(seat.enabled && s.focused)?;
                #[cfg(feature = "desktop-tests")]
                let _ = sumi_rt::debug_write(self.log, "client pressure reset sent");
            }
        }
        // What the sheet has drawn before Super+Space does not count.
        if let Some(g) = desk.take_wanted(s.state.id) {
            if !matches!(s.state.pending.map(|p| p.phase), Some(Phase::Submitted(_))) {
                s.discard(RECONFIGURED)?;
            }
            s.configure(g)?;
            s.resize_at = Some(0);
        }
        if s.resize_at.is_some_and(|at| clock_get() >= at) && s.output.can_admit() && s.quiet.tell()
        {
            s.resize_at = None;
            let r = s.state.geometry.content;
            s.state.serial = s.state.serial.checked_add(1).ok_or(Error::Invalid)?;
            let serial = s.state.serial;
            let mode = s.state.geometry.mode;
            s.event(|b| {
                Configure {
                    serial,
                    width: r.w,
                    height: r.h,
                    scale: 1,
                    state: mode,
                }
                .encode(b)
            })?;
        }
        if let Some(work) = &mut s.work {
            // A read handle stays in the busy buffer record for the entire
            // copy. Candidate storage is never exposed until the last strip.
            let fmt = sumi_blit::Format {
                red_shift: layout.red_shift,
                green_shift: layout.green_shift,
                blue_shift: layout.blue_shift,
            };
            if !seat.enabled {
                s.discard(HIDDEN)?;
            } else {
                match work.candidate.step(fmt, |off, bytes| {
                    vmo_read(work.source, off, bytes).map_err(from_error)
                }) {
                    Err(_) => s.discard(COPY_FAILED)?,
                    Ok(false) => {}
                    Ok(true) => {
                        let work = s.work.take().unwrap();
                        let p = s.state.pending.unwrap();
                        if !s.mapped
                            && s.restore.is_none()
                            && self.initial_offset == (0, 0)
                            && desk.looks_for_place(s.state.id)
                        {
                            desk.cascade(layout, &mut s.state.geometry);
                        }
                        let image = Image {
                            surface: s.state.id,
                            commit: p.commit,
                            geometry: s.state.geometry,
                        };
                        let alpha = work.candidate.alpha;
                        // The desk asks whose window it is.
                        desk.owners.insert(
                            self.id,
                            crate::observe::Owner {
                                app: self.binding.app,
                                pid: self.binding.pid,
                                uid: self.binding.uid,
                            },
                        );
                        desk.publish_format(
                            layout,
                            image,
                            &s.title,
                            work.candidate.finish().map_err(|_| Error::Invalid)?,
                            alpha,
                        )
                        .map_err(|_| Error::Invalid)?;
                        if let Some(t) = &mut s.timing {
                            t.read_ns = clock_get().saturating_sub(t.started);
                        }
                        if let Some(p) = s.restore.take() {
                            desk.restore_membership(s.state.id, p);
                        }
                        if let Some(normal) = s.initial.take() {
                            desk.remember_normal(s.state.id, normal);
                        }
                        if self.features & FEATURE_INPUT != 0 {
                            desk.pointer.peers.insert(s.state.id);
                        }
                        s.mapped = true;
                        s.release()?;
                    }
                }
            }
        }
        let ready = s.state.pending.is_some_and(|p| p.phase == Phase::Ready);
        let waits = s.mapped && ready && desk.sheet_closed(s.state.id);
        let now = clock_get();
        if s.unseen.over(waits, now)
            && let Some(done) = s.state.taken(now)
        {
            s.event(|b| done.encode(b))?;
        }
        s.flush()
    }
    #[cfg(feature = "desktop-tests")]
    pub fn silence_frames(&mut self) {
        if let Some(s) = &mut self.live {
            s.timing = None;
            let _ = sumi_rt::debug_write(self.log, "client frame timings disabled");
        }
    }

    pub fn submitted(&mut self, frame: &SeatDamage, desk: &Desk) -> Result<(), Error> {
        if let Some(s) = &mut self.live
            && let Some(p) = s.state.pending
            && p.phase != Phase::Reading
            && let Some(image) = desk.contribution(s.state.id, p.commit)
        {
            if (frame.epoch, frame.submission) != (image.epoch, image.submission)
                || !s.state.submitted(image.submission, image.epoch)
            {
                return Err(Error::Invalid);
            }
            if p.phase == Phase::Ready
                && let Some(t) = &mut s.timing
            {
                // Geometry can change again before this submission is shown.
                let r = s.state.geometry.content;
                t.size = (r.w, r.h, s.state.serial);
                t.submitted = clock_get();
                #[cfg(feature = "desktop-tests")]
                if p.commit == 1 || image.submission.is_multiple_of(256) {
                    let _ = debug_format(
                        self.log,
                        format_args!(
                            "client scene generation={} epoch={} submission={} surface={} commit={} accepted_ns={} read_ns={}",
                            image.generation,
                            image.epoch,
                            image.submission,
                            s.state.id,
                            p.commit,
                            t.started,
                            t.read_ns
                        ),
                    );
                }
            }
        }
        Ok(())
    }
    pub fn shown(
        &mut self,
        msg: &SeatShown,
        current: bool,
        desk: &Desk,
        seat: &SeatState,
    ) -> Result<(), Error> {
        if let Some(s) = &mut self.live {
            if !current {
                if let Some(discarded) = s.state.skipped(msg.submission) {
                    s.event(|b| discarded.encode(b))?;
                }
            } else if let Some(done) = s.state.done(msg) {
                // First that it has the keys. Some clients begin with the first
                // frame, and only if they have them.
                if !s.closing {
                    s.tell_focus(desk, seat)?;
                }
                if let Some(t) = &mut s.timing {
                    let edit = t
                        .edits
                        .shown(done.commit, done.time_ns)
                        .map(|us| format!(" edit_to_shown={us}us"))
                        .unwrap_or_default();
                    let _ = debug_format(
                        self.log,
                        format_args!(
                            "client frame {} pid {} read+convert={}us submit={}us size={}x{} serial={}{}",
                            done.commit,
                            self.binding.pid,
                            t.read_ns / 1000,
                            msg.time_ns.saturating_sub(t.submitted) / 1000,
                            t.size.0,
                            t.size.1,
                            t.size.2,
                            edit
                        ),
                    );
                }
                s.event(|b| done.encode(b))?;
            }
        }
        Ok(())
    }
}
