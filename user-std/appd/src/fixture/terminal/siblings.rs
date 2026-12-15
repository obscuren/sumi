//! Exercise two pipeline stages in one shell job. This isolated issuer
//! supplies an explicit console authorisation. It is not a login prompt.
use super::*;
use appd::{
    Owner,
    admission::shell::{Event, Listener},
};
use std::{
    os::sumi::process::{ChildExt, CommandExt},
    process::{Command, Stdio},
};
use sumi_abi::{JOB_NEW_APP, JOB_RIGHTS, JobLimits};
use sumi_rt::{SIG_EXITED, handle_duplicate, job_create, job_kill, process_info, wait_one};
struct Guard(OwnedHandle);
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = job_kill(raw(&self.0));
    }
}
pub(super) fn siblings(log: Handle, login: &mut Login, path: &str) -> Check<()> {
    let home = format!("{path}/siblings");
    fs::create_dir(&home).map_err(err)?;
    let exe = format!("{home}/borrowtest");
    fs::write(&exe, fs::read("/boot/bin/borrowtest").map_err(err)?).map_err(err)?;
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).map_err(err)?;
    let root = own(
        ns::open(login.view, &home, sumi_proto::dir::DIRECTORY, until())
            .map_err(err)?
            .0,
    );
    let narrow = own(ns::derive(
        login.view,
        &["/bin"],
        &[("/tmp", Handle(root.into_raw_handle()))],
        quota_create(64).map_err(err)?,
        until(),
    )
    .map_err(err)?);
    let job = Guard(own(job_create(
        login.parent,
        &JobLimits {
            frames: 4000,
            kernel_bytes: 12 << 20,
            processes: 6,
            threads: 16,
            max_priority: 16,
            ..JobLimits::UNLIMITED
        },
        JOB_NEW_APP,
    )
    .map_err(err)?));
    let j = raw(&job.0);
    let dup = || handle_duplicate(j, JOB_RIGHTS).map(own).map_err(err);
    let console = clock_get().max(1);
    let approval = Some((console, login.generation));
    let (local, remote) = channel_create().map_err(err)?;
    let local = own(local);
    let mut child = Command::new("/bin/fude")
        .args(["-c", "/tmp/borrowtest left | /tmp/borrowtest right"])
        .current_dir("/tmp")
        .env_clear()
        .env("HOME", "/tmp")
        .env("PATH", "/bin")
        .session(None)
        .terminal(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .handle("ns", narrow)
        .handle("direct-issuer", own(remote))
        .handle("job", dup()?)
        .job(dup()?)
        .spawn()
        .map_err(err)?;
    let info = process_info(j, u64::from(child.id())).map_err(err)?;
    let owner = Owner {
        uid: info.uid,
        pid: info.pid,
        app: info.app,
    };
    require(login.broker.console_grant(owner, console, None).is_err())?;

    let grant = login
        .broker
        .console_grant(owner, console, approval)
        .map_err(err)?;
    let mut listener = Listener::new(login.view, local, grant).map_err(err)?;
    let deadline = until();
    let mut live = Vec::new();
    while live.len() < 2 {
        match listener.step(&login.broker, deadline).map_err(err)? {
            Event::Pending => (),
            Event::Attached(o)
                if !live.contains(&o) && o.pid != owner.pid && o.app == owner.app =>
            {
                live.push(o)
            }
            other => return Err(format!("sibling startup {other:?}")),
        }
    }
    written(&home, "left-shown", "ok")?;
    written(&home, "right-shown", "ok")?;
    let _ = debug_write(log, "two direct siblings visible");
    loop {
        match listener.step(&login.broker, deadline).map_err(err)? {
            Event::Pending => (),
            Event::Exited(o) if live.contains(&o) => {
                live.retain(|p| *p != o);
                if live.is_empty() {
                    break;
                }
                let _ = debug_write(log, "one direct sibling remains");
            }
            Event::Closed if live.len() == 1 => break,
            other => return Err(format!("sibling retire {other:?}")),
        }
    }
    wait_one(Handle(child.process()), SIG_EXITED, deadline).map_err(err)?;
    require(child.wait().map_err(err)?.success())?;
    written(&home, "left-closed", "ok")?;
    written(&home, "right-closed", "ok")?;
    require(login.broker.lock(true).is_empty())?;
    require(
        login
            .broker
            .console_grant(owner, console, approval)
            .is_err(),
    )?;
    require(login.broker.lock(false).is_empty())?;
    let _ = debug_write(log, "both direct siblings closed");
    Ok(())
}
