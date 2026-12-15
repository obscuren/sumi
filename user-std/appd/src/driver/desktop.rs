//! The session's trusted bootstrap. Only logind can supply the dedicated
//! login channel and app-creation job. Each shell role uses an empty
//! namespace and a fresh application id, even with one shared ELF.
use super::*;
use appd::Owner;
use std::os::sumi::process::{ChildExt, CommandExt};
use std::process::{Child, Command, Stdio};
use sumi_proto::{
    screen::login::{CAP, Kind, Message as Login},
    window::admission::Component,
};
use sumi_rt::{
    JOB_NEW_APP, JOB_RIGHTS, JobLimits, SIG_EXITED, channel_create, handle_duplicate, job_create,
    job_kill, ns, process_info, quota_create,
};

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
    parts: Vec<Part>,
    failures: [(u64, u8); 4],
    locked: bool,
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
pub(crate) fn serve(login: Handle, view: Handle, parent: Handle) -> Result<(), Error> {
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
    let mut d = Driver::new(login, raw(&root), view, parent, None, owner)?;
    let mut parts = Vec::new();
    for c in Component::ALL {
        let part = d.start_component(c).inspect_err(|_| {
            let _ = send(login, Login::signal(Kind::Refused, c as u64));
        })?;
        parts.push(part);
    }
    d.desktop = Some(Desktop {
        parts,
        failures: Default::default(),
        locked: false,
        last: 0,
        controller: None,
    });
    d.watch_issuer()?;
    send(login, Login::signal(Kind::Ready, 0))?;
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
        cmd.env_clear()
            .current_dir("/")
            .session(None)
            .terminal(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .handle("ns", empty)
            .handle(name, right)
            .job(own(handle_duplicate(j, JOB_RIGHTS)?));
        if c == Component::Panel {
            cmd.env("USER", env("USER")?).env("TZ", env("TZ")?).env(
                "SUMI_BOOT_UTC",
                crate::consent::clock_sample(self.view)?.to_string(),
            );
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
        let peer = match c {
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
        let now = clock_get();
        let failures = &mut desktop.failures[index];
        if now.saturating_sub(failures.0) > 60_000_000_000 {
            *failures = (now, 0);
        }
        if failures.1 >= 3 {
            return Err(Error::PeerClosed);
        }
        failures.1 += 1;
        let old = desktop.parts.remove(index);
        let _ = old._lease.release(deadline_after(1_000_000_000));
        if c == Component::Launcher {
            self.launcher = None;
            // Keep the ticket for settlement but never send its result to a replacement.
            if let Some((_, serial, _)) = &mut self.program_ticket {
                *serial = 0;
            }
        }
        let part = self.start_component(c)?;
        self.desktop
            .as_mut()
            .ok_or(Error::Invalid)?
            .parts
            .insert(index, part);
        Ok(())
    }
    pub(super) fn login_request(&mut self) -> Result<(), Error> {
        let mut b = [0; CAP];
        let (sender, n, h) = read(self.issuer, &mut b)?;
        let m = Login::decode(&b[..n], usize::from(h.is_some())).map_err(|_| Error::Invalid)?;
        let desktop = self.desktop.as_mut().ok_or(Error::Invalid)?;
        if desktop.controller.is_some_and(|s| s != sender) || m.serial <= desktop.last {
            return Err(Error::AccessDenied);
        }
        desktop.controller = Some(sender);
        desktop.last = m.serial;
        let reply = match (desktop.locked, m.kind) {
            (false, Kind::Lock) => Kind::Locked,
            (true, Kind::Accepted) if m.name == env("USER")? => Kind::Ready,
            _ => return Err(Error::AccessDenied),
        };
        desktop.locked = !desktop.locked;
        let frames = self.broker.lock(desktop.locked);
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
