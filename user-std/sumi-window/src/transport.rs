//! One reader per surface. Reply matching and queued events are shared
//! by polling, blocking waits and the exclusive drawing lease.
use super::{LeaseState, NO_MEMORY, Refused, Retry, passes, refused};
use alloc::{collections::VecDeque, vec, vec::Vec};
use sumi_proto::{
    BAD_MESSAGE, Header, OK, Stamp, Status, from_error,
    header::set_txid,
    screen::{Damage, Rect},
    window::*,
};
use sumi_rt::{
    Error, Handle, MAP_WRITE, MsgInfo, Packet, SIG_PEER_CLOSED, SIG_READABLE, WAIT_FOREVER, call,
    channel_read, channel_write, clock_get, deadline_after, handle_close, port_wait, quota_create,
    vm, wait_one,
};

type Result<T> = core::result::Result<T, Status>;
const TIMEOUT: u64 = 5_000_000_000;
const TIMED_OUT: Status = from_error(Error::TimedOut);
const PEER_CLOSED: Status = from_error(Error::PeerClosed);
/// So many events at most are read before the program asks for them. With more
/// than 128 waiting the connection ends, and a request reads all that comes before
/// its answer. That is the 64 of a full channel and the 12 that windowd keeps
/// back, so 108 with these. windowd can add new ones until it answers, and
/// nothing bounds those but its own pace.
const AHEAD: usize = 32;
const _: () = assert!(NO_MEMORY == from_error(Error::NoMemory));

struct Owned(Handle);
impl Drop for Owned {
    fn drop(&mut self) {
        let _ = handle_close(self.0);
    }
}

struct Mapping {
    size: (u32, u32),
    addr: u64,
    len: u64,
    id: u64,
    state: LeaseState,
}
impl Drop for Mapping {
    fn drop(&mut self) {
        let _ = vm::unmap(self.addr, self.len);
    }
}

#[derive(Debug)]
pub enum Event {
    /// The first one always says that the window does not have the keys. Draw without
    /// them: it can have them only once a frame has shown it.
    Focus(Focus),
    Activity(Activity),
    Input(WindowInput),
    /// A physical batch with its text edits, only for connect_ordered.
    Ordered(OrderedInput),
    /// Physical input precedes edits. Focus reset or disabling text cancels preedit.
    Text(TextInput),
    /// Focus reset returns the pointer to free movement.
    Pointer(PointerMode),
    Gesture(Gesture),
    /// A zero operation withdraws the previous authority.
    Watch(watch::WatchChanged),
    /// Opt-in command only. Never physical input or a user gesture.
    Synthetic(watch::Synthetic),
    Windows(desktop::Windows),
    Workspace(desktop::Workspace),
    Shortcut(desktop::Shortcut),
    /// Where the sheet is now, one of `desktop::sheet`, and how high. After
    /// `Window::sheet`, and when somebody else moved it. Only the newest place
    /// comes: calls close together get one event between them.
    Sheet {
        position: u32,
        height: u32,
    },
    Configure(Configure),
    Redraw,
    Released(Released),
    FrameDone(FrameDone),
    Discarded(Discarded),
    Close,
}

pub struct Window {
    welcome: Welcome,
    generation: u64,
    id: u64,
    _session: Option<Owned>,
    component: bool,
    surface: Owned,
    sender: Stamp,
    tx: u32,
    next: u64,
    queue: VecDeque<Event>,
    buffers: Vec<Mapping>,
    config: Option<Configure>,
    format: u8,
    live: bool,
    pending: Option<u64>,
    /// Set while a picture is owed that could not be made or handed over.
    retry: Retry,
}

impl Window {
    /// Join through the private startup channel supplied by the session.
    /// No role, PID or grant is chosen by this call. Both pairs are
    /// charged to this job and the ordinary window API takes over.
    /// The caller retains the startup channel.
    pub fn join_component(startup: Handle, title: &str, w: u32, h: u32) -> Result<Self> {
        use sumi_proto::window::admission::JOIN;
        let pair = || {
            sumi_rt::channel_create()
                .map(|(a, b)| [Owned(a), Owned(b)])
                .map_err(from_error)
        };
        let [a, b] = pair()?;
        let [c, d] = pair()?;
        let mut bytes = [0; 16];
        let mut request = Header::new(JOIN);
        request.txid = 1;
        request.encode(&mut bytes)?;
        channel_write(startup, &bytes, &[a.0, b.0, c.0, d.0]).map_err(from_error)?;
        core::mem::forget((a, b, c, d));
        wait_one(
            startup,
            SIG_READABLE | SIG_PEER_CLOSED,
            deadline_after(TIMEOUT),
        )
        .map_err(from_error)?;
        let mut recv = [Handle(0)];
        let mut info = MsgInfo::default();
        channel_read(startup, &mut bytes, &mut recv, &mut info).map_err(from_error)?;
        let end = (info.handles == 1)
            .then(|| Owned(recv[0]))
            .ok_or(BAD_MESSAGE)?;
        let header = Header::decode(&bytes[..info.bytes as usize])?;
        if header != request || info.stamp.pid == 0 {
            return Err(BAD_MESSAGE);
        }
        let endpoint = end.0;
        core::mem::forget(end);
        let mut win = Self::connect(endpoint, title, w, h)?;
        win.component = true;
        Ok(win)
    }
    /// One direct admission from an authorised shell. Each child owns
    /// exactly one startup channel regardless of the number of siblings.
    #[cfg(feature = "std")]
    pub fn direct(title: &str, w: u32, h: u32) -> Result<Self> {
        let hnd = sumi_rt::bootstrap()
            .take("direct")
            .ok_or(sumi_proto::UNAVAILABLE)?;
        Self::direct_from(hnd, title, w, h)
    }
    /// Takes an owned request channel already removed from bootstrap.
    pub fn direct_from(request_channel: Handle, title: &str, w: u32, h: u32) -> Result<Self> {
        Self::direct_open(request_channel, title, w, h, false)
    }
    /// Direct admission with text edits interleaved with their physical keys.
    #[cfg(feature = "std")]
    pub fn direct_ordered(title: &str, w: u32, h: u32) -> Result<Self> {
        let hnd = sumi_rt::bootstrap()
            .take("direct")
            .ok_or(sumi_proto::UNAVAILABLE)?;
        Self::direct_open(hnd, title, w, h, true)
    }
    fn direct_open(
        request_channel: Handle,
        title: &str,
        w: u32,
        h: u32,
        ordered: bool,
    ) -> Result<Self> {
        let startup = Owned(request_channel);
        let request = direct::open();
        channel_write(startup.0, &request, &[]).map_err(from_error)?;
        wait_one(
            startup.0,
            SIG_READABLE | SIG_PEER_CLOSED,
            deadline_after(TIMEOUT),
        )
        .map_err(from_error)?;
        let mut info = MsgInfo::default();
        let mut end = [Handle(0)];
        let mut b = [0; 16];
        channel_read(startup.0, &mut b, &mut end, &mut info).map_err(from_error)?;
        let endpoint = (info.handles == 1)
            .then(|| Owned(end[0]))
            .ok_or(BAD_MESSAGE)?;
        if info.stamp.pid == 0 || info.bytes != 16 || b != request {
            return Err(BAD_MESSAGE);
        }
        let raw = endpoint.0;
        core::mem::forget(endpoint);
        Self::open(raw, title, w, h, false, ordered)
    }
    /// Takes ownership of a reserved endpoint, including on failure.
    pub fn connect(endpoint: Handle, title: &str, w: u32, h: u32) -> Result<Self> {
        Self::open(endpoint, title, w, h, false, false)
    }
    /// Require inline text edits for applications that interleave control keys and text.
    pub fn connect_ordered(endpoint: Handle, title: &str, w: u32, h: u32) -> Result<Self> {
        Self::open(endpoint, title, w, h, false, true)
    }
    /// Request premultiplied BGRA bytes. Never silently interpret them as opaque.
    pub fn connect_alpha(endpoint: Handle, title: &str, w: u32, h: u32) -> Result<Self> {
        Self::open(endpoint, title, w, h, true, false)
    }
    fn open(
        endpoint: Handle,
        title: &str,
        w: u32,
        h: u32,
        alpha: bool,
        ordered: bool,
    ) -> Result<Self> {
        let session = Owned(endpoint);
        let mut req = [0; 512];
        let mut buf = [0; 512];
        let n = Hello {
            major: MAJOR,
            minor: MINOR,
            features: FEATURE_POLICY
                | FEATURE_FAMILY
                | FEATURE_SHAPE
                | FEATURE_ACTIVITY
                | FEATURE_TITLE
                | FEATURE_FULLSCREEN
                | FEATURE_INPUT
                | desktop::FEATURE_DESKTOP
                | watch::FEATURE_WATCH
                | desktop::FEATURE_WORKSPACE
                | if ordered { FEATURE_ORDERED } else { 0 }
                | if alpha { FEATURE_ALPHA } else { 0 },
        }
        .encode(&mut req)?;
        let reply = call(
            endpoint,
            &mut req[..n],
            &[],
            &mut buf,
            &mut [],
            deadline_after(TIMEOUT),
        )
        .map_err(from_error)?;
        let welcome = super::decode_welcome(&buf[..reply.bytes as usize], alpha, ordered)?;
        let n = CreateSurface {
            role: NORMAL,
            width: w,
            height: h,
            title: title.into(),
        }
        .encode(&mut req)?;
        let mut handles = [Handle(0)];
        let info = call(
            endpoint,
            &mut req[..n],
            &[],
            &mut buf,
            &mut handles,
            deadline_after(TIMEOUT),
        )
        .map_err(from_error)?;
        if info.handles != 1 {
            return Err(BAD_MESSAGE);
        }
        let surface = Owned(handles[0]);
        if info.stamp != reply.stamp {
            return Err(BAD_MESSAGE);
        }
        let created = Created::decode(&buf[..info.bytes as usize])?;
        Ok(Self {
            generation: welcome.generation,
            welcome,
            id: created.surface,
            _session: Some(session),
            component: false,
            surface,
            sender: info.stamp,
            tx: 0,
            next: 0,
            queue: VecDeque::new(),
            buffers: Vec::new(),
            config: None,
            format: if alpha { ARGB8888 } else { XRGB8888 },
            live: true,
            pending: None,
            retry: Retry::default(),
        })
    }

    /// Create one transient on this application's existing launch. Its
    /// dedicated surface has the same owner stamp and an independent lease.
    pub fn child(&mut self, req: CreateChild) -> Result<Self> {
        let endpoint = self._session.as_ref().ok_or(BAD_MESSAGE)?.0;
        if !self.live || req.parent != self.id {
            return Err(BAD_MESSAGE);
        }
        if self.welcome.features & FEATURE_FAMILY == 0 {
            return Err(sumi_proto::UNSUPPORTED);
        }
        let mut buf = [0; 512];
        let mut bytes = [0; 512];
        let mut handles = [Handle(0)];
        let n = req.encode(&mut bytes)?;
        let info = if self.component {
            // The component supplies both ends and pays for all queued
            // data. This session endpoint has exactly one caller.
            let (a, b) = sumi_rt::channel_create().map_err(from_error)?;
            let pair = (Owned(a), Owned(b));
            self.tx = self.tx.checked_add(1).ok_or(BAD_MESSAGE)?;
            set_txid(&mut bytes, self.tx)?;
            channel_write(endpoint, &bytes[..n], &[a, b]).map_err(from_error)?;
            core::mem::forget(pair);
            wait_one(
                endpoint,
                SIG_READABLE | SIG_PEER_CLOSED,
                deadline_after(TIMEOUT),
            )
            .map_err(from_error)?;
            let mut info = MsgInfo::default();
            channel_read(endpoint, &mut buf, &mut handles, &mut info).map_err(from_error)?;
            info
        } else {
            call(
                endpoint,
                &mut bytes[..n],
                &[],
                &mut buf,
                &mut handles,
                deadline_after(TIMEOUT),
            )
            .map_err(from_error)?
        };
        let handle = (info.handles == 1).then(|| Owned(handles[0]));
        let msg = &buf[..info.bytes as usize];
        let h = Header::decode(msg)?;
        if self.component && h.txid != self.tx
            || info.stamp != self.sender
            || h.ordinal != ChildCreated::OP
            || h.flags != 0
        {
            return Err(BAD_MESSAGE);
        }
        if h.status != OK {
            return Err(h.status);
        }
        let surface = handle.ok_or(BAD_MESSAGE)?;
        let created = ChildCreated::decode(msg)?;
        Ok(Self {
            generation: self.generation,
            welcome: self.welcome.clone(),
            id: created.surface,
            _session: None,
            component: false,
            surface,
            sender: info.stamp,
            tx: 0,
            next: 0,
            queue: VecDeque::new(),
            buffers: Vec::new(),
            config: None,
            format: self.format,
            live: true,
            pending: None,
            retry: Retry::default(),
        })
    }

    fn receive(
        &mut self,
        expected: Option<(u32, u32)>,
        deadline: u64,
    ) -> Result<Option<(Vec<u8>, Option<Owned>)>> {
        let mut buf = [0; 4160];
        let mut handles = [Handle(0)];
        loop {
            let mut info = MsgInfo::default();
            match channel_read(self.surface.0, &mut buf, &mut handles, &mut info) {
                Err(Error::ShouldWait) if deadline == 0 => return Ok(None),
                Err(Error::ShouldWait) => {
                    wait_one(self.surface.0, SIG_READABLE | SIG_PEER_CLOSED, deadline)
                        .map_err(from_error)?;
                    continue;
                }
                Err(e) => return Err(from_error(e)),
                Ok(()) => {}
            }
            let handle = (info.handles == 1).then(|| Owned(handles[0]));
            let msg = &buf[..info.bytes as usize];
            let h = Header::decode(msg)?;
            if info.stamp != self.sender || h.flags != 0 {
                return Err(BAD_MESSAGE);
            }
            if h.txid != 0 {
                if Some((h.txid, h.ordinal)) != expected {
                    return Err(BAD_MESSAGE);
                }
                return Ok(Some((msg.to_vec(), handle)));
            }
            if handle.is_some() || self.queue.len() >= 128 {
                return Err(BAD_MESSAGE);
            }
            let ev = match h.ordinal {
                Configure::OP => {
                    let c = Configure::decode(msg)?;
                    if self.config.as_ref().is_some_and(|s| s.serial >= c.serial)
                        || c.buffer_size(&self.welcome).is_err()
                    {
                        return Err(BAD_MESSAGE);
                    }
                    self.config = Some(c.clone());
                    self.retry.resized();
                    Event::Configure(c)
                }
                Activity::OP if self.tracks_activity() => {
                    let a = Activity::decode(msg)?;
                    if a.generation != self.generation || a.main != self.id {
                        return Err(BAD_MESSAGE);
                    }
                    Event::Activity(a)
                }
                watch::WatchChanged::OP if self.watch_supported() => {
                    Event::Watch(watch::WatchChanged::decode(msg)?)
                }
                watch::Synthetic::OP if self.watch_supported() => {
                    Event::Synthetic(watch::Synthetic::decode(msg)?)
                }
                Focus::OP => Event::Focus(Focus::decode(msg)?),
                desktop::Windows::OP if self.desktop_supported() => {
                    let v = desktop::Windows::decode(msg)?;
                    if v.generation != self.generation {
                        return Err(BAD_MESSAGE);
                    }
                    Event::Windows(v)
                }
                desktop::Workspace::OP
                    if self.desktop_supported()
                        && self.welcome.features & desktop::FEATURE_WORKSPACE != 0 =>
                {
                    let v = desktop::Workspace::decode(msg)?;
                    if v.generation != self.generation {
                        return Err(BAD_MESSAGE);
                    }
                    Event::Workspace(v)
                }
                desktop::Shortcut::OP if self.desktop_supported() => {
                    let v = desktop::Shortcut::decode(msg)?;
                    if v.generation != self.generation {
                        return Err(BAD_MESSAGE);
                    }
                    Event::Shortcut(v)
                }
                desktop::SheetAt::OP if self.desktop_supported() => {
                    let v = desktop::SheetAt::decode(msg)?;
                    if v.generation != self.generation {
                        return Err(BAD_MESSAGE);
                    }
                    Event::Sheet {
                        position: v.position,
                        height: v.height,
                    }
                }
                TextInput::OP if self.input_supported() => Event::Text(TextInput::decode(msg)?),
                Gesture::OP if self.input_supported() => Event::Gesture(Gesture::decode(msg)?),
                PointerMode::OP if self.input_supported() => {
                    Event::Pointer(PointerMode::decode(msg)?)
                }
                OrderedInput::OP if self.welcome.features & FEATURE_ORDERED != 0 => {
                    Event::Ordered(OrderedInput::decode(msg)?)
                }
                WindowInput::OP => Event::Input(WindowInput::decode(msg)?),
                Released::OP => {
                    let r = Released::decode(msg)?;
                    let b = self
                        .buffers
                        .iter_mut()
                        .find(|b| b.id == r.buffer)
                        .ok_or(BAD_MESSAGE)?;
                    b.state.release(r.commit)?;
                    Event::Released(r)
                }
                FrameDone::OP => {
                    let done = FrameDone::decode(msg)?;
                    if self.pending.take() != Some(done.commit) {
                        return Err(BAD_MESSAGE);
                    }
                    Event::FrameDone(done)
                }
                Discarded::OP => {
                    let d = Discarded::decode(msg)?;
                    if self.pending.take() != Some(d.commit) {
                        return Err(BAD_MESSAGE);
                    }
                    Event::Discarded(d)
                }
                CloseRequested::OP => {
                    CloseRequested::decode(msg)?;
                    Event::Close
                }
                Redraw::OP => {
                    Redraw::decode(msg)?;
                    // windowd can go on, so there is nothing to wait for.
                    self.retry.clear();
                    Event::Redraw
                }
                _ => return Err(BAD_MESSAGE),
            };
            self.queue.push_back(ev);
            if expected.is_none() {
                return Ok(None);
            }
        }
    }

    fn request(
        &mut self,
        bytes: &mut [u8],
        given: Option<Owned>,
    ) -> Result<(Vec<u8>, Option<Owned>)> {
        if !self.live {
            return Err(sumi_proto::UNAVAILABLE);
        }
        self.tx = self.tx.checked_add(1).ok_or(BAD_MESSAGE)?;
        let op = Header::decode(bytes)?.ordinal;
        set_txid(bytes, self.tx)?;
        let handles = given.as_ref().map(|h| [h.0]);
        channel_write(
            self.surface.0,
            bytes,
            handles.as_ref().map_or(&[], |a| &a[..]),
        )
        .map_err(from_error)?;
        if let Some(h) = given {
            core::mem::forget(h);
        }
        let reply = self.receive(Some((self.tx, op)), deadline_after(TIMEOUT));
        let Ok(Some((bytes, h))) = reply else {
            self.live = false;
            return Err(sumi_proto::UNAVAILABLE);
        };
        let header = Header::decode(&bytes)?;
        if header.status != OK {
            return Err(header.status);
        }
        if (op == Registered::OP) != h.is_some()
            || (op != Registered::OP && op != watch::Tile::OP && bytes.len() != 16)
        {
            self.live = false;
            return Err(BAD_MESSAGE);
        }
        Ok((bytes, h))
    }

    fn watch_supported(&self) -> bool {
        self._session.is_some() && self.welcome.features & watch::FEATURE_WATCH != 0
    }
    /// Read at most 1024 pixels of one committed image. Use revision
    /// zero on the first tile, then pass the returned revision.
    pub fn capture(&mut self, q: watch::ReadTile) -> Result<watch::Tile> {
        if !self.watch_supported() {
            return Err(sumi_proto::UNSUPPORTED);
        }
        let mut b = [0; 64];
        let n = q.encode(&mut b)?;
        let (bytes, _) = self.request(&mut b[..n], None)?;
        let tile = watch::Tile::decode(&bytes)?;
        if tile.pixels.len() != (q.w * q.h) as usize
            || q.revision != 0 && tile.revision != q.revision
        {
            return Err(BAD_MESSAGE);
        }
        Ok(tile)
    }
    /// Allow one app-defined command. Zero withdraws the opt-in.
    pub fn permit_command(&mut self, command: u32) -> Result<()> {
        if !self.watch_supported() {
            return Err(sumi_proto::UNSUPPORTED);
        }
        let mut b = [0; 32];
        let n = watch::PermitCommand { command }.encode(&mut b)?;
        self.request(&mut b[..n], None).map(|_| ())
    }
    /// Success means queued at the receiver, never proof of execution.
    pub fn perform(&mut self, q: watch::Perform) -> Result<()> {
        if !self.watch_supported() {
            return Err(sumi_proto::UNSUPPORTED);
        }
        let mut b = [0; 48];
        let n = q.encode(&mut b)?;
        self.request(&mut b[..n], None).map(|_| ())
    }
    pub fn register(&mut self) -> Result<()> {
        let c = self.config.as_ref().ok_or(BAD_MESSAGE)?;
        let (width, height) = c.buffer_size(&self.welcome)?;
        let len = u64::from(width) * u64::from(height) * 4;
        let mut buf = [0; 64];
        let n = RegisterBuffer {
            width,
            height,
            format: self.format,
        }
        .encode(&mut buf)?;
        let quota = Owned(quota_create(len.div_ceil(4096)).map_err(from_error)?);
        let (bytes, vmo) = self.request(&mut buf[..n], Some(quota))?;
        let registered = Registered::decode(&bytes)?;
        if registered.stride_bytes != width * 4 {
            return Err(BAD_MESSAGE);
        }
        let addr = match vm::map_anywhere(vmo.ok_or(BAD_MESSAGE)?.0, len, MAP_WRITE) {
            Ok(addr) => addr,
            Err(e) => {
                if self.forget_buffer(registered.buffer).is_err() {
                    self.live = false;
                }
                return Err(from_error(e));
            }
        };
        self.buffers.push(Mapping {
            size: (width, height),
            addr,
            len,
            id: registered.buffer,
            state: LeaseState::Free,
        });
        Ok(())
    }
    fn forget_buffer(&mut self, buffer: u64) -> Result<()> {
        let mut b = [0; 32];
        let n = Unregister { buffer }.encode(&mut b)?;
        self.request(&mut b[..n], None).map(drop)
    }
    /// Whether a picture is on its way, and windowd has not answered it yet.
    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }
    /// Whether the last picture was refused for a reason that passes, such as too little memory.
    pub fn is_refused(&self) -> bool {
        self.retry.picture.is_some()
    }
    /// Whether [`Self::unregister_idle`] has something to give back.
    pub fn has_idle(&self) -> bool {
        self.live && self.buffers.iter().any(|b| b.state == LeaseState::Free)
    }
    /// Release idle mappings before replacing a buffer pair. What windowd does
    /// not take back now stays until the next call.
    pub fn unregister_idle(&mut self) -> Result<()> {
        while let Some(i) = self
            .buffers
            .iter()
            .position(|b| b.state == LeaseState::Free)
        {
            match self.forget_buffer(self.buffers[i].id) {
                Err(e) if self.not_yet(e) => break,
                r => r?,
            }
            self.buffers.swap_remove(i);
        }
        Ok(())
    }
    /// Prepare a pair for the last observed configuration. A newer
    /// Configure can arrive during any round trip. Leave it to the caller
    /// to dispatch before attempting a frame for the new size.
    ///
    /// Without memory for the picture the answer is `false` too: the window
    /// stays, and [`Self::wake_at`] says when to try again.
    pub fn prepare(&mut self, serial: u64) -> Result<bool> {
        self.prepare_count(serial, 2)
    }
    /// For clients which serialize rendering and always reconstruct
    /// the entire frame. Wait for release before reusing the only lease.
    pub fn prepare_single(&mut self, serial: u64) -> Result<bool> {
        self.prepare_count(serial, 1)
    }
    fn prepare_count(&mut self, serial: u64, count: usize) -> Result<bool> {
        if self.pending.is_some() || !self.current(serial) || !self.retry.start(clock_get()) {
            return Ok(false);
        }
        let c = self.config.as_ref().ok_or(BAD_MESSAGE)?;
        let size = c.buffer_size(&self.welcome)?;
        // Give the old size back first. The app's job pays for both, and there
        // may be room for one only. windowd takes no picture of the old size
        // any more, and shows its own copy of the last one until a new one comes.
        while let Some(i) = self
            .buffers
            .iter()
            .position(|b| b.size != size && b.state == LeaseState::Free)
        {
            if let Err(e) = self.forget_buffer(self.buffers[i].id) {
                return self.not_now(e, serial, false);
            }
            self.buffers.swap_remove(i);
        }
        while self.buffers.len() < count {
            if !self.current(serial) {
                return Ok(false);
            }
            if let Err(e) = self.register() {
                // Never borrow a busy lease.
                let spare = self
                    .buffers
                    .iter()
                    .any(|b| b.size == size && b.state == LeaseState::Free);
                if !self.not_now(e, serial, spare)? {
                    return Ok(false);
                }
                break;
            }
        }
        Ok(self.current(serial))
    }
    fn current(&self, serial: u64) -> bool {
        self.config.as_ref().map(|c| c.serial) == Some(serial)
    }
    /// Whether to draw with what there is after a refusal. Only a broken
    /// connection is an error, since it ends the program.
    fn not_now(&mut self, status: Status, serial: u64, spare: bool) -> Result<bool> {
        match refused(status, self.live, self.current(serial), spare) {
            Refused::Spare => Ok(true),
            Refused::Resized => Ok(false),
            Refused::Later => {
                self.retry.later(clock_get());
                Ok(false)
            }
            Refused::Broken => Err(status),
        }
    }
    /// A program with a port of its own must call [`Self::poll`] by this time,
    /// even if nothing arrives there: at once for events that came in during a
    /// request, or when a picture is owed. `WAIT_FOREVER` otherwise.
    /// [`Self::wait`] and [`Self::wait_port`] see to it themselves.
    pub fn wake_at(&self) -> u64 {
        if self.queue.is_empty() {
            self.retry.bound(WAIT_FOREVER)
        } else {
            0
        }
    }
    /// Waits on the program's own port, but not past [`Self::wake_at`]. `None`:
    /// the time is up. Poll the window and go on.
    pub fn wait_port(
        &self,
        port: Handle,
        deadline: u64,
    ) -> core::result::Result<Option<Packet>, Error> {
        match port_wait(port, deadline.min(self.wake_at())) {
            Ok(packet) => Ok(Some(packet)),
            Err(Error::TimedOut) => Ok(None),
            Err(e) => Err(e),
        }
    }
    /// Whether a request went through. If it was refused for a reason that
    /// passes by itself, or because the seat is away, a `Redraw` follows, and
    /// the program makes it again then. If the program has not the right for
    /// it, or not yet, nothing follows: the next try comes with the next event.
    pub fn tried(&mut self, result: Result<()>) -> Result<bool> {
        match result {
            Ok(()) => Ok(true),
            Err(e) if self.not_yet(e) => {
                if passes(e) {
                    self.retry.request_later(clock_get());
                }
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }
    /// Whether a refused request can be made again later. Such a refusal is no
    /// reason to end a program and lose what a person has in it.
    pub fn not_yet(&self, status: Status) -> bool {
        self.live && (status == sumi_proto::UNAVAILABLE || passes(status))
    }
    pub fn tracks_activity(&self) -> bool {
        self._session.is_some() && self.welcome.features & FEATURE_ACTIVITY != 0
    }
    pub fn connected(&self) -> bool {
        self.live
    }
    pub fn frame(&mut self) -> Option<Frame<'_>> {
        if !self.live || self.pending.is_some() {
            return None;
        }
        let c = self.config.as_ref()?;
        let size = c.buffer_size(&self.welcome).ok()?;
        let count = self.buffers.len();
        let index = (0..count)
            .map(|i| (self.next as usize % count + i) % count)
            .find(|&i| {
                let b = &self.buffers[i];
                b.state == LeaseState::Free && b.size == size
            })?;
        Some(Frame {
            window: self,
            index,
        })
    }
    /// Ask for a buffer without the memory for it, as often as a program likes.
    #[cfg(feature = "transfer-tests")]
    pub fn exercise_shortage(&mut self) -> Result<()> {
        let c = self.config.as_ref().ok_or(BAD_MESSAGE)?;
        let (width, height) = c.buffer_size(&self.welcome)?;
        let mut b = [0; 64];
        let n = RegisterBuffer {
            width,
            height,
            format: self.format,
        }
        .encode(&mut b)?;
        let q = Owned(quota_create(0).map_err(from_error)?);
        match self.request(&mut b[..n], Some(q)) {
            Err(NO_MEMORY) => Ok(()),
            _ => Err(BAD_MESSAGE),
        }
    }
    /// Exercise refusals on the same connection used for a later real
    /// presentation. No accepted lease may be lost on the failure paths.
    #[cfg(feature = "transfer-tests")]
    pub fn exercise_limits(&mut self) -> Result<()> {
        let Event::Configure(config) = self.wait()? else {
            return Err(BAD_MESSAGE);
        };
        let mut b = [0; 128];
        for (width, pages, status) in [
            (config.width, 0, from_error(Error::NoMemory)),
            (config.width + 1, 500, BAD_MESSAGE),
        ] {
            let n = RegisterBuffer {
                width,
                height: config.height,
                format: XRGB8888,
            }
            .encode(&mut b)?;
            let q = Owned(quota_create(pages).map_err(from_error)?);
            if self.request(&mut b[..n], Some(q)).err() != Some(status) {
                return Err(BAD_MESSAGE);
            }
        }
        self.register()?;
        self.register()?;
        if self.register() != Err(sumi_proto::NO_SPACE) {
            return Err(BAD_MESSAGE);
        }
        for (serial, x, status) in [
            (config.serial + 1, 0, sumi_proto::UNAVAILABLE),
            (config.serial, config.width, BAD_MESSAGE),
        ] {
            let n = Commit {
                commit: 1,
                buffer: self.buffers[0].id,
                serial,
                damage: Damage {
                    rects: vec![Rect {
                        x,
                        y: 0,
                        w: 1,
                        h: 1,
                    }],
                },
            }
            .encode(&mut b)?;
            if self.request(&mut b[..n], None).err() != Some(status) {
                return Err(BAD_MESSAGE);
            }
        }
        self.queue.push_front(Event::Configure(config));
        Ok(())
    }
    /// Leave a real owner-stamped request in flight as the owner exits.
    #[cfg(feature = "transfer-tests")]
    pub fn queue_before_exit(&mut self) -> Result<()> {
        let mut bytes = [0; 16];
        RequestFrame {}.encode(&mut bytes)?;
        self.tx = self.tx.checked_add(1).ok_or(BAD_MESSAGE)?;
        set_txid(&mut bytes, self.tx)?;
        channel_write(self.surface.0, &bytes, &[]).map_err(from_error)
    }
    /// Negative test only. Consume the connection and move the two raw
    /// endpoints out while the controller still observes our process.
    #[cfg(feature = "transfer-tests")]
    pub fn transfer(self, report: Handle) -> Result<()> {
        channel_write(
            report,
            b"ends",
            &[self._session.as_ref().ok_or(BAD_MESSAGE)?.0, self.surface.0],
        )
        .map_err(from_error)?;
        core::mem::forget(self._session);
        core::mem::forget(self.surface);
        Ok(())
    }
    fn desktop_supported(&self) -> bool {
        self._session.is_some() && self.welcome.features & desktop::FEATURE_DESKTOP != 0
    }
    fn desktop_call(&mut self, encode: impl FnOnce(&mut [u8]) -> Result<usize>) -> Result<()> {
        if !self.desktop_supported() {
            return Err(sumi_proto::UNSUPPORTED);
        }
        let mut buf = [0; 96];
        let n = encode(&mut buf)?;
        self.request(&mut buf[..n], None).map(drop)
    }
    /// Manage a window addressed in this connection's session generation.
    pub fn manage(&mut self, q: &desktop::Manage) -> Result<()> {
        if q.generation != self.generation {
            return Err(BAD_MESSAGE);
        }
        self.desktop_call(|b| q.encode(b))
    }
    /// Choose a granted role before first commit. Overlays can move between
    /// frames. For the bottom panel, x must be zero and y is its logical height.
    pub fn role(&mut self, role: u8, x: u32, y: u32) -> Result<()> {
        let q = desktop::Role {
            generation: self.generation,
            role,
            x,
            y,
        };
        self.desktop_call(|b| q.encode(b))
    }
    /// Moves the sheet to one of `desktop::sheet`, for the program that has its
    /// place. Any other gets `UNAVAILABLE`. A height of 0 keeps the one it had.
    /// `Event::Sheet` tells what came of it, as there can be less room.
    pub fn sheet(&mut self, position: u32, height: u32) -> Result<()> {
        self.role(desktop::SHEET, position, height)
    }
    /// Whether an `Event::Sheet` waits to be polled. Ask before [`Self::sheet`]: a
    /// request made from an older place would undo what the person did since.
    ///
    /// This reads what has come, and leaves it in its order. So much can wait
    /// that not all is read. Then it is `true` too, as it is not known, and also if
    /// the connection is lost. Polling goes on in both cases.
    pub fn sheet_waits(&mut self) -> bool {
        loop {
            let waiting = self.queue.len();
            let sheet = |e: &Event| matches!(e, Event::Sheet { .. });
            if !self.live || waiting >= AHEAD || self.queue.iter().any(sheet) {
                return true;
            }
            match self.receive(None, 0) {
                Ok(_) if self.queue.len() == waiting => return false,
                Ok(_) => (),
                // What came before the end is still to be polled, and then the end.
                Err(PEER_CLOSED) => return true,
                Err(_) => self.live = false,
            }
        }
    }
    /// Results and resynchronisation notices arrive as Event::Windows.
    pub fn observe(&mut self, query: u8, fields: u8, x: u32, y: u32) -> Result<()> {
        let q = desktop::Observe {
            generation: self.generation,
            query,
            fields,
            x,
            y,
        };
        self.desktop_call(|b| q.encode(b))
    }
    /// An action of zero unregisters the chord.
    pub fn hotkey(&mut self, key: u16, mods: u16, action: u64) -> Result<()> {
        let q = desktop::Hotkey {
            generation: self.generation,
            key,
            mods,
            action,
        };
        self.desktop_call(|b| q.encode(b))
    }
    /// Update the next published frame's caption. Older peers keep the initial title.
    pub fn set_title(&mut self, title: &str) -> Result<()> {
        if self.welcome.features & FEATURE_TITLE == 0 {
            return Ok(());
        }
        let mut buf = [0; 160];
        let n = SetTitle {
            title: title.into(),
        }
        .encode(&mut buf)?;
        self.request(&mut buf[..n], None).map(drop)
    }

    pub fn input_supported(&self) -> bool {
        self.welcome.features & FEATURE_INPUT != 0
    }
    /// Enable UTF-8 edits on this surface. Insert only COMMIT_TEXT edits. Ask before the first picture
    /// to have the text of the first key.
    pub fn set_text_input(&mut self, enabled: bool) -> Result<()> {
        if !self.input_supported() {
            return Err(sumi_proto::UNSUPPORTED);
        }
        let mut buf = [0; 32];
        let n = SetTextInput { enabled }.encode(&mut buf)?;
        self.request(&mut buf[..n], None).map(drop)
    }
    /// Request free, confined or relative motion. Escape always belongs to the user.
    pub fn set_pointer_mode(&mut self, mode: u8) -> Result<()> {
        if !self.input_supported() {
            return Err(sumi_proto::UNSUPPORTED);
        }
        let mut buf = [0; 32];
        let n = SetPointer { mode }.encode(&mut buf)?;
        self.request(&mut buf[..n], None).map(drop)
    }
    /// Delegate the last genuine press to this window or a member of its family.
    pub fn activate(&mut self, gesture: Gesture, target: u64) -> Result<()> {
        if !self.input_supported() {
            return Err(sumi_proto::UNSUPPORTED);
        }
        let mut buf = [0; 48];
        let n = Activate {
            epoch: gesture.epoch,
            serial: gesture.serial,
            target,
        }
        .encode(&mut buf)?;
        self.request(&mut buf[..n], None).map(drop)
    }
    /// Ask windowd to enter fullscreen or restore the preceding placement.
    /// Success acknowledges the request, not the presentation. Observe
    /// Event::Configure for the effective state, size and scale. On the first
    /// launch this may be called before presenting any content.
    pub fn request_fullscreen(&mut self, enabled: bool) -> Result<()> {
        if self._session.is_none() || self.welcome.features & FEATURE_FULLSCREEN == 0 {
            return Err(sumi_proto::UNSUPPORTED);
        }
        let mut buf = [0; 32];
        let n = RequestFullscreen { enabled }.encode(&mut buf)?;
        self.request(&mut buf[..n], None).map(drop)
    }
    /// The latest server configuration read by this endpoint.
    pub fn is_fullscreen(&self) -> bool {
        self.config.as_ref().is_some_and(|c| c.state == FULLSCREEN)
    }
    pub fn set_shape(&mut self, shape: &SetShape) -> Result<()> {
        if self.welcome.features & FEATURE_SHAPE == 0 {
            return Err(sumi_proto::UNSUPPORTED);
        }
        let mut bytes = [0; 128];
        let n = shape.encode(&mut bytes)?;
        self.request(&mut bytes[..n], None).map(drop)
    }
    pub fn request_frame(&mut self) -> Result<()> {
        let mut buf = [0; 16];
        RequestFrame {}.encode(&mut buf)?;
        self.request(&mut buf, None).map(drop)
    }
    pub fn destroy(mut self) -> Result<()> {
        let mut buf = [0; 16];
        Destroy {}.encode(&mut buf)?;
        self.request(&mut buf, None).map(drop)
    }
    fn event(&mut self, deadline: u64) -> Result<Option<Event>> {
        if !self.live {
            return Err(sumi_proto::UNAVAILABLE);
        }
        if self.queue.is_empty() {
            let until = self.retry.bound(deadline);
            match self.receive(None, until) {
                Ok(_) => (),
                Err(TIMED_OUT) => (),
                Err(e) => {
                    self.live = false;
                    return Err(e);
                }
            }
            // The picture is still owed, and windowd does not know it.
            if self.queue.is_empty() && self.retry.due(clock_get()) {
                return Ok(Some(Event::Redraw));
            }
        }
        Ok(self.queue.pop_front())
    }
    pub fn identity(&self) -> (u64, u64) {
        (self.generation, self.id)
    }
    /// Arm one notification only. The port carries readiness, never
    /// messages. poll() remains the sole reader for the surface.
    pub fn arm(&self, port: Handle, key: u64) -> Result<()> {
        sumi_rt::wait_async(self.surface.0, SIG_READABLE | SIG_PEER_CLOSED, port, key)
            .map_err(from_error)
    }
    pub fn poll(&mut self) -> Result<Option<Event>> {
        self.event(0)
    }
    /// `None`: the time is up, or a picture can be tried again before that.
    pub fn wait_until(&mut self, deadline: u64) -> Result<Option<Event>> {
        self.event(deadline)
    }
    pub fn wait(&mut self) -> Result<Event> {
        loop {
            if let Some(event) = self.event(WAIT_FOREVER)? {
                return Ok(event);
            }
        }
    }
}

/// Exclusive borrow prevents unmapping, dispatch or a second lease. Dropping
/// before commit leaves the buffer free. No slice escapes the borrow.
pub struct Frame<'a> {
    window: &'a mut Window,
    index: usize,
}
impl Frame<'_> {
    pub fn pixels(&mut self) -> &mut [u32] {
        let b = &self.window.buffers[self.index];
        // SAFETY: checked packed length and alignment, unique lease and mapping.
        unsafe { core::slice::from_raw_parts_mut(b.addr as *mut u32, b.len as usize / 4) }
    }
    /// Hands the picture over. `None`: not now, and `Redraw` or `Configure`
    /// says when to draw again. The program goes on until then.
    pub fn offer(self) -> Result<Option<u64>> {
        let Frame { window, index } = self;
        let frame = Frame {
            window: &mut *window,
            index,
        };
        match frame.commit() {
            Ok(commit) => Ok(Some(commit)),
            Err(e) if window.not_yet(e) => Ok(None),
            Err(e) => Err(e),
        }
    }
    /// As [`Self::offer`], with every refusal as an error.
    pub fn commit(self) -> Result<u64> {
        let w = self.window;
        let c = w.config.as_ref().ok_or(BAD_MESSAGE)?;
        let (width, height) = c.buffer_size(&w.welcome)?;
        let serial = c.serial;
        let commit = w.next.checked_add(1).ok_or(BAD_MESSAGE)?;
        let buffer = w.buffers[self.index].id;
        let mut buf = [0; 80];
        let n = Commit {
            commit,
            buffer,
            serial,
            damage: Damage {
                rects: vec![Rect {
                    x: 0,
                    y: 0,
                    w: width,
                    h: height,
                }],
            },
        }
        .encode(&mut buf)?;
        w.buffers[self.index].state = LeaseState::Submitted(commit);
        w.pending = Some(commit);
        match w.request(&mut buf[..n], None) {
            Ok(_) => {
                w.next = commit;
                Ok(commit)
            }
            Err(e) => {
                if w.live {
                    w.buffers[self.index].state = LeaseState::Free;
                    w.pending = None;
                }
                // A new size that came in meanwhile is drawn at once.
                if w.live && passes(e) && w.current(serial) {
                    w.retry.later(clock_get());
                }
                Err(e)
            }
        }
    }
}
