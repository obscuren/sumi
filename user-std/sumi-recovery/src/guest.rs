//! Sumi namespace and message transport. No privilege service.
use super::*;
use sumi_proto::{OK, UNAVAILABLE, dir, header::Header};
use sumi_rt::{Handle, call, deadline_after, handle_close, ns};
pub struct Connection {
    pub(crate) handle: Handle,
    pub anchor: String,
    pub absolute: String,
}
impl Drop for Connection {
    fn drop(&mut self) {
        let _ = handle_close(self.handle);
    }
}
impl Connection {
    pub fn send(&self, msg: &mut [u8]) -> Result<Vec<u8>> {
        let mut b = vec![0; WIRE];
        let info = call(
            self.handle,
            msg,
            &[],
            &mut b,
            &mut [],
            deadline_after(30_000_000_000),
        )
        .map_err(|_| UNAVAILABLE)?;
        if info.handles != 0 || info.bytes as usize > b.len() {
            return Err(BAD_MESSAGE);
        }
        b.truncate(info.bytes as usize);
        let req = Header::decode(msg)?;
        let h = Header::decode(&b)?;
        if h.ordinal != req.ordinal || h.txid != req.txid || h.flags != 0 {
            return Err(BAD_MESSAGE);
        }
        if h.status != OK {
            return Err(h.status);
        }
        Ok(b)
    }
}
impl Transport for Connection {
    fn exchange(&mut self, q: &Browse) -> Result<Found> {
        let mut buf = vec![0; WIRE];
        let n = q.encode(&mut buf)?;
        Found::decode(&self.send(&mut buf[..n])?)
    }
}
pub fn connect(path: &str) -> Result<Recovery<Connection>> {
    let dir = std::env::current_dir().map_err(|_| UNAVAILABLE)?;
    let absolute = sumi_proto::path::join_normalised(dir.to_str().ok_or(BAD_MESSAGE)?, path)?;
    relative(absolute.strip_prefix('/').ok_or(BAD_MESSAGE)?)?;
    let view = ns::root().ok_or(UNAVAILABLE)?;
    let res = (|| {
        let mut probe = absolute.as_str();
        while let Some((parent, _)) = probe.rsplit_once('/') {
            if parent.is_empty() {
                break;
            }
            match ns::open(view, parent, dir::DIRECTORY, deadline_after(5_000_000_000)) {
                Ok((handle, _)) => {
                    let conn = Connection {
                        handle,
                        anchor: parent.into(),
                        absolute: absolute.clone(),
                    };
                    return Ok(Recovery::new(
                        Source::new(&absolute[parent.len() + 1..])?,
                        conn,
                    ));
                }
                Err(NOT_FOUND) => probe = parent,
                Err(e) => return Err(e),
            }
        }
        Err(NOT_FOUND)
    })();
    let _ = handle_close(view);
    res
}

use sumi_proto::kura::recovery::{
    APPLY, AS_COPY, LINK, LOSSES, OVERWRITE, PARENTS, PLAN, RESULT, Report, Transaction, UNCHANGED,
};
/// Keep every paired channel live until the one-shot decision is made.
pub struct Prepared {
    pub report: Report,
    request: Transaction,
    _destination: Option<Recovery<Connection>>,
    _home: Option<Connection>,
}
impl Connection {
    fn request(&self, q: &Transaction) -> Result<Report> {
        let mut buf = vec![0; WIRE];
        let n = q.encode(&mut buf)?;
        Report::decode(&self.send(&mut buf[..n])?)
    }
    fn link(&self) -> Result<Id> {
        Ok(self
            .request(&Transaction {
                action: LINK,
                ..Default::default()
            })?
            .op)
    }
    fn home() -> Result<Self> {
        let view = ns::root().ok_or(UNAVAILABLE)?;
        let r = ns::open(view, "/home", dir::DIRECTORY, deadline_after(5_000_000_000));
        let _ = handle_close(view);
        Ok(Self {
            handle: r?.0,
            anchor: "/home".into(),
            absolute: "/home".into(),
        })
    }
}
impl Recovery<Connection> {
    pub fn plan(
        &self,
        child: &str,
        mode: u8,
        to: Option<&str>,
        overwrite: bool,
    ) -> Result<Prepared> {
        self.plan_files(child, mode, to, overwrite, &[])
    }
    pub fn plan_files(
        &self,
        child: &str,
        mode: u8,
        to: Option<&str>,
        overwrite: bool,
        use_saved: &[String],
    ) -> Result<Prepared> {
        let selected = self.selected.as_ref().ok_or(NOT_FOUND)?;
        let mut request = Transaction {
            action: PLAN,
            path: self.source.path().into(),
            child: child.into(),
            id: selected.id,
            mode,
            use_saved: use_saved.to_vec(),
            flags: if overwrite { OVERWRITE } else { 0 },
            ..Default::default()
        };
        let destination = to.map(connect).transpose()?;
        if let Some(target) = &destination {
            request.to = target.source.path().into();
            // An alternate target must have an existing parent.
            if request.to.contains('/') {
                return Err(NOT_FOUND);
            }
            request.destination = target.transport.link()?;
        }
        let home = if mode == AS_COPY {
            None
        } else {
            Connection::home().ok()
        };
        if let Some(h) = &home {
            request.home = h.link()?
        }
        let report = self.transport.request(&request)?;
        Ok(Prepared {
            request,
            report,
            _destination: destination,
            _home: home,
        })
    }
    pub fn commit(&self, mut plan: Prepared, parents: bool, losses: bool) -> Result<Report> {
        if plan.report.phase == UNCHANGED {
            return Ok(plan.report);
        }
        let q = &mut plan.request;
        q.action = APPLY;
        q.op = plan.report.op;
        q.digest = plan.report.digest;
        if parents {
            q.flags |= PARENTS
        }
        if losses {
            q.flags |= LOSSES
        }
        let r = self.transport.request(q)?;
        if r.op != q.op
            || r.digest != q.digest
            || r.phase != q.mode
            || r.destination != plan.report.destination
            || r.undo != plan.report.undo
        {
            return Err(BAD_MESSAGE);
        }
        Ok(r)
    }
    pub fn result(&self, op: Id) -> Result<Report> {
        let r = self.transport.request(&Transaction {
            action: RESULT,
            path: self.source.path().into(),
            op,
            ..Default::default()
        })?;
        if r.op != op || r.phase == 0 {
            return Err(BAD_MESSAGE);
        }
        Ok(r)
    }
}

/// The server digest covers the complete saved and live inventories and
/// destination bindings. Bracket every client-side walk with the same plan.
/// A changed plan requires a new review, even when counts stayed equal.
pub struct Review {
    pub prepared: Prepared,
    pub effects: Vec<Effect>,
    pub choices: Vec<String>,
    pub overwrite: bool,
    pub mode: u8,
    pub child: String,
}
impl Review {
    pub fn relative<'a>(&self, e: &'a Effect) -> &'a str {
        e.path
            .strip_prefix(&self.child)
            .unwrap_or(&e.path)
            .trim_start_matches('/')
    }
    pub fn action(&self, e: &Effect) -> &'static str {
        if self.mode == AS_COPY {
            return "copy";
        }
        if self.prepared.report.phase == UNCHANGED {
            return "keep";
        }
        if self.mode == EXACT {
            return match (e.saved, e.current) {
                (None, _) => "remove",
                (_, None) => "restore",
                _ => "replace",
            };
        }
        if e.content_changed
            && (self.overwrite || self.choices.iter().any(|s| s == self.relative(e)))
        {
            return "overwrite";
        }
        e.action(true)
    }
}
impl Recovery<Connection> {
    pub fn review(
        &mut self,
        child: &str,
        mode: u8,
        to: Option<&str>,
        overwrite: bool,
        choices: Vec<String>,
    ) -> Result<Review> {
        self.review_with(child, mode, to, overwrite, choices, || Ok(()))
    }
    pub fn review_with(
        &mut self,
        child: &str,
        mode: u8,
        to: Option<&str>,
        overwrite: bool,
        choices: Vec<String>,
        mut checkpoint: impl FnMut() -> Result<()>,
    ) -> Result<Review> {
        let first = self.plan_files(child, mode, to, overwrite, &choices)?;
        let digest = first.report.digest;
        let mut prepared = first;
        let mut effects = vec![];
        if mode != AS_COPY {
            drop(prepared);
            let saved = self.stat(child, false)?;
            let current = self.stat(child, true)?;
            let mut walk = Walk::new(child, saved, current);
            while walk.advance(self)? {
                checkpoint()?;
            }
            effects = walk.effects;
            prepared = self.plan_files(child, mode, to, overwrite, &choices)?;
            if digest != prepared.report.digest {
                return Err(BUSY);
            }
            let r = &prepared.report;
            if r.phase != UNCHANGED {
                let lost = effects
                    .iter()
                    .filter(|e| {
                        if mode == EXACT {
                            e.current.is_some()
                        } else {
                            e.content_changed
                                && (overwrite || choices.iter().any(|p| below(child, p) == e.path))
                        }
                    })
                    .count();
                if lost != r.removed as usize {
                    return Err(BUSY);
                }
            }
        }
        Ok(Review {
            prepared,
            effects,
            choices,
            overwrite,
            child: child.into(),
            mode,
        })
    }
}
