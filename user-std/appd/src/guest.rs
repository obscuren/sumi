//! An instance owns one killable job and a fresh channel. All partial
//! spawn paths tear down the job. No program search occurs after review.
pub(crate) use appd::admission::Lease;
use appd::{
    Owner, Session, Ticket,
    delivery::Transfer,
    system::{EXTRAS, Ready, SystemApp},
};
use std::os::sumi::{
    handle::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle},
    process::{ChildExt, CommandExt},
};
use std::process::{Child, Command, Stdio};
use sumi_abi::{JOB_NEW_APP, JOB_RIGHTS, JobLimits, PROCESS_RUNNING};
use sumi_bundle::{code::Bound, guest::Program};
pub(crate) mod runtime;
use sumi_proto::{
    app::{DOCUMENT_MAX, Instance, Packet, SIZE},
    window::starting::Shown,
};
use sumi_rt::{
    Error, Handle, MsgInfo, SIG_EXITED, SIG_PEER_CLOSED, SIG_READABLE, channel_create,
    channel_read, channel_write, clock_get, handle_duplicate, job_create, job_kill, job_list,
    process_info, wait_async, wait_one,
};
#[cfg(feature = "desktop-tests")]
use sumi_rt::{job_usage, port_create, port_wait};
pub fn own(h: Handle) -> OwnedHandle {
    // SAFETY: only called on a fresh handle from a successful syscall.
    unsafe { OwnedHandle::from_raw_handle(h.0) }
}
pub fn raw(h: &OwnedHandle) -> Handle {
    Handle(h.as_raw_handle())
}
/// Only the test images give `appd` a log. In a login session no program has
/// one (invariant A4), and nothing is said there.
static LOG: std::sync::OnceLock<Handle> = std::sync::OnceLock::new();
pub fn log_to(log: Handle) {
    let _ = LOG.set(log);
}
/// Says once how an application ended. Its standard error leads nowhere, so
/// otherwise nobody would learn that it did not end by itself.
struct Ending {
    process: Handle,
    pid: u64,
    said: bool,
}
impl Ending {
    /// While the process handle is open.
    fn say(&mut self) {
        let Some(&log) = LOG.get().filter(|_| !self.said) else {
            return;
        };
        self.said = true;
        // Its channel closes a moment before the process is gone.
        let ended = wait_one(
            self.process,
            SIG_EXITED,
            sumi_rt::deadline_after(100_000_000),
        )
        .and_then(|_| sumi_rt::process_status(self.process));
        let pid = self.pid;
        let _ = match ended {
            Ok(s) => sumi_rt::debug_format(
                log,
                format_args!("app pid {pid} ended ({})", sumi_rt::supervise::How(s)),
            ),
            Err(_) => sumi_rt::debug_format(log, format_args!("app pid {pid} ended (stopped)")),
        };
    }
}
impl Drop for Ending {
    fn drop(&mut self) {
        self.say();
    }
}
struct Job(OwnedHandle);
impl Drop for Job {
    fn drop(&mut self) {
        let _ = job_kill(raw(&self.0));
    }
}
pub type Broker = Session<Option<Transfer<OwnedHandle>>>;
use sumi_proto::app::action;
pub enum Incoming {
    Publish(u64, u64, String, Vec<u8>, OwnedHandle),
    Pick(u64, u64, OwnedHandle),
    Root(sumi_exchange::root::Request, Option<OwnedHandle>),
    Open(sumi_exchange::program::ApplicationOpen, OwnedHandle),
    Vote(sumi_proto::Stamp, sumi_proto::app::termination::Message),
    Lifecycle,
    Notice(sumi_exchange::notice::Message, OwnedHandle),
    Tray(sumi_exchange::tray::Message, OwnedHandle),
    Optional(sumi_proto::app::permissions::Request, OwnedHandle),
    Action(sumi_proto::Stamp, action::Message, Option<OwnedHandle>),
}
pub struct ChildJob {
    // Dropped first, while the job and the process handle are still there.
    _ending: Ending,
    pub bookmark: Option<[u8; 32]>,
    _lease: Option<Lease>,
    roots: Vec<(Lease, Option<OwnedHandle>)>,
    reopen: std::cell::Cell<Option<u64>>,
    _job: Job,
    _runtime: Option<runtime::View>,
    child: Child,
    channel: OwnedHandle,
    pub instance: Instance,
    pub owner: Owner,
    pub scratch: Option<crate::files::Scratch>,
    /// Only [`ChildJob::sealed`] sets it.
    system: Option<&'static SystemApp>,
}
/// Only a verified system terminal receives a private shell subtree.
/// The program name and the manifest alone never select this profile.
pub struct Terminal {
    pub shortcut: Option<&'static str>,
    pub commands: Option<OwnedHandle>,
    pub placement: Option<appd::checkpoint::Placement>,
    pub draft: Option<OwnedHandle>,
    pub direct: Option<OwnedHandle>,
    pub exchange: OwnedHandle,
    pub user: String,
    pub home: String,
    pub zone: String,
}
#[derive(Default)]
pub struct Interactive {
    pub bookmark: Option<[u8; 32]>,
    pub previous: Option<[u8; 32]>,
    pub clipboard: Option<OwnedHandle>,
    pub placement: Option<appd::checkpoint::Placement>,
    /// The place of the sheet, and not one of an ordinary window.
    pub sheet: bool,
    /// The list of apps, and the way to open them.
    pub programs: Option<OwnedHandle>,
}
/// What a sealed app gets besides its view.
pub enum With {
    Shell(Terminal),
    Window {
        clipboard: OwnedHandle,
        sheet: bool,
        programs: Option<OwnedHandle>,
    },
}
impl ChildJob {
    /// The sealed app that this was started from, and with it its rights.
    pub fn system(&self) -> Option<&'static SystemApp> {
        self.system
    }
    /// Every start of a sealed app. Nothing else gives an instance the rights of the table.
    pub fn sealed(
        parent: Handle,
        ready: Ready<Program>,
        view: OwnedHandle,
        window_view: Handle,
        ticket: Ticket,
        broker: &mut Broker,
        with: With,
    ) -> Result<Self, Error> {
        let (app, program) = ready.into_parts();
        let (terminal, extras) = match with {
            With::Shell(t) if app.rights.shell => (Some(t), Interactive::default()),
            With::Window {
                clipboard,
                sheet,
                programs,
            } if !app.rights.shell
                && (app.rights.sheet || !sheet)
                && (programs.is_none() || sheet && app.rights.programs) =>
            {
                let extras = Interactive {
                    clipboard: Some(clipboard),
                    sheet,
                    programs,
                    ..Default::default()
                };
                (None, extras)
            }
            _ => return Err(Error::AccessDenied),
        };
        let mut this = Self::spawn_inner(
            parent,
            program,
            &format!("/boot/applications/{}/{}", app.directory, app.executable),
            view,
            Some((window_view, EXTRAS)),
            ticket,
            broker,
            terminal,
            extras,
        )?;
        this.system = Some(app);
        Ok(this)
    }
    #[cfg(feature = "desktop-tests")]
    pub fn start(
        parent: Handle,
        program: impl Into<Bound<Program>>,
        name: &str,
        view: OwnedHandle,
        window_view: Option<(Handle, u16)>,
        ticket: Ticket,
        broker: &mut Broker,
    ) -> Result<Self, Error> {
        Self::spawn(
            parent,
            program,
            name,
            view,
            window_view,
            ticket,
            broker,
            None,
        )
    }
    pub fn placement(&self, until: u64) -> Result<appd::checkpoint::Placement, Error> {
        self._lease
            .as_ref()
            .ok_or(Error::AccessDenied)?
            .placement(until)
    }
    /// The kernel's tag of the code that the live process `pid` runs, if it is
    /// in this instance's job. 0 for every other process, and once it has ended.
    pub fn image(&self, pid: u64) -> u64 {
        sumi_rt::process_image(raw(&self._job.0), pid).unwrap_or(0)
    }
    pub fn launch_id(&self) -> Option<u64> {
        self._lease.as_ref().map(|l| l.identity().1)
    }
    /// The generation and the number of the app's first window and of its extra ones.
    pub fn surfaces(&self) -> impl Iterator<Item = (u64, u64)> {
        let roots = self.roots.iter().map(|(lease, _)| lease);
        self._lease.iter().chain(roots).map(Lease::identity)
    }
    /// The windows beside this app's, if its first one is in front.
    pub fn windows(
        &self,
        until: u64,
    ) -> Result<Vec<sumi_proto::window::listing::Row>, sumi_proto::Status> {
        self._lease
            .as_ref()
            .ok_or(sumi_proto::ACCESS_DENIED)?
            .windows(until)
    }
    /// How long the desktop was on the screen since this app got its window's place.
    pub fn shown(&self, until: u64) -> Result<Shown, sumi_proto::Status> {
        self._lease
            .as_ref()
            .ok_or(sumi_proto::ACCESS_DENIED)?
            .shown(until)
    }
    /// Before the app is ended because it did not answer in time.
    pub fn late(&self, until: u64) -> Result<(), sumi_proto::Status> {
        self._lease
            .as_ref()
            .ok_or(sumi_proto::ACCESS_DENIED)?
            .late(until)
    }
    pub fn exchange(
        &self,
        q: sumi_proto::window::admission::Evidence,
        until: u64,
    ) -> Result<(), Error> {
        self._lease
            .as_ref()
            .ok_or(Error::AccessDenied)?
            .exchange(q, until)
    }
    /// Only the checks start a terminal like this, without its rights.
    #[cfg(feature = "desktop-tests")]
    pub fn spawn(
        parent: Handle,
        program: impl Into<Bound<Program>>,
        name: &str,
        view: OwnedHandle,
        window_view: Option<(Handle, u16)>,
        ticket: Ticket,
        broker: &mut Broker,
        terminal: Option<Terminal>,
    ) -> Result<Self, Error> {
        Self::spawn_inner(
            parent,
            program,
            name,
            view,
            window_view,
            ticket,
            broker,
            terminal,
            Interactive::default(),
        )
    }
    pub fn interactive(
        parent: Handle,
        program: impl Into<Bound<Program>>,
        name: &str,
        view: OwnedHandle,
        window_view: Option<(Handle, u16)>,
        ticket: Ticket,
        broker: &mut Broker,
        extras: Interactive,
    ) -> Result<Self, Error> {
        Self::spawn_inner(
            parent,
            program,
            name,
            view,
            window_view,
            ticket,
            broker,
            None,
            extras,
        )
    }
    fn spawn_inner(
        parent: Handle,
        program: impl Into<Bound<Program>>,
        name: &str,
        view: OwnedHandle,
        window_view: Option<(Handle, u16)>,
        ticket: Ticket,
        broker: &mut Broker,
        terminal: Option<Terminal>,
        extras: Interactive,
    ) -> Result<Self, Error> {
        let context = ticket.startup.ok_or(Error::Invalid)?;
        // App slots are independent of windowd's roots and popups. The
        // broker already holds this ticket and any starts pending review.
        // Later requests must not displace a ticket already under review.
        // Reopens are deliveries and never enter this path.
        const APPLICATIONS: usize = 5;
        if std::env::args().skip(1).any(|s| s == "--desktop-capacity")
            && broker
                .running()
                .filter(|(id, _, _)| id.serial <= ticket.instance.serial)
                .filter(|(id, _, _)| Some(*id) != broker.sheet)
                .count()
                > APPLICATIONS
        {
            return Err(Error::Busy);
        }
        let until = sumi_rt::deadline_after(appd::STARTUP);
        let (mut lease, window) = match window_view {
            Some((view, _)) => {
                let take = if extras.sheet {
                    Lease::sheet
                } else {
                    Lease::reserve
                };
                let (lease, endpoint) = take(view, until)?;
                (Some(lease), Some(endpoint))
            }
            None => (None, None),
        };
        let limits = JobLimits {
            frames: if window.is_some() { 5632 } else { 768 },
            kernel_bytes: if terminal.is_some() {
                12 << 20
            } else {
                4 << 20
            },
            processes: if terminal.is_some() { 7 } else { 1 },
            threads: if terminal.is_some() { 18 } else { 2 },
            max_priority: 16,
            ..JobLimits::UNLIMITED
        };
        let job = Job(own(job_create(parent, &limits, JOB_NEW_APP)?));
        let j = raw(&job.0);
        let (local, remote) = channel_create()?;
        let (channel, peer) = (own(local), own(remote));
        let mut cmd = Command::new(name);
        let runtime = runtime::bind(&mut cmd, program.into())?;
        cmd.current_dir("/")
            .env_clear()
            .session(None)
            .terminal(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .handle("ns", view)
            .handle("application", peer)
            .job(own(handle_duplicate(j, JOB_RIGHTS)?));
        if let Some(w) = window {
            cmd.handle("window", w);
        }
        let placement = terminal
            .as_ref()
            .and_then(|t| t.placement)
            .or(extras.placement);
        for (name, key) in [
            ("SUMI_NEXT_BOOKMARK", extras.bookmark),
            ("SUMI_PRIVATE_BOOKMARK", extras.previous),
        ] {
            if let Some(bytes) = key {
                cmd.env(name, blake3::Hash::from(bytes).to_hex().as_str());
            }
        }
        if extras.sheet {
            cmd.env("SUMI_SHEET", "1");
        }
        if let Some(end) = extras.clipboard {
            cmd.handle("clipboard", end);
        }
        if let Some(end) = extras.programs {
            cmd.handle("programs", end);
        }
        if let Some(t) = terminal {
            if let Some(program) = t.shortcut {
                cmd.env("SUMI_TERMINAL_PROGRAM", program);
            }
            if let Some(issuer) = t.direct {
                cmd.handle("direct-issuer", issuer);
            }
            if let Some(commands) = t.commands {
                cmd.handle("app-issuer", commands);
            }
            if let Some(line) = t.draft {
                cmd.handle("editor-draft", line);
            }
            let shell = own(job_create(
                j,
                &JobLimits {
                    // Fude stays resident while a foreground program runs.
                    // Give the shell subtree 16 MiB within the terminal's
                    // 22 MiB cap, leaving 6 MiB for Suzuri at full usage.
                    frames: 4096,
                    kernel_bytes: 8 << 20,
                    processes: 6,
                    threads: 16,
                    max_priority: 16,
                    ..JobLimits::UNLIMITED
                },
                0,
            )?);
            // Strip APP even when the creator has it. Fude never gets the job
            // containing Suzuri or any other window.
            cmd.env("HOME", t.home)
                .env("USER", &t.user)
                .env("LOGNAME", &t.user)
                .env("TZ", t.zone)
                .handle("shell-job", own(handle_duplicate(raw(&shell), JOB_RIGHTS)?))
                .handle("exchange", t.exchange);
        }
        let child = cmd.spawn().map_err(|_| Error::Invalid)?;
        let proc = Handle(child.process());
        let mut pids = [0; 2];
        if job_list(j, &mut pids)? != 1 {
            return Err(Error::Invalid);
        }
        let p = process_info(j, pids[0])?;
        if p.pid != pids[0]
            || p.state != PROCESS_RUNNING
            || !matches!(wait_one(proc, SIG_EXITED, 0), Err(Error::TimedOut))
        {
            return Err(Error::Invalid);
        }
        let owner = Owner {
            pid: p.pid,
            app: p.app,
            uid: p.uid,
        };
        if let Some(l) = &mut lease {
            l.bind(owner, until)?;
            l.scope(window_view.ok_or(Error::Invalid)?.1, until)?;
            if let Some(p) = placement {
                l.restore(p, until)?
            }
        }
        let this = Self {
            _ending: Ending {
                process: proc,
                pid: p.pid,
                said: false,
            },
            bookmark: extras.bookmark,
            _lease: lease,
            roots: Vec::new(),
            reopen: Default::default(),
            _job: job,
            _runtime: runtime,
            child,
            channel,
            instance: ticket.instance,
            owner,
            scratch: None,
            system: None,
        };
        broker
            .bind(ticket.instance, owner)
            .map_err(|_| Error::AccessDenied)?;
        this.send(context, None)?;
        Ok(this)
    }
    fn send(&self, p: Packet, transfer: Option<Transfer<OwnedHandle>>) -> Result<(), Error> {
        let mut bytes = [0; DOCUMENT_MAX];
        let n =
            appd::delivery::encode(p, transfer.as_ref(), &mut bytes).map_err(|_| Error::Invalid)?;
        let h = raw(&self.channel);
        if let Some(t) = transfer {
            channel_write(h, &bytes[..n], &[raw(t.handle())])?;
            let _ = t.into_handle().into_raw_handle();
            Ok(())
        } else {
            channel_write(h, &bytes[..n], &[])
        }
    }
    pub fn end_message(&self, q: sumi_proto::app::termination::Message) -> Result<(), Error> {
        if self.instance != q.instance {
            return Err(Error::Invalid);
        }
        let mut bytes = [0; SIZE];
        let n = q.encode(&mut bytes).map_err(|_| Error::Invalid)?;
        channel_write(raw(&self.channel), &bytes[..n], &[])
    }
    pub fn revoke(&mut self) {
        self.roots.clear();
        self._lease = None
    }
    #[cfg(feature = "application-check")]
    pub fn expect_success(&mut self, until: u64) -> Result<(), Error> {
        wait_one(Handle(self.child.process()), SIG_EXITED, until)?;
        if self.child.wait().map_err(|_| Error::Invalid)?.success() {
            Ok(())
        } else {
            Err(Error::Invalid)
        }
    }

    /// Whether the program still runs, also a moment after its channels are closed.
    pub fn alive(&self) -> bool {
        let soon = sumi_rt::deadline_after(100_000_000);
        wait_one(Handle(self.child.process()), SIG_EXITED, soon).is_err()
    }
    /// The place of its window. Only the lease of the sheet is asked for more than others.
    pub fn place(&self) -> Result<&Lease, Error> {
        self._lease.as_ref().ok_or(Error::AccessDenied)
    }
    pub fn wait_end(&self, until: u64) {
        let _ = wait_one(Handle(self.child.process()), SIG_EXITED, until);
    }
    pub fn deliver(&self, broker: &mut Broker) -> Result<bool, Error> {
        if let Some(q) = broker.prepare_message(self.instance) {
            self.end_message(q)?;
            return Ok(true);
        }
        if let Some((p, t)) = broker.next(self.instance, clock_get()) {
            self.send(p, t)?;
            use sumi_proto::app::{Event, Intent};
            self.reopen
                .set((p.event == Event::Deliver(Intent::Reopen)).then_some(p.request));
            Ok(true)
        } else {
            Ok(false)
        }
    }
    pub fn optional(&self, op: u32, q: sumi_proto::app::permissions::Request) -> Result<(), Error> {
        self._lease
            .as_ref()
            .ok_or(Error::AccessDenied)?
            .optional(op, q)
    }
    pub fn reap_roots(&mut self) {
        sumi_exchange::root::reap(&mut self.roots, |reply| {
            wait_one(raw(reply), SIG_PEER_CLOSED, 0)
                .ok()
                .map(|seen| seen & SIG_PEER_CLOSED != 0)
        });
    }
    pub fn release_root(&mut self, id: (u64, u64)) {
        if let Some(i) = self
            .roots
            .iter()
            .position(|(lease, _)| lease.identity() == id)
        {
            self.roots.swap_remove(i);
        }
    }
    pub fn add_root(
        &mut self,
        view: Handle,
        proof: sumi_proto::window::admission::Evidence,
        reply: OwnedHandle,
        tracked: bool,
    ) -> Result<(), Error> {
        if self.roots.len() >= 2 || self._lease.is_none() {
            return Err(Error::AccessDenied);
        }
        let until = sumi_rt::deadline_after(1_000_000_000);
        self.exchange(proof, until)?;
        let (mut lease, end) = Lease::reserve(view, until)?;
        lease.bind(self.owner, until)?;
        // Extra roots are ordinary windows without optional scopes.
        lease.scope(0, until)?;
        let (generation, launch) = lease.identity();
        let token = sumi_exchange::root::Request::Release { generation, launch }
            .encode()
            .map_err(|_| Error::Invalid)?;
        channel_write(raw(&reply), &token, &[raw(&end)])?;
        let _ = end.into_raw_handle();
        self.roots.push((lease, tracked.then_some(reply)));
        Ok(())
    }
    pub fn restrict(&self, mask: u16) -> Result<(), Error> {
        self._lease
            .as_ref()
            .ok_or(Error::AccessDenied)?
            .scope(mask, sumi_rt::deadline_after(appd::STARTUP))
    }
    pub fn watch(&self, port: Handle, first: bool) -> Result<(), Error> {
        let key = self.instance.serial.checked_mul(2).ok_or(Error::Invalid)?;
        if first {
            wait_async(Handle(self.child.process()), SIG_EXITED, port, key | 1)?;
        }
        wait_async(
            raw(&self.channel),
            SIG_READABLE | SIG_PEER_CLOSED,
            port,
            key,
        )
    }
    #[cfg(feature = "desktop-tests")]
    pub fn receive(&self, broker: &mut Broker, until: u64) -> Result<(), Error> {
        let h = raw(&self.channel);
        let wait = own(port_create()?);
        let port = raw(&wait);
        wait_async(Handle(self.child.process()), SIG_EXITED, port, 1)?;
        wait_async(h, SIG_READABLE | SIG_PEER_CLOSED, port, 2)?;
        // A reply already queued when the process exits is still authoritative.
        let _ = port_wait(port, until)?;
        self.read_reply(broker).and_then(|q| {
            if matches!(q, Incoming::Lifecycle) {
                Ok(())
            } else {
                Err(Error::Invalid)
            }
        })
    }
    pub fn read_reply(&self, broker: &mut Broker) -> Result<Incoming, Error> {
        let h = raw(&self.channel);
        let mut b = vec![0; action::MAX];
        let mut info = MsgInfo::default();
        let mut handles = [Handle(0); 2];
        channel_read(h, &mut b, &mut handles, &mut info)?;
        let doc = (info.handles >= 1).then(|| own(handles[0]));
        let reply = (info.handles == 2).then(|| own(handles[1]));
        if Owner::from(&info.stamp) != self.owner {
            return Err(Error::AccessDenied);
        }
        let bytes = &b[..info.bytes as usize];
        if sumi_proto::Header::decode(bytes)
            .is_ok_and(|h| h.ordinal == sumi_proto::app::termination::TERMINATION)
        {
            let m = sumi_proto::app::termination::Message::decode(bytes, info.handles as usize)
                .map_err(|_| Error::Invalid)?;
            return Ok(Incoming::Vote(info.stamp, m));
        }
        if let Some(reply) = reply {
            let q = sumi_exchange::picker::Save::decode(bytes, 2).map_err(|_| Error::Invalid)?;
            // Copy before presenting consent. The client can never mutate
            // the staged snapshot even if it retained a writable alias.
            let mut data = vec![0; q.size];
            if !data.is_empty() {
                sumi_rt::vmo_read(raw(doc.as_ref().ok_or(Error::Invalid)?), 0, &mut data)?;
            }
            return Ok(Incoming::Publish(
                q.epoch,
                q.serial,
                q.name.into(),
                data,
                reply,
            ));
        }
        if bytes.starts_with(sumi_exchange::picker::PREFIX) {
            let (epoch, serial) = sumi_exchange::picker::decode(bytes, info.handles as usize)
                .map_err(|_| Error::Invalid)?;
            return Ok(Incoming::Pick(epoch, serial, doc.ok_or(Error::Invalid)?));
        }
        if bytes.starts_with(sumi_exchange::root::PREFIX) {
            let request = sumi_exchange::root::Request::decode(bytes, info.handles as usize)
                .map_err(|_| Error::Invalid)?;
            return Ok(Incoming::Root(request, doc));
        }
        if bytes.starts_with(sumi_exchange::program::ApplicationOpen::PREFIX) {
            let request = sumi_exchange::program::ApplicationOpen::decode(bytes)
                .map_err(|_| Error::Invalid)?;
            return Ok(Incoming::Open(request, doc.ok_or(Error::Invalid)?));
        }
        if bytes.starts_with(b"SN01") {
            let m = sumi_exchange::notice::Message::decode(bytes).map_err(|_| Error::Invalid)?;
            return Ok(Incoming::Notice(m, doc.ok_or(Error::Invalid)?));
        }
        if bytes.starts_with(b"ST02") {
            let m = sumi_exchange::tray::Message::decode(bytes).map_err(|_| Error::Invalid)?;
            return Ok(Incoming::Tray(m, doc.ok_or(Error::Invalid)?));
        }
        if sumi_proto::Header::decode(bytes)
            .map_err(|_| Error::Invalid)?
            .ordinal
            == action::ACTION
        {
            let m = action::Message::decode(bytes, info.handles as usize)
                .map_err(|_| Error::Invalid)?;
            return Ok(Incoming::Action(info.stamp, m, doc));
        }
        if let Some(reply) = doc {
            let request =
                sumi_proto::app::permissions::Request::decode(&b[..info.bytes as usize], 1)
                    .map_err(|_| Error::Invalid)?;
            return Ok(Incoming::Optional(request, reply));
        }
        let p = Packet::decode(&b[..info.bytes as usize], 0).map_err(|_| Error::Invalid)?;
        broker
            .receive(self.instance, &info.stamp, p, clock_get())
            .map_err(|_| Error::AccessDenied)?;
        // Only a matching, authenticated completion may request focus.
        // Headless clients and apps with no mapped surface have no focus target.
        if self.reopen.get() == Some(p.request)
            && broker.can_focus(p.request)
            && let Some(lease) = &self._lease
        {
            self.reopen.set(None);
            let _ = lease.reopen(sumi_rt::deadline_after(500_000_000));
        }
        Ok(Incoming::Lifecycle)
    }
    #[cfg(feature = "desktop-tests")]
    pub fn frames(&self) -> Result<u64, Error> {
        Ok(job_usage(raw(&self._job.0))?.frames)
    }
    #[cfg(feature = "desktop-tests")]
    pub fn finish(mut self, broker: &mut Broker, until: u64) -> Result<(), Error> {
        broker.retire(self.instance);
        wait_one(Handle(self.child.process()), SIG_EXITED, until)?;
        self._ending.say();
        if !self.child.wait().map_err(|_| Error::Invalid)?.success() {
            return Err(Error::Invalid);
        }
        if let Some(l) = self._lease.take() {
            l.release(until)?;
        }
        drop(self.child);
        drop(self.channel);
        loop {
            let u = job_usage(raw(&self._job.0))?;
            if u.frames == 0 && u.kernel_bytes == 0 && u.threads == 0 && u.processes == 0 {
                return Ok(());
            }
            if clock_get() >= until {
                return Err(Error::TimedOut);
            }
            std::thread::yield_now();
        }
    }
}
