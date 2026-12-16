//! Private issuer for a single disposable Cargo boot. Nothing from this
//! channel or the catalogue root is handed to the application.
use super::*;
use sumi_rt::{channel_create, debug_write, ns};

pub(super) struct Run {
    ticket: Ticket,
    log: Handle,
    handled: bool,
}

// Treat developer code as a user installation. The read-only boot archive
// transports the files. A private ramfs directory supports snapshot and
// resource confinement under the same policy as ordinary home applications.
fn stage(path: &std::path::Path) -> std::io::Result<()> {
    use std::{
        fs,
        os::sumi::fs::{DirBuilderExt, PermissionsExt},
        path::PathBuf,
    };
    let mut todo = vec![(PathBuf::from("/boot/applications"), path.to_owned())];
    while let Some((source, dest)) = todo.pop() {
        fs::DirBuilder::new().mode(0o700).create(&dest)?;
        for file in fs::read_dir(source)? {
            let file = file?;
            let out = dest.join(file.file_name());
            if file.file_type()?.is_dir() {
                todo.push((file.path(), out))
            } else {
                fs::write(&out, fs::read(file.path())?)?;
                if dest.file_name().is_some_and(|p| p == "bin")
                    && dest.parent().and_then(|p| p.parent()) == Some(path)
                {
                    fs::set_permissions(&out, fs::Permissions::from_mode(0o755))?;
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn serve(log: Handle, view: Handle, parent: Handle) -> Result<(), String> {
    let until = deadline_after(STARTUP);
    let status = |e| format!("SDK namespace {e:?}");
    drop(own(ns::open_wait(view, "/tmp", 0, until)
        .map_err(status)?
        .0));
    let dir = "/tmp/sdk-applications";
    stage(std::path::Path::new(dir)).map_err(|e| format!("SDK staging {e}"))?;
    let root = own(ns::open(view, dir, sumi_proto::dir::DIRECTORY, until)
        .map_err(status)?
        .0);
    let mut catalogue = Catalogue::default();
    catalogue
        .scan(Origin::Home, raw(&root), until)
        .map_err(|e| format!("SDK catalogue {e:?}"))?;
    let entries: Vec<_> = catalogue.list(Origin::Home).collect();
    let [entry] = entries.as_slice() else {
        return Err("expected one SDK application".into());
    };
    let err = |e| format!("SDK driver {e:?}");
    let (a, b) = channel_create().map_err(err)?;
    let (a, b) = (own(a), own(b));
    channel_write(raw(&a), &[1], &[]).map_err(err)?;
    let (owner, _, _) = read(raw(&b), &mut [0]).map_err(err)?;
    let mut d = Driver::new(raw(&b), raw(&root), view, parent, None, owner, false).map_err(err)?;

    let request = Open {
        serial: 1,
        target: 0,
        directory: &entry.location.directory,
        intent: Intent::Launch,
    };
    let ticket = d
        .submit(request, None, Source::Issuer)
        .map_err(|e| format!("SDK admission {e:?}"))?;
    d.sdk = Some(Run {
        ticket,
        log,
        handled: false,
    });
    d.run().map_err(err)?;
    let _ = debug_write(log, "SDK application exited");
    Ok(())
}

impl Driver {
    pub(super) fn sdk_progress(&mut self) -> Result<bool, Error> {
        let Some(run) = &mut self.sdk else {
            return Ok(false);
        };
        if !run.handled
            && let Some(reply) = self.broker.take(run.ticket.id)
        {
            if reply != Outcome::Replied(Reply::Handled) {
                let _ = sumi_rt::debug_format(run.log, format_args!("SDK launch failed {reply:?}"));
                return Err(Error::Invalid);
            }
            run.handled = true;
            let _ = debug_write(run.log, "SDK launch handled");
        }
        Ok(run.handled && !self.children.contains_key(&run.ticket.instance))
    }
}
