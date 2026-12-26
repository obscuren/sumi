//! The session's trusted bootstrap. Only logind can supply the dedicated
//! login channel and app-creation job. Each shell role uses an empty
//! namespace and a fresh application id, even with one shared ELF.
use super::*;
use appd::{
    Owner,
    system::{self, Asked, LeftOut, Opens, Ready, Sealed, SystemApp},
};
use std::os::sumi::process::{ChildExt, CommandExt};
use std::process::{Child, Command, Stdio};
use sumi_config::session_view;
use sumi_exchange::program::Menu;
use sumi_proto::{
    NOT_FOUND,
    screen::login::{CAP, Kind, Message as Login},
    window::admission::Component,
};
use sumi_rt::{
    JOB_NEW_APP, JOB_RIGHTS, JobLimits, SIG_EXITED, channel_create, handle_duplicate, job_create,
    job_kill, ns, process_info, quota_create,
};

mod clients;
mod commands;
mod kura;
mod sheet;
mod tools;
use appd::admission::shell::{Event, Listener};
use sumi_exchange::link::{Link, PREFIX};
const CONSOLE: u64 = 3 << 60;
/// Each kind of connection has its own range of port keys, in this order.
/// Below them all are the applications, with twice a serial under 1 << 60.
const _: () = {
    use appd::tool::KEYS;
    assert!(1 << 61 <= commands::SHELLS && commands::SHELLS < KEYS.start);
    assert!(KEYS.start < KEYS.end && KEYS.end == CONSOLE && CONSOLE < CLIENTS);
};
pub(super) mod reopen;
use appd::terminal::{Role, Route, Selection};
use std::io::Write;
use sumi_bundle::guest::{Program, pin_boot};
const POWER: u64 = ending::KEY - 11;
const PANEL: u64 = ending::KEY - 10;
const CLIENTS: u64 = 1 << 62;
struct Panel {
    owner: Owner,
    channel: OwnedHandle,
    route: Route,
}
impl Panel {
    fn arm(&self, port: Handle) -> Result<(), Error> {
        wait_async(
            raw(&self.channel),
            SIG_READABLE | SIG_PEER_CLOSED,
            port,
            PANEL,
        )
    }
}
/// Looks for the app in the boot image, which is all that `d.root` has.
fn seal(d: &mut Driver, app: &'static SystemApp) -> std::result::Result<Sealed, LeftOut> {
    let until = deadline_after(STARTUP);
    let mut list = Catalogue::default();
    list.scan(Origin::System, d.root, until)?;
    let entry = list.get(&Location::new(Origin::System, app.directory)?)?;
    let (root, dir) = (d.root, &d.access.dir);
    system::seal(
        app,
        entry.clone(),
        &mut d.registry,
        &mut d.access.policy,
        |entry, limit| pin_boot(root, entry, limit, until),
        |registry, ledger| appd::policy::store::save(dir, registry, ledger).is_ok(),
    )
}
/// Restoring a placement can never execute a command or replay a shortcut.
enum TerminalStart<'a> {
    Shell(Option<&'a str>),
    Restore(appd::checkpoint::Entry),
    Doom,
}

/// The code of a sealed app for one start.
fn pinned(
    app: &Sealed,
    root: Handle,
    registry: &Registry,
    until: u64,
) -> Result<Ready<Program>, Code> {
    app.ready(registry, |entry, limit| pin_boot(root, entry, limit, until))
        .map_err(|_| Code::Stale)
}

impl Driver {
    pub(super) fn open_terminal(&mut self, line: Option<&str>) -> Result<Ticket, Code> {
        self.terminal(TerminalStart::Shell(line))
    }
    fn terminal(&mut self, start: TerminalStart<'_>) -> Result<Ticket, Code> {
        self.broker.check_launch()?;
        let (line, saved, shortcut) = match start {
            TerminalStart::Shell(line) => (line, None, None),
            TerminalStart::Restore(entry) => (None, Some(entry), None),
            TerminalStart::Doom => (None, None, Some("/bin/doom")),
        };
        let placement = saved.map(|s| s.placement);
        let state = if let Some(s) = saved {
            let (writer, reader) = pair().map_err(|_| Code::Failed)?;
            let raw_state = sumi_exchange::restore::State {
                role: s.role,
                placement: s.placement,
            }
            .encode()
            .ok_or(Code::Failed)?;
            channel_write(raw(&writer), &raw_state, &[]).map_err(|_| Code::Failed)?;
            Some(reader)
        } else {
            None
        };
        let intent = if placement.is_some() {
            Intent::Restore
        } else {
            Intent::Launch
        };
        let d = self.desktop.as_mut().ok_or(Code::Denied)?;
        let home = env("HOME").map_err(|_| Code::Denied)?;
        let settings = appd::settings::Settings::read(std::path::Path::new(&home));
        d.clients.primary(settings.primary);
        let until = deadline_after(STARTUP);
        let draft = line
            .map(appd::terminal::prepare_draft)
            .transpose()
            .map_err(|_| Code::Denied)?;
        let suzuri = d.terminal();
        let ready = pinned(suzuri, self.root, &self.registry, until)?;
        let ticket = self.broker.admit(
            Destination::Bundle(suzuri.profile(), None),
            intent,
            clock_get(),
            until,
            state.map(Transfer::connection),
        )?;
        let launch = || -> Result<(), Error> {
            let (issuer, peer) = pair()?;
            let (local, exchange) = pair()?;
            let (control, commands) = pair()?;
            let role = Terminal {
                shortcut,
                commands: shortcut.is_none().then_some(commands),
                placement,
                direct: Some(peer),
                draft,
                exchange,
                home,
                user: env("USER")?,
                zone: env("TZ")?,
            };
            let child = self.start_sealed(ready, ticket, With::Shell(role), until)?;
            let port = raw(&self.port);
            let d = self.desktop.as_mut().ok_or(Error::Invalid)?;
            d.clients
                .attach(&self.broker, &child, self.view, port, issuer, local)?;
            if shortcut.is_none() {
                let shell = commands::Shell::new(control, child.owner, port, ticket.instance)?;
                d.shells.insert(ticket.instance, shell);
            }
            self.children.insert(ticket.instance, child);
            Ok(())
        };
        if launch().is_err() {
            self.broker
                .reject(ticket.instance, Outcome::Replied(Reply::Failed));
        }
        Ok(ticket)
    }
    /// Starts the app of a reserved place, or shows the one that runs if there is only
    /// one of it.
    pub(super) fn open_sealed(&mut self, at: &Location, asked: &Asked) -> Result<Ticket, Code> {
        let d = self.desktop.as_ref().ok_or(Code::Denied)?;
        let found = system::at(&d.sealed, at);
        if system::opens(found, asked)? == Opens::Shell {
            return self.open_terminal(None);
        }
        let sealed = found.ok_or(Code::Stale)?;
        self.broker.check_launch()?;
        let until = deadline_after(STARTUP);
        let mut ready = None;
        let check = || {
            ready = Some(pinned(sealed, self.root, &self.registry, until)?);
            Ok(())
        };
        let to = self
            .broker
            .route(sealed.profile(), None, Intent::Launch, check)?;
        let ticket = self
            .broker
            .admit(to, Intent::Launch, clock_get(), until, None)?;
        if let Some(ready) = ready
            && self.open_window(ready, ticket, false, until).is_err()
        {
            self.broker
                .reject(ticket.instance, Outcome::Replied(Reply::Failed));
        }
        self.sheet_opened(ticket.instance);
        Ok(ticket)
    }
    fn open_window(
        &mut self,
        ready: Ready<Program>,
        ticket: Ticket,
        sheet: bool,
        until: u64,
    ) -> Result<(), Error> {
        let (local, clipboard) = pair()?;
        let list = if sheet && ready.app().rights.programs {
            Some(pair()?)
        } else {
            None
        };
        let (list, programs) = list.unzip();
        let with = With::Window {
            clipboard,
            sheet,
            programs,
        };
        let child = self.start_sealed(ready, ticket, with, until)?;
        let d = self.desktop.as_mut().ok_or(Error::Invalid)?;
        if let Some(list) = list {
            d.sheet.takes_list(&child, list)?;
        }
        d.clients
            .attach_application(&child, raw(&self.port), local)?;
        self.children.insert(ticket.instance, child);
        Ok(())
    }
    fn start_sealed(
        &mut self,
        ready: Ready<Program>,
        ticket: Ticket,
        with: With,
        until: u64,
    ) -> Result<ChildJob, Error> {
        let view = ready.app().rights.view;
        let mut tries = 2;
        let ns = loop {
            tries -= 1;
            // What is not bound is left out, and nothing if that cannot be looked up. `appd`
            // has no log to say either (invariant A4). `init`'s log has only what was so when
            // it made the view this one comes from.
            let look = |dir: &str| ns::names_in(self.view, dir, until);
            let (keep, ..) = session_view::bound_or_all(view, look);
            match ns::derive(self.view, &keep, &[], quota_create(64)?, until) {
                Ok(view) => break own(view),
                // One was unbound since it was looked up.
                Err(NOT_FOUND) if tries > 0 => {}
                Err(_) => return Err(Error::AccessDenied),
            }
        };
        let (parent, broker) = (self.parent, &mut self.broker);
        let child = ChildJob::sealed(parent, ready, ns, self.view, ticket, broker, with)?;
        child.watch(raw(&self.port), true)?;
        Ok(child)
    }
    fn panel_request(&mut self) -> Result<(), Error> {
        let d = self.desktop.as_mut().ok_or(Error::Invalid)?;
        let panel = d.panel.as_mut().ok_or(Error::PeerClosed)?;
        let mut buf = [0; 256];
        let (stamp, n, transfer) = read(raw(&panel.channel), &mut buf)?;
        if transfer.is_some() {
            return Err(Error::AccessDenied);
        }
        let owner = panel.owner;
        if buf[..n].starts_with(b"SM01") {
            if Owner::from(&stamp) != owner {
                return Err(Error::AccessDenied);
            }
            panel.arm(raw(&self.port))?;
            if !d.locked && self.broker.preparing().is_none() {
                let request = match Menu::decode(&buf[..n]).map_err(|_| Error::Invalid)? {
                    Menu::Choose(rev, index, remove) => d.pins.choice(rev, index, remove),
                    _ => return Err(Error::AccessDenied),
                };
                if let (Some(l), Some(m)) = (&self.launcher, request) {
                    l.send_menu(m);
                }
            }
            return Ok(());
        }
        if Owner::from(&stamp) == owner
            && let Some(id) = sumi_exchange::kura::acked(&buf[..n])
            && self.kura_ack(id)
        {
            self.kura_step();
            let d = self.desktop.as_ref().ok_or(Error::Invalid)?;
            return d
                .panel
                .as_ref()
                .ok_or(Error::PeerClosed)?
                .arm(raw(&self.port));
        }
        let d = self.desktop.as_mut().ok_or(Error::Invalid)?;
        let panel = d.panel.as_mut().ok_or(Error::PeerClosed)?;
        let terminal = terminal(&d.sealed);
        let (_, action) = self
            .broker
            .receive_program(
                &mut panel.route,
                &Default::default(),
                Owner::from(&stamp),
                &buf[..n],
                &[(terminal.entry(), terminal.record())],
            )
            .map_err(|_| Error::Invalid)?;
        panel.arm(raw(&self.port))?;
        if let Ok(Selection::Session(kind)) = action {
            use sumi_exchange::program::SessionAction::*;
            if d.locked || self.broker.preparing().is_some() || d.power.is_some() {
                return Ok(());
            }
            match kind {
                Lock | Logout => {
                    let action = if matches!(kind, Lock) {
                        Kind::RequestLock
                    } else {
                        Kind::RequestLogout
                    };
                    send(self.issuer, Login::signal(action, 1))?;
                }
                Restart | Shutdown => {
                    // This is a fixed request, never a command or shell line. The
                    // protected password prompt is the user's confirmation.
                    let target = if matches!(kind, Restart) {
                        "reboot"
                    } else {
                        "shutdown"
                    };
                    let Ok((h, _)) = ns::open(
                        self.view,
                        sumi_rt::privilege::PATH,
                        0,
                        deadline_after(STARTUP),
                    ) else {
                        return Ok(());
                    };
                    let peer = own(h);
                    let mut bytes = [0; 128];
                    let n = sumi_proto::privilege::Request {
                        action: sumi_proto::privilege::SYSTEM_POWER,
                        target,
                    }
                    .encode(&mut bytes)
                    .map_err(|_| Error::Invalid)?;
                    sumi_proto::header::set_txid(&mut bytes, 1).map_err(|_| Error::Invalid)?;
                    if wait_async(h, SIG_READABLE | SIG_PEER_CLOSED, raw(&self.port), POWER).is_ok()
                        && channel_write(h, &bytes[..n], &[]).is_ok()
                    {
                        d.power = Some(peer)
                    }
                }
            }
            return Ok(());
        }
        let start = match action {
            Ok(Selection::Terminal(None)) => TerminalStart::Shell(None),
            Ok(Selection::Shortcut) if d.doom => TerminalStart::Doom,
            _ => return Ok(()),
        };
        if let Ok(t) = self.terminal(start) {
            self.desktop.as_mut().unwrap().panel_tickets.push(t.id);
        }
        Ok(())
    }
    pub(super) fn desktop_event(&mut self, key: u64) -> Result<bool, Error> {
        if self.desktop.is_none() {
            return Ok(false);
        }
        if let Some(index) = part_index(key) {
            self.restart_component(index)?;
        } else if key == sheet::SHEET {
            self.sheet_event();
        } else if key == POWER {
            // No grant is transferred. A refusal or cancel simply dismisses the box.
            self.desktop.as_mut().unwrap().power = None;
        } else if key == PANEL {
            if !matches!(self.panel_request(), Ok(()) | Err(Error::ShouldWait)) {
                self.desktop.as_mut().unwrap().panel = None;
            }
        } else if (commands::SHELLS..appd::tool::KEYS.start).contains(&key) {
            self.shell_command(key);
        } else if appd::tool::KEYS.contains(&key) {
            self.tool_event(key);
        } else if (CONSOLE..CLIENTS).contains(&key) {
            let d = self.desktop.as_mut().unwrap();
            if let Some((base, l)) = &mut d.console
                && key >> 32 == *base >> 32
                && matches!(
                    l.dispatch(&self.broker, key, deadline_after(STARTUP)),
                    Err(_) | Ok(Event::Closed)
                )
            {
                d.console = None;
            }
        } else if (CLIENTS..PANEL).contains(&key) {
            let d = self.desktop.as_mut().unwrap();
            let (sealed, children) = (&d.sealed, &self.children);
            let entries = &self.access.entries;
            // `logind` tells of a lock on this channel. What waits there can be one.
            let issuer = self.issuer;
            let desk = clients::Desk {
                protected: d.locked || self.broker.preparing().is_some(),
                name: &|i| {
                    let app = children.get(&i)?.system();
                    let entry = system::started_from(sealed, app, entries.get(&i))?;
                    Some(entry.manifest.application.name.clone())
                },
                calm: &|| matches!(wait_one(issuer, SIG_READABLE, 0), Err(Error::TimedOut)),
            };
            let retired = d.clients.dispatch(key, &self.broker, children, desk);
            if let Some(i) = retired {
                self.retire(i)
            }
        } else {
            return Ok(false);
        }
        Ok(true)
    }
}

struct Job(OwnedHandle);
impl Drop for Job {
    fn drop(&mut self) {
        let _ = job_kill(raw(&self.0));
    }
}
struct Part {
    _lease: Lease,
    _job: Job,
    _child: Child,
    _peer: Option<OwnedHandle>,
}
pub(super) struct Desktop {
    doom: bool,
    appearance: String,
    shells: BTreeMap<Instance, commands::Shell>,
    tools: appd::tool::Connections<tools::Program>,
    console: Option<(u64, Listener)>,
    attempts: Option<reopen::Attempts>,
    pub(super) sealed: Vec<Sealed>,
    pins: appd::terminal::Pins,
    tray_width: u32,
    panel: Option<Panel>,
    power: Option<OwnedHandle>,
    countdown: Vec<u8>,
    kura: kura::Kura,
    pub(super) panel_tickets: Vec<u64>,
    pub(super) clients: clients::Clients,
    /// In the order of `Component::ALL`. The launcher can be missing.
    parts: [Option<Part>; 4],
    sheet: sheet::Sheet,
    failures: [(u64, u8); 4],
    pub(super) locked: bool,
    last: u64,
    controller: Option<Stamp>,
}
fn env(key: &str) -> Result<String, Error> {
    std::env::var(key).map_err(|_| Error::Invalid)
}
fn pair() -> Result<(OwnedHandle, OwnedHandle), Error> {
    channel_create().map(|(a, b)| (own(a), own(b)))
}
fn send(h: Handle, m: Login<'_>) -> Result<(), Error> {
    let mut b = [0; CAP];
    let n = m.encode(&mut b).map_err(|_| Error::Invalid)?;
    channel_write(h, &b[..n], &[])
}
pub(crate) fn serve(
    login: Handle,
    view: Handle,
    parent: Handle,
    control: OwnedHandle,
) -> Result<(), Error> {
    // Use the kernel's own stamp, including the supplementary groups.
    let (a, b) = pair()?;
    channel_write(raw(&a), &[1], &[])?;
    let (owner, _, _) = read(raw(&b), &mut [0])?;
    drop((a, b));
    let root = own(ns::open(
        view,
        "/boot/applications",
        sumi_proto::dir::DIRECTORY,
        deadline_after(STARTUP),
    )
    .map_err(|_| Error::AccessDenied)?
    .0);
    let mut d = Driver::new(login, raw(&root), view, parent, Some(control), owner, true)?;
    let suzuri = seal(&mut d, system::terminal()).map_err(|_| {
        let _ = send(login, Login::signal(Kind::Refused, 10));
        Error::AccessDenied
    })?;
    // Only the immutable system program can enable this menu action. A user
    // bundle, a PATH entry and a label supplied by the panel never select code.
    d.desktop = Some(Desktop {
        doom: std::path::Path::new("/sys/bin/doom").is_file(),
        appearance: appd::settings::appearance(std::path::Path::new(&env("HOME")?)),
        shells: BTreeMap::new(),
        tools: Default::default(),
        console: None,
        attempts: None,
        sealed: vec![suzuri],
        pins: Default::default(),
        tray_width: 0,
        panel: None,
        power: None,
        countdown: Vec::new(),
        kura: kura::Kura::start(raw(&d.port)),
        panel_tickets: Vec::new(),
        clients: clients::Clients::new(d.generation, d.owner.uid)?,
        parts: Default::default(),
        sheet: sheet::Sheet::new(),
        failures: Default::default(),
        locked: false,
        last: 0,
        controller: None,
    });
    for (index, c) in Component::ALL.into_iter().enumerate() {
        if !d.desktop.as_ref().unwrap().sheet.at_login(c) {
            continue;
        }
        let part = d.start_component(c).inspect_err(|_| {
            let _ = send(login, Login::signal(Kind::Refused, c as u64));
        })?;
        d.desktop.as_mut().unwrap().parts[index] = Some(part);
    }
    d.watch_issuer()?;
    send(login, Login::signal(Kind::Ready, 0))?;
    // After `Ready`, which `logind` waits for only so long, and before the first
    // list of apps, which sets the watches.
    super::catalogue::make_applications(view);
    for app in system::others() {
        match seal(&mut d, app) {
            Ok(sealed) => d.desktop.as_mut().unwrap().sealed.push(sealed),
            // Unlike `eprintln`, this cannot fail if nobody reads the log.
            Err(why) => {
                let _ = writeln!(std::io::stderr(), "appd: {}", system::left_out(app, why));
            }
        }
    }
    d.restore_terminals();
    d.run()
}
impl Driver {
    fn start_component(&mut self, c: Component) -> Result<Part, Error> {
        let name = match c {
            Component::Panel => "bar",
            Component::Switcher => "switcher",
            Component::Launcher => "launcher",
            Component::Tray => "tray",
        };
        let job = Job(own(job_create(
            self.parent,
            &JobLimits {
                frames: 1024,
                kernel_bytes: 3 << 20,
                processes: 1,
                threads: 2,
                max_priority: 16,
                ..JobLimits::UNLIMITED
            },
            JOB_NEW_APP,
        )?));
        let j = raw(&job.0);
        let empty = own(ns::derive(
            self.view,
            &[],
            &[],
            quota_create(64)?,
            deadline_after(STARTUP),
        )
        .map_err(|_| Error::AccessDenied)?);
        let (left, right) = pair()?;
        let mut cmd = Command::new("/boot/bin/sumi-shell");
        let appearance = &self.desktop.as_ref().ok_or(Error::Invalid)?.appearance;
        cmd.env_clear()
            .env("SUMI_APPEARANCE", appearance)
            .current_dir("/")
            .session(None)
            .terminal(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .handle("ns", empty)
            .handle(name, right)
            .job(own(handle_duplicate(j, JOB_RIGHTS)?));
        if matches!(c, Component::Panel | Component::Launcher) {
            cmd.env("SUMI_TERMINAL", "1").env("SUMI_PIN_RELAY", "1");
        }
        if c == Component::Panel {
            if self.desktop.as_ref().is_some_and(|d| d.doom) {
                cmd.env("SUMI_SHORTCUT", "Doom");
            }
            cmd.env("USER", env("USER")?).env("TZ", env("TZ")?);
        }
        let child = cmd.spawn().map_err(|_| Error::Invalid)?;
        let mut ids = [0; 2];
        if sumi_rt::job_list(j, &mut ids)? != 1 {
            return Err(Error::Invalid);
        }
        let p = process_info(j, ids[0])?;
        if p.uid != self.owner.uid || p.app == self.owner.app || p.pid == 0 {
            return Err(Error::AccessDenied);
        }
        let owner = Owner {
            uid: p.uid,
            pid: p.pid,
            app: p.app,
        };
        let lease = Lease::component(self.view, raw(&left), owner, c, deadline_after(STARTUP))?;
        if c == Component::Panel {
            lease.appearance(appearance, deadline_after(STARTUP))?;
        }
        let peer = match c {
            Component::Panel => {
                let panel = Panel {
                    owner,
                    channel: left,
                    route: Route::new(owner, Role::Panel).map_err(|_| Error::Invalid)?,
                };
                panel.arm(raw(&self.port))?;
                let desktop = self.desktop.as_mut().ok_or(Error::Invalid)?;
                if !desktop.countdown.is_empty() {
                    let _ = channel_write(raw(&panel.channel), &desktop.countdown, &[]);
                }
                desktop.panel = Some(panel);
                desktop.notify_panel(desktop.pins.snapshot());
                desktop.notify_panel(Menu::Tray(desktop.tray_width));
                // The storage line's next item (6I-11c), the login
                // notices included.
                self.kura_resend();
                self.kura_step();
                None
            }
            Component::Tray => {
                self.install_tray(owner, left)?;
                None
            }
            Component::Launcher => {
                self.install_launcher(owner, left)?;
                None
            }
            _ => Some(left),
        };
        wait_async(
            Handle(child.process()),
            SIG_EXITED,
            raw(&self.port),
            part_key(c),
        )?;
        Ok(Part {
            _lease: lease,
            _job: job,
            _child: child,
            _peer: peer,
        })
    }
    pub(super) fn restart_component(&mut self, index: usize) -> Result<(), Error> {
        let desktop = self.desktop.as_mut().ok_or(Error::Invalid)?;
        let c = Component::ALL[index];
        // This can come from a launcher that `settle_starter` has ended.
        let ended = |p: &Part| wait_one(Handle(p._child.process()), SIG_EXITED, 0).is_ok();
        if !desktop.parts[index].as_ref().is_some_and(ended) {
            return Ok(());
        }
        let now = clock_get();
        let failures = &mut desktop.failures[index];
        if now.saturating_sub(failures.0) > 60_000_000_000 {
            *failures = (now, 0);
        }
        if failures.1 >= 3 {
            return Err(Error::PeerClosed);
        }
        failures.1 += 1;
        self.end_component(c);
        let part = self.start_component(c)?;
        self.desktop.as_mut().ok_or(Error::Invalid)?.parts[index] = Some(part);
        Ok(())
    }
    fn end_component(&mut self, c: Component) {
        let index = c as usize - Component::Panel as usize;
        let Some(desktop) = &mut self.desktop else {
            return;
        };
        if let Some(old) = desktop.parts[index].take() {
            let _ = old._lease.release(deadline_after(1_000_000_000));
        }
        if c == Component::Launcher {
            desktop.sheet.rule.launcher_gone();
            self.end_list();
        }
    }
    /// Nobody has the list of apps now, or the next one gets it.
    fn end_list(&mut self) {
        if let Some(d) = &mut self.desktop {
            d.clear_pins(true);
        }
        self.launcher = None;
        // Keep the ticket for settlement but never send its result to a replacement.
        if let Some((_, serial, _)) = &mut self.program_ticket {
            *serial = 0;
        }
    }
    pub(super) fn login_request(&mut self) -> Result<(), Error> {
        let mut b = [0; CAP];
        let (sender, n, h) = read(self.issuer, &mut b)?;
        if let Ok(note) = sumi_proto::screen::Notice::decode(&b[..n]) {
            let desktop = self.desktop.as_mut().ok_or(Error::Invalid)?;
            if desktop.controller.is_some_and(|s| s != sender)
                || h.is_some()
                || !note.message.is_empty()
            {
                return Err(Error::AccessDenied);
            }
            desktop.controller = Some(sender);
            desktop.countdown.clear();
            if note.kind == sumi_proto::screen::NOTICE_SCHEDULED {
                desktop.countdown.extend_from_slice(&b[..n]);
            }
            if let Some(panel) = &desktop.panel {
                let _ = channel_write(raw(&panel.channel), &b[..n], &[]);
            }
            return self.watch_issuer();
        }
        if b[..n].starts_with(PREFIX) {
            let link = Link::decode(&b[..n], h.is_some()).ok_or(Error::Invalid)?;
            let desktop = self.desktop.as_mut().ok_or(Error::Invalid)?;
            if desktop.controller.is_some_and(|s| s != sender)
                || link.serial <= desktop.last
                || desktop.locked
            {
                return Err(Error::AccessDenied);
            }
            desktop.controller = Some(sender);
            desktop.last = link.serial;
            // Each listener occupies a distinct range. A stale queued signal
            // from a previous console cannot wake its replacement.
            desktop.console = None;
            let mut reply = Kind::Linked;
            if let (Some(p), Some(issuer)) = (link.shell, h) {
                let owner = Owner {
                    uid: p.uid,
                    app: p.app,
                    pid: p.pid,
                };
                if link.serial < 1 << 28
                    && let Ok(grant) = self.broker.console_grant(
                        owner,
                        p.session,
                        Some((p.session, self.generation)),
                    )
                {
                    let base = CONSOLE | (link.serial << 32);
                    if let Ok(l) = Listener::shared(self.view, issuer, grant, raw(&self.port), base)
                    {
                        desktop.console = Some((base, l))
                    }
                }
                if desktop.console.is_none() {
                    reply = Kind::Refused;
                }
            }
            self.watch_issuer()?;
            return send(self.issuer, Login::signal(reply, link.serial));
        }
        let m = Login::decode(&b[..n], usize::from(h.is_some())).map_err(|_| Error::Invalid)?;
        let desktop = self.desktop.as_mut().ok_or(Error::Invalid)?;
        if desktop.controller.is_some_and(|s| s != sender) || m.serial <= desktop.last {
            return Err(Error::AccessDenied);
        }
        desktop.controller = Some(sender);
        desktop.last = m.serial;
        let reply = match (desktop.locked, m.kind) {
            (false, Kind::Lock) => Kind::Locked,
            (true, Kind::Resume) if m.name == env("USER")? => Kind::Ready,
            _ => return Err(Error::AccessDenied),
        };
        desktop.console = None;
        if desktop.locked {
            // Never execute a command queued during the protected interval.
            // A caller which raced unlock must reconnect in a new terminal.
            desktop.shells.retain(|_, shell| !shell.queued());
            desktop.unlock_tools();
        } else {
            desktop.abandon_lines(&mut self.broker);
        }
        desktop.locked = !desktop.locked;
        let frames = self.broker.lock(desktop.locked);
        desktop.clients.lock(desktop.locked, &self.broker)?;
        self.tell_sheet();
        self.broadcast(frames);
        self.watch_issuer()?;
        send(
            self.issuer,
            Login::signal(reply, if reply == Kind::Ready { 0 } else { m.serial }),
        )
    }
}
const fn part_key(c: Component) -> u64 {
    ending::KEY - 1 - (c as u64 - Component::Panel as u64)
}
pub(super) fn part_index(key: u64) -> Option<usize> {
    Component::ALL.iter().position(|&c| part_key(c) == key)
}

fn terminal(sealed: &[Sealed]) -> &Sealed {
    let found = system::find(sealed, system::terminal());
    found.expect("`serve` makes no desktop without its terminal")
}
impl Desktop {
    pub(super) fn terminal(&self) -> &Sealed {
        terminal(&self.sealed)
    }
    fn notify_panel(&self, m: Menu) {
        if let Some(p) = &self.panel
            && let Ok(b) = m.encode()
        {
            let _ = channel_write(raw(&p.channel), &b, &[]);
        }
    }
    pub(super) fn clear_pins(&mut self, disconnect: bool) {
        if self.pins.clear(disconnect) {
            self.notify_panel(self.pins.snapshot());
        }
    }
    pub(super) fn publish_pins(&mut self, revision: u64, names: Vec<String>) -> Result<(), Error> {
        self.pins
            .publish(revision, names)
            .map_err(|_| Error::Invalid)?;
        self.notify_panel(self.pins.snapshot());
        Ok(())
    }
    pub(super) fn launcher_shown(&mut self, open: bool) {
        self.sheet.rule.launcher(open);
    }
    pub(super) fn kokoro_opened(&mut self) {
        self.sheet.rule.used();
    }
    pub(super) fn tray_width(&mut self, width: u32) {
        if self.tray_width != width {
            self.tray_width = width;
            self.notify_panel(Menu::Tray(width));
        }
    }
}
