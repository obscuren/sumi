//! Admission is private to the broker. Each lease owns one surface family.
//! Test controller nodes exist only in the isolated boot. A caller never proves
//! ownership merely by possessing either end of an application connection.
mod scope;
use super::*;
pub(super) use scope::Dispatch;
#[cfg(feature = "desktop-tests")]
use sumi_proto::window::fixture::*;
use sumi_proto::window::{admission::*, direct::BIND_DIRECT, starting};
use sumi_proto::{BAD_MESSAGE, BUSY, NOT_FOUND, OK, Stamp, Status, dir, from_error, kind};
use sumi_rt::{
    Packet,
    serve::{Handler, OpenRequest, Reply},
};
use windowd::client::Client;

#[cfg(feature = "desktop-tests")]
struct Barrier(Handle);
#[cfg(feature = "desktop-tests")]
impl Drop for Barrier {
    fn drop(&mut self) {
        let _ = handle_close(self.0);
    }
}

#[cfg(feature = "desktop-tests")]
fn is_sheet(mode: u32) -> bool {
    matches!(mode, SHEET | SHEET_HANGS | SHEET_AGAIN)
}

use windowd::budget::Limits;
struct Slot {
    direct: bool,
    /// The one place of the sheet: no window for the limits, and no component.
    sheet: bool,
    component: Option<Component>,
    owner: u64,
    /// What [`Hub::seen`] said when the place was taken.
    from: u64,
    #[cfg(feature = "desktop-tests")]
    kill_resize: bool,
    #[cfg(feature = "desktop-tests")]
    mode: u32,
    binding: Binding,
    scope: Option<u16>,
    proof: Option<(sumi_proto::app::permissions::Request, u64)>,
    client: Option<Client>,
    #[cfg(feature = "desktop-tests")]
    barrier: Option<Barrier>,
}
/// Sample compositor-owned resources at dispatch boundaries. Exclude
/// shell profiles and their reserved popup from ordinary workload peaks.
#[derive(Default, Debug)]
struct Usage {
    roots: usize,
    children: usize,
    mapped: usize,
    handles: usize,
    queued: usize,
    pixels: usize,
    buffer_pages: u64,
    copy_pages: u64,
}

pub(super) struct Hub {
    #[cfg(feature = "desktop-tests")]
    pub(super) mode: windowd::mode::Mode,
    limits: Limits,
    pool: windowd::budget::Copies,
    peak: Usage,
    port: Handle,
    log: Handle,
    generation: u64,
    seq: u64,
    broker_node: Option<u64>,
    brokers: std::collections::BTreeMap<u64, Stamp>,
    #[cfg(feature = "desktop-tests")]
    control_node: Option<u64>,
    #[cfg(feature = "desktop-tests")]
    basic_node: Option<u64>,
    #[cfg(feature = "desktop-tests")]
    control: Option<(u64, Stamp)>,
    #[cfg(feature = "desktop-tests")]
    pending_leaf: Option<u64>,
    #[cfg(feature = "desktop-tests")]
    connected: bool,
    #[cfg(feature = "desktop-tests")]
    requested: Option<u32>,
    slots: Vec<Slot>,
    seen: windowd::seen::Seen,
    /// What goes, and when its client was let go.
    erase: Vec<(u64, u64)>,
    cache: windowd::restore::Cache,
    remembered: Vec<(u64, windowd::restore::Key)>,
}
impl Hub {
    pub fn new(port: Handle, log: Handle, generation: u64, limits: Limits) -> Self {
        Self {
            #[cfg(feature = "desktop-tests")]
            mode: Default::default(),
            limits,
            pool: windowd::budget::Copies::new(limits),
            peak: Usage::default(),
            port,
            log,
            generation,
            seq: 0,
            broker_node: None,
            brokers: Default::default(),
            #[cfg(feature = "desktop-tests")]
            control_node: None,
            #[cfg(feature = "desktop-tests")]
            basic_node: None,
            #[cfg(feature = "desktop-tests")]
            control: None,
            #[cfg(feature = "desktop-tests")]
            pending_leaf: None,
            #[cfg(feature = "desktop-tests")]
            connected: false,
            #[cfg(feature = "desktop-tests")]
            requested: None,
            slots: Vec::new(),
            seen: Default::default(),
            erase: Vec::new(),
            cache: Default::default(),
            remembered: Vec::new(),
        }
    }
    fn base(&self) -> Binding {
        Binding {
            generation: self.generation,
            ..Default::default()
        }
    }
    /// A client that failed. What it did last says why.
    fn fail(&mut self, i: usize, e: Error) {
        let why = self.slots[i]
            .client
            .as_ref()
            .map_or("bad message", |c| c.leaving(e));
        self.retire(i, why);
    }
    fn retire(&mut self, i: usize, why: &str) {
        let s = &mut self.slots[i];
        #[cfg(feature = "desktop-tests")]
        {
            s.barrier = None;
        }
        if let Some(client) = s.client.take() {
            // Before the line below: whoever reads it may type at once.
            let at = sumi_rt::clock_get();
            if let Some(aux) = client.child.as_ref() {
                self.erase.push((aux.id, at));
            }
            if client.mapped()
                && let Some(k) = client.identity
            {
                self.remembered.push((client.id, k));
            }
            self.erase.push((s.binding.launch, at));
            let _ = debug_format(
                self.log,
                format_args!("retired launch {} ({why})", s.binding.launch),
            );
        }
    }
    fn forget(&mut self, i: usize, why: &str) {
        self.retire(i, why);
        self.slots.swap_remove(i);
    }
    /// The windows. The components and the sheet have places of their own.
    fn normal(&self) -> usize {
        let windows = |s: &&Slot| s.component.is_none() && !s.sheet;
        self.slots.iter().filter(windows).count()
    }
    fn component(
        &mut self,
        conn: u64,
        header: Header,
        stamp: Stamp,
        msg: &[u8],
        profile: Component,
        handles: &[Handle],
    ) -> Result<(Binding, Vec<Handle>), Status> {
        // Only a private broker may select a profile. Do not look up a
        // PID supplied by a shell process on an ordinary surface channel.
        let mut incoming = Some(handles);
        let result = (|| {
            if header.flags != 0 || header.status != OK || header.txid == 0 || handles.len() != 4 {
                return Err(BAD_MESSAGE);
            }
            if self.brokers.get(&conn) != Some(&stamp) {
                return Err(from_error(Error::AccessDenied));
            }
            #[cfg(feature = "desktop-tests")]
            if !matches!(self.mode, windowd::mode::Mode::Idle) {
                return Err(BUSY);
            }
            let b = Binding::decode(msg)?;
            if b.pid == 0
                || b.app == 0
                || b.pid == stamp.pid
                || b.app == stamp.app
                || b.launch != 0
                || b.generation != 0
            {
                return Err(BAD_MESSAGE);
            }
            if self
                .slots
                .iter()
                .any(|s| s.owner == conn || s.binding.pid == b.pid || s.binding.app == b.app)
            {
                return Err(BUSY);
            }
            self.limits
                .component(self.slots.iter().map(|s| s.component), profile)?;
            self.seq = self
                .seq
                .checked_add(1)
                .filter(|n| *n < windowd::family::ROOT_LIMIT)
                .ok_or(sumi_proto::NO_SPACE)?;
            let binding = Binding {
                launch: self.seq,
                generation: self.generation,
                ..b
            };
            let ends = incoming.take().unwrap().try_into().unwrap();
            let (client, endpoint) = Client::component(
                self.port,
                self.log,
                binding,
                self.pool.clone(),
                profile,
                ends,
            )
            .map_err(from_error)?;
            self.slots.push(Slot {
                direct: false,
                sheet: false,
                component: Some(profile),
                owner: conn,
                from: self.seen.total(sumi_rt::clock_get()),
                binding,
                scope: None,
                proof: None,
                client: Some(client),
                #[cfg(feature = "desktop-tests")]
                kill_resize: false,
                #[cfg(feature = "desktop-tests")]
                mode: 0,
                #[cfg(feature = "desktop-tests")]
                barrier: None,
            });
            Ok((binding, vec![endpoint]))
        })();
        if let Some(ends) = incoming {
            for end in ends {
                let _ = handle_close(*end);
            }
        }
        result
    }
    fn command(
        &mut self,
        conn: u64,
        h: Header,
        stamp: Stamp,
        b: Binding,
    ) -> Result<(Binding, Vec<Handle>), Status> {
        let broker = self.brokers.get(&conn).copied();
        let owner = match broker {
            Some(s) => s,
            #[cfg(feature = "desktop-tests")]
            None => self.control.ok_or(NOT_FOUND)?.1,
            #[cfg(not(feature = "desktop-tests"))]
            None => return Err(NOT_FOUND),
        };
        if owner != stamp {
            return Err(from_error(Error::AccessDenied));
        }
        let mut handles = Vec::new();
        let reply = match h.ordinal {
            #[cfg(feature = "desktop-tests")]
            CONNECT
                if broker.is_none()
                    && self.control.map(|v| v.0) == Some(conn)
                    && !self.connected
                    && b == Binding::default() =>
            {
                self.connected = true;
                let _ = debug_format(
                    self.log,
                    format_args!("controller pid {} app {}", owner.pid, owner.app),
                );
                self.base()
            }
            TAKE | TAKE_SHEET if !self.slots.iter().any(|s| s.owner == conn) => {
                let sheet = h.ordinal == TAKE_SHEET;
                #[cfg(feature = "desktop-tests")]
                if !matches!(self.mode, windowd::mode::Mode::Idle) {
                    return Err(BUSY);
                }
                if broker.is_some() {
                    if b != Binding::default() {
                        return Err(BAD_MESSAGE);
                    }
                } else {
                    #[cfg(feature = "desktop-tests")]
                    if self.pending_leaf != Some(conn) || !self.connected || b != self.base() {
                        return Err(NOT_FOUND);
                    }
                }
                #[cfg(feature = "desktop-tests")]
                let mode = if broker.is_some() {
                    0
                } else {
                    let mode = self.requested.ok_or(NOT_FOUND)?;
                    if sheet != is_sheet(mode) {
                        return Err(NOT_FOUND);
                    }
                    mode
                };
                if sheet {
                    self.limits.sheet(self.slots.iter().any(|s| s.sheet))?;
                } else {
                    self.limits.admit(self.normal())?;
                }
                self.seq = self
                    .seq
                    .checked_add(1)
                    .filter(|n| *n < windowd::family::ROOT_LIMIT)
                    .ok_or(sumi_proto::NO_SPACE)?;
                let reservation = Binding {
                    launch: self.seq,
                    ..self.base()
                };
                #[cfg(feature = "desktop-tests")]
                let target = if matches!(mode, PET | TILER) {
                    Some(
                        self.slots
                            .iter()
                            .find_map(|s| s.client.as_ref().filter(|c| c.mapped()).map(|c| c.id))
                            .ok_or(NOT_FOUND)?,
                    )
                } else {
                    None
                };
                let (mut client, end) =
                    Client::reserve(self.port, self.log, reservation, self.pool.clone())
                        .map_err(from_error)?;
                if sheet {
                    client.observer.grants = windowd::observe::Grants::scoped(0, true);
                }
                #[cfg(feature = "desktop-tests")]
                if let Some(target) = target {
                    use sumi_proto::{screen::mods, window::desktop::*};
                    let g = &mut client.observer.grants;
                    g.target = Some(target);
                    g.fields = GEOMETRY;
                    if mode == PET {
                        g.roles = 1 << OVERLAY;
                    } else {
                        g.operations = 1 << SET_RECT;
                        g.hotkey = Some((23, mods::SUPER | mods::SHIFT));
                    }
                }
                #[cfg(feature = "desktop-tests")]
                if is_sheet(mode) {
                    // It compares the places of the others. A real one has this
                    // right from its person.
                    client.observer.grants =
                        windowd::observe::Grants::scoped(sumi_proto::app::consent::GEOMETRY, true);
                }
                #[cfg(feature = "desktop-tests")]
                if mode == ALPHA {
                    client.initial_offset = (200, 80);
                }
                handles.push(end);
                #[cfg(feature = "desktop-tests")]
                let mut barrier = None;
                #[cfg(feature = "desktop-tests")]
                if matches!(mode, KILL_READ | KILL_SUBMITTED) {
                    let (local, remote) = sumi_rt::channel_create().map_err(|e| {
                        let _ = handle_close(end);
                        from_error(e)
                    })?;
                    barrier = Some(Barrier(local));
                    handles.push(remote);
                }
                self.slots.push(Slot {
                    direct: false,
                    sheet,
                    component: None,
                    owner: conn,
                    from: self.seen.total(sumi_rt::clock_get()),
                    #[cfg(feature = "desktop-tests")]
                    // The resize case has a mapped sibling admitted by this
                    // controller. A concurrent broker reservation at boot
                    // must not change the first-read barrier into a resize.
                    kill_resize: mode == KILL_READ
                        && self.slots.iter().any(|slot| {
                            // Each application uses its own leaf connection.
                            // The one fixture controller assigns nonzero modes.
                            slot.mode != 0 && slot.client.as_ref().is_some_and(|c| c.mapped())
                        }),
                    #[cfg(feature = "desktop-tests")]
                    mode,
                    binding: reservation,
                    scope: None,
                    proof: None,
                    client: Some(client),
                    #[cfg(feature = "desktop-tests")]
                    barrier,
                });
                #[cfg(feature = "desktop-tests")]
                if broker.is_none() {
                    self.requested = None;
                    self.pending_leaf = None;
                }
                reservation
            }
            BIND | BIND_DIRECT
                if b.pid != 0 && b.app != 0 && b.pid != owner.pid && b.app != owner.app =>
            {
                let direct = h.ordinal == BIND_DIRECT;
                if direct && broker.is_none() {
                    return Err(NOT_FOUND);
                }
                let sheet = self.sheet() == Some(conn);
                let live = self
                    .slots
                    .iter()
                    .map(|s| (s.binding, s.component.is_some() || s.sheet, s.direct));
                self.limits.bind_lease(sheet, live, b, direct)?;
                let s = self
                    .slots
                    .iter_mut()
                    .find(|s| s.owner == conn)
                    .ok_or(NOT_FOUND)?;
                let c = s.client.as_mut().ok_or(NOT_FOUND)?;
                if c.binding.pid != 0
                    || c.binding.launch != b.launch
                    || c.binding.generation != b.generation
                    || c.expired()
                {
                    return Err(NOT_FOUND);
                }
                #[cfg(feature = "desktop-tests")]
                if s.mode == REMEMBERED {
                    // The controller runs one known executable in this private boot.
                    // Other direct launches have no stable identity and get no record.
                    let k = windowd::restore::Key {
                        user: b.uid,
                        installation: *b"windowtest-bound-identity-v00001",
                        role: 1,
                    };
                    c.identity = Some(k);
                    c.saved = self.cache.get(k);
                }
                if direct {
                    // This grant is permanently basic. No installation,
                    // standing grant, optional upgrade or shell role.
                    s.scope = Some(0);
                    s.direct = true;
                }
                c.binding = b;
                s.binding = b;
                b
            }
            EXIT | starting::LATE => {
                let i = self
                    .slots
                    .iter()
                    .position(|s| s.owner == conn && s.binding == b)
                    .ok_or(NOT_FOUND)?;
                let why = if h.ordinal == EXIT {
                    "ended by its broker"
                } else {
                    "no answer in time"
                };
                self.forget(i, why);
                b
            }
            _ => return Err(NOT_FOUND),
        };
        Ok((reply, handles))
    }
    pub fn deadline(&self) -> u64 {
        self.slots
            .iter()
            .filter_map(|s| {
                s.client.as_ref().map(|c| {
                    c.deadline()
                        .min(c.child.as_ref().map_or(WAIT_FOREVER, |a| a.deadline()))
                })
            })
            .min()
            .unwrap_or(WAIT_FOREVER)
    }
    #[cfg(feature = "desktop-tests")]
    pub fn occupied(&self) -> bool {
        self.normal() != 0 || self.requested.is_some()
    }
    #[cfg(feature = "desktop-tests")]
    pub fn can_resize(&self) -> bool {
        self.slots.is_empty() && self.requested.is_none() && self.pending_leaf.is_none()
    }
    #[cfg(feature = "desktop-tests")]
    pub fn replace_seat(&mut self, pages: u64) -> Result<(), Error> {
        // The controller's admission binding and the broker connections
        // belong to this process. Only the display lease changes identity.
        if !self.can_resize() {
            return Err(Error::Invalid);
        }
        self.limits = self.limits.with_seat(pages).map_err(|_| Error::Invalid)?;
        Ok(())
    }
    fn apply(&mut self, mut f: impl FnMut(&mut Client) -> Result<(), Error>) {
        for i in 0..self.slots.len() {
            if let Some(c) = &mut self.slots[i].client
                && let Err(e) = f(c)
            {
                if e == Error::TimedOut {
                    let _ = debug_write(self.log, "client reader timed out");
                }
                self.fail(i, e);
                continue;
            }
            if let Some(c) = &mut self.slots[i].client
                && let Some(child) = &mut c.child
                && f(child).is_err()
            {
                let at = sumi_rt::clock_get();
                self.erase.push((child.id, at));
                c.child = None;
            }
        }
    }
    pub fn route(&mut self, routing: Vec<(u64, windowd::interaction::Routing)>) {
        for (id, route) in routing {
            let mut route = Some(route);
            self.apply(|c| {
                if c.id == id {
                    c.input(route.take().ok_or(Error::Invalid)?)
                } else {
                    Ok(())
                }
            });
        }
    }
    #[cfg(feature = "desktop-tests")]
    pub fn input(
        &mut self,
        batch: &SeatInput,
        server: &sumi_rt::serve::Server,

        front: Option<u64>,
        allow_controls: bool,
        desk: &mut Desk,
    ) {
        if !allow_controls {
            return;
        }
        let press = |key| super::checks::press(batch, key);
        if press(0x19) {
            for i in 0..self.slots.len() {
                if matches!(self.slots[i].mode, PET | TILER)
                    && let Some(c) = self.slots[i].client.as_mut()
                {
                    let remaining = windowd::observe::Grants {
                        fields: sumi_proto::window::desktop::GEOMETRY,
                        ..Default::default()
                    };
                    if let Err(e) = c.restrict(desk, remaining) {
                        self.fail(i, e);
                    } else {
                        let _ = debug_write(self.log, "extension reduced to geometry");
                    }
                }
            }
            return;
        }
        // The walkthrough runs without motion, but for the slides that it times.
        if press(0x4e) {
            let on = !desk.motion_on();
            desk.set_motion(on);
            let _ = debug_write(self.log, if on { "motion on" } else { "motion off" });
            return;
        }
        // U in the disposable walkthrough switches the foreground fixture
        // to the normal path for a matched redraw and resize sample.
        if press(0x18) {
            self.apply(|c| {
                if Some(c.id) == front {
                    c.silence_frames();
                }
                Ok(())
            });
            return;
        }
        if press(0x3d) {
            self.apply(|c| {
                if Some(c.id) == front {
                    c.request_close()
                } else {
                    Ok(())
                }
            });
            return;
        }
        if press(0x40) {
            for i in 0..self.slots.len() {
                if matches!(self.slots[i].mode, SLOW | WEDGED)
                    && let Some(c) = &mut self.slots[i].client
                    && let Err(e) = c.blocked_reader()
                {
                    self.fail(i, e);
                }
            }
            return;
        }
        let Some((conn, _)) = self.control else {
            return;
        };
        if !self.connected
            || self.requested.is_some()
            || self.slots.iter().any(|s| s.binding.pid == 0)
        {
            return;
        }
        if press(0x05) && !self.occupied() {
            let _ = server.send_event(
                conn,
                &self
                    .base()
                    .encode(Header::new(sumi_proto::app::consent::REVIEW)),
            );
            return;
        }
        let Some((_, mode)) = [
            (0x1a, GALLERY),
            (0x12, PET),
            (0x1c, TILER),
            (0x0b, REMEMBERED),
            (0x0f, START_FULLSCREEN),
            (0x10, ALPHA),
            (0x07, DELEGATE),
            (0x3e, LAUNCH),
            (0x16, SLOW),
            (0x17, WEDGED),
            (0x14, WEDGED_BARE),
            (0x1d, KILL_READ),
            (0x1b, KILL_SUBMITTED),
            (0x13, PRESSURE),
            (0x3a, EARLY),
            (0x3b, HOLD),
            (0x3c, TRANSFER),
            (0x49, SHEET),
            (0x4c, SHEET_HANGS),
            (0x4b, SHEET_AGAIN),
        ]
        .into_iter()
        .find(|&(key, _)| press(key)) else {
            return;
        };
        if matches!(mode, PET | TILER)
            && !self
                .slots
                .iter()
                .any(|s| s.client.as_ref().is_some_and(|c| c.mapped()))
        {
            return;
        }
        if self.occupied()
            && !matches!(
                mode,
                LAUNCH | ALPHA | DELEGATE | SLOW | WEDGED | KILL_READ | PET | TILER
            )
            && !is_sheet(mode)
        {
            return;
        }
        let room = if is_sheet(mode) {
            self.limits.sheet(self.slots.iter().any(|s| s.sheet))
        } else {
            self.limits.admit(self.normal())
        };
        if room.is_err() {
            let _ = debug_write(self.log, "application admission full");
            return;
        }
        if server
            .send_event(conn, &self.base().encode(Header::new(mode)))
            .is_ok()
        {
            self.requested = Some(mode);
        }
    }
    pub fn state(&mut self, s: &SeatState) {
        self.apply(|c| c.state(s));
    }
    pub fn packet(&mut self, p: &Packet, desk: &mut Desk, l: &AttachedDesktop, s: &SeatState) {
        // Only a live root admission can address its named peer. Keep
        // both clients borrowed during the single synchronous operation.
        if let Some(w) = s.watch
            && let Some(i) = self.slots.iter().position(|v| {
                v.binding.launch == w.owner
                    && v.client.as_ref().is_some_and(|c| c.surface_packet(p))
            })
        {
            let (left, rest) = self.slots.split_at_mut(i);
            let (owner, right) = rest.split_first_mut().unwrap();
            let target = left
                .iter()
                .chain(right.iter())
                .find(|v| v.binding.launch == w.target)
                .and_then(|v| v.client.as_ref());
            if let Err(e) = owner.client.as_mut().unwrap().packet(p, desk, l, s, target) {
                self.fail(i, e)
            }
            return;
        }
        self.apply(|c| c.packet(p, desk, l, s, None));
    }
    #[cfg(feature = "desktop-tests")]
    pub fn barrier(&mut self, submitted: bool) -> Result<(), Error> {
        for i in 0..self.slots.len() {
            let slot = &mut self.slots[i];
            if slot.barrier.is_none()
                || submitted != (slot.mode == KILL_SUBMITTED)
                || !slot
                    .client
                    .as_ref()
                    .is_some_and(|c| c.at_barrier(submitted, slot.kill_resize))
            {
                continue;
            }
            if slot.kill_resize {
                let _ = debug_write(self.log, "accepted resize before read");
            }
            let channel = slot.barrier.take().ok_or(Error::Invalid)?;
            let bytes = slot.binding.encode(Header::new(slot.mode));
            channel_write(channel.0, &bytes, &[])?;
            sumi_rt::wait_one(
                channel.0,
                SIG_READABLE | SIG_PEER_CLOSED,
                deadline_after(5_000_000_000),
            )?;
            let mut reply = [0; 52];
            let mut info = MsgInfo::default();
            channel_read(channel.0, &mut reply, &mut [], &mut info)?;
            if info.bytes != 52
                || reply != bytes
                || self.control.map(|(_, stamp)| stamp) != Some(info.stamp)
            {
                return Err(Error::AccessDenied);
            }
            self.retire(i, "ended by the test");
        }
        Ok(())
    }
    /// The connection that holds the place of the sheet.
    pub fn sheet(&self) -> Option<u64> {
        self.slots.iter().find(|s| s.sheet).map(|s| s.owner)
    }
    /// Keeps the clock of the time on the screen. The seat and a picture that
    /// did not arrive can both take the desktop away.
    pub fn look(&mut self, desk: &Desk) {
        if self.seen.now() == desk.unseen() {
            self.seen.set(!desk.unseen(), sumi_rt::clock_get());
        }
    }
    pub fn step(&mut self, desk: &mut Desk, layout: &AttachedDesktop, state: &SeatState) {
        self.look(desk);
        desk.lease(self.sheet().is_some());
        self.apply(|c| {
            if c.expired() {
                Err(Error::PeerClosed)
            } else {
                c.step(desk, layout, state)
            }
        });
        // Retiring a failed focus recipient can expose the next layer.
        // Each retry removes a live client, so this is bounded by admission.
        loop {
            for (id, key) in self.remembered.drain(..) {
                if let Some(value) = desk.saved(id) {
                    self.cache.remember(key, value)
                }
            }
            for (id, at) in self.erase.drain(..) {
                desk.retire_surface(id, at);
            }
            let panel = self
                .slots
                .iter()
                .find(|s| s.component == Some(Component::Panel) && s.client.is_some())
                .map(|s| s.binding.launch);
            desk.retain_appearance(layout, panel);
            desk.reflow(layout);
            self.apply(|c| c.sync(desk, state));
            if self.erase.is_empty() {
                break;
            }
        }
        // The small login profile also waits for both terminal mappings.
        // Once sampling starts, report the final drain even on that profile.
        if self.limits.roots > 2 || self.slots.len() >= 2 || self.peak.roots != 0 {
            self.measure(desk);
        }
    }
    fn measure(&mut self, desk: &Desk) {
        let mut now = Usage::default();
        for slot in self
            .slots
            .iter()
            .filter(|s| s.component.is_none() && !s.sheet)
        {
            now.roots += 1;
            now.handles += 1; // issuer connection
            let Some(root) = &slot.client else { continue };
            now.children += usize::from(root.child.is_some());
            for c in std::iter::once(root).chain(root.child.as_deref()) {
                let r = c.usage();
                now.handles += r.handles;
                now.queued += r.queued;
                now.buffer_pages += r.buffer_pages;
                now.copy_pages += r.copy_pages;
                now.mapped += usize::from(c.mapped());
                now.pixels += desk.retained_pixels(c.id);
            }
        }
        let peak = &mut self.peak;
        if now.roots == 0 {
            if peak.roots != 0 {
                let _ = debug_format(self.log, format_args!("capacity peak {peak:?}"));
                let _ = debug_format(self.log, format_args!("capacity drained {now:?}"));
                *peak = Usage::default();
            }
            return;
        }
        let report = now.roots > peak.roots || now.mapped > peak.mapped;
        peak.roots = peak.roots.max(now.roots);
        peak.children = peak.children.max(now.children);
        peak.mapped = peak.mapped.max(now.mapped);
        peak.handles = peak.handles.max(now.handles);
        peak.queued = peak.queued.max(now.queued);
        peak.pixels = peak.pixels.max(now.pixels);
        peak.buffer_pages = peak.buffer_pages.max(now.buffer_pages);
        peak.copy_pages = peak.copy_pages.max(now.copy_pages);
        if report {
            let _ = debug_format(self.log, format_args!("capacity peak {peak:?}"));
        }
    }
    pub fn submitted(&mut self, frame: &SeatDamage, desk: &Desk) {
        self.apply(|c| c.submitted(frame, desk));
    }
    pub fn shown(&mut self, msg: &SeatShown, current: bool, desk: &Desk, seat: &SeatState) {
        self.apply(|c| c.shown(msg, current, desk, seat));
    }
}
impl Handler for Hub {
    fn open(&mut self, o: &OpenRequest<'_>) -> Result<u32, Status> {
        if o.from.is_none() && o.flags == dir::NODE && o.on_behalf_of.is_none() {
            match o.path {
                "broker" => self.broker_node = Some(o.conn),
                #[cfg(feature = "desktop-tests")]
                "basic" => self.basic_node = Some(o.conn),
                #[cfg(feature = "desktop-tests")]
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
        if o.from == self.broker_node {
            if self.brokers.len() >= self.limits.slots() {
                return Err(BUSY);
            }
            self.brokers.insert(o.conn, stamp);
            return Ok(kind::SERVICE);
        }
        #[cfg(not(feature = "desktop-tests"))]
        return Err(NOT_FOUND);
        #[cfg(feature = "desktop-tests")]
        {
            if o.from == self.control_node {
                if self.control.is_some() {
                    return Err(BUSY);
                }
                self.control = Some((o.conn, stamp));
            } else if o.from == self.basic_node && self.control.is_some_and(|(_, s)| s == stamp) {
                if self.pending_leaf.is_some() || self.requested.is_none() {
                    return Err(BUSY);
                }
                self.pending_leaf = Some(o.conn);
            } else {
                return Err(NOT_FOUND);
            }
            Ok(kind::SERVICE)
        }
    }
    fn request(
        &mut self,
        conn: u64,
        msg: &[u8],
        info: &MsgInfo,
        handles: &[Handle],
    ) -> Option<Reply> {
        let header = Header::decode(msg).ok();
        let profile = header.and_then(|h| Component::from_op(h.ordinal));
        if profile.is_none() {
            for h in handles {
                let _ = handle_close(*h);
            }
        }
        let h = header?;
        let result = if let Some(c) = profile {
            self.component(conn, h, info.stamp, msg, c, handles)
        } else if !handles.is_empty() || h.txid == 0 || h.flags != 0 || h.status != OK {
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
        self.brokers.remove(&conn);
        #[cfg(feature = "desktop-tests")]
        if self.pending_leaf == Some(conn) {
            self.pending_leaf = None;
            self.requested = None;
        }
        if let Some(i) = self.slots.iter().position(|s| s.owner == conn) {
            self.forget(i, "its broker left");
        }
        #[cfg(feature = "desktop-tests")]
        if self.control.is_some_and(|(id, _)| id == conn) {
            self.control = None;
            self.connected = false;
            self.requested = None;
            self.pending_leaf = None;
            while let Some(i) = self
                .slots
                .iter()
                .position(|s| !self.brokers.contains_key(&s.owner))
            {
                self.forget(i, "its broker left");
            }
        }
    }
}
