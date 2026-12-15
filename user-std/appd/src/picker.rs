//! The trusted picker runs off the broker loop. The supervisor gives it
//! the user's documents directory and the protected display endpoint.
//! No application can ask it to open arbitrary paths or acquire a parent.
use std::os::sumi::handle::{AsRawHandle, FromRawHandle, OwnedHandle};
use sumi_proto::{
    Header, NOT_FOUND, OK, Status,
    app::consent::{
        PATH, Token,
        picker::{Pick, Purpose, Selection},
    },
    dir::{
        self,
        publish::{LIMIT, Prior, Publish},
    },
    file::StatReply,
    kind,
};
use sumi_rt::{Handle, call, deadline_after, file, ns, random_get};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Invalid,
    Unavailable,
    Refused(Status),
    Changed,
    TooLarge,
    Incomplete,
    Uncertain,
}
type Result<T> = std::result::Result<T, Failure>;
fn own(h: Handle) -> OwnedHandle {
    // SAFETY: private helper called only on a fresh successful open.
    unsafe { OwnedHandle::from_raw_handle(h.0) }
}
fn raw(h: &OwnedHandle) -> Handle {
    Handle(h.as_raw_handle())
}
fn until() -> u64 {
    deadline_after(crate::STARTUP)
}
fn choose(view: Handle, app: &str, first: &str, purpose: Purpose<'_>) -> Result<Selection> {
    let mut random = [0; 16];
    random_get(&mut random).map_err(|_| Failure::Unavailable)?;
    let token = Token {
        session: u64::from_le_bytes(random[..8].try_into().unwrap()).max(1),
        number: u64::from_le_bytes(random[8..].try_into().unwrap()).max(1),
    };
    let mut b = [0; 512];
    let n = Pick {
        token,
        app,
        first,
        purpose,
    }
    .encode(&mut b)
    .map_err(|_| Failure::Invalid)?;
    let (h, k) = ns::open(view, PATH, 0, until()).map_err(Failure::Refused)?;
    let _channel = own(h);
    if k != kind::SERVICE {
        return Err(Failure::Invalid);
    }
    let mut response = [0; 64];
    let info = call(
        h,
        &mut b[..n],
        &[],
        &mut response,
        &mut [],
        deadline_after(121_000_000_000),
    )
    .map_err(|_| Failure::Unavailable)?;
    if info.stamp.pid == 0 {
        return Err(Failure::Invalid);
    }
    Selection::decode(&response[..info.bytes as usize], token).map_err(Failure::Refused)
}
fn open(parent: Handle, name: &str) -> Result<(OwnedHandle, StatReply)> {
    if name.contains('/') || name.is_empty() || matches!(name, "." | "..") {
        return Err(Failure::Invalid);
    }
    let (h, k) = ns::open(parent, name, 0, until()).map_err(Failure::Refused)?;
    let f = own(h);
    if k != kind::FILE {
        return Err(Failure::Invalid);
    }
    let stat = file::stat_full(h, until()).map_err(Failure::Refused)?;
    if stat.file_id == 0 || stat.service_id == 0 || stat.kind != kind::FILE {
        return Err(Failure::Unavailable);
    }
    Ok((f, stat))
}
/// Select from already opened files. The approved connection remains
/// the original object even if the directory entry is later replaced.
pub fn select(
    view: Handle,
    parent: Handle,
    app: &str,
    names: [&str; 2],
) -> Result<Option<OwnedHandle>> {
    let a = open(parent, names[0])?;
    let b = open(parent, names[1])?;
    let (i, (f, before)) = match choose(view, app, names[0], Purpose::Open { second: names[1] })? {
        Selection::Cancel => return Ok(None),
        Selection::First => (0, a),
        Selection::Second => (1, b),
    };
    let (_, after) = open(parent, names[i])?;
    if before != after {
        return Err(Failure::Changed);
    }
    let mut req = dir::Access::ReadOnly.request().map_err(Failure::Refused)?;
    let mut reply = [0; 16];
    let info = call(raw(&f), &mut req, &[], &mut reply, &mut [], until())
        .map_err(|_| Failure::Unavailable)?;
    let h = Header::decode(&reply).map_err(Failure::Refused)?;
    if info.bytes != 16
        || h.status != OK
        || h.flags != 0
        || h.ordinal != dir::CONFINE
        || info.stamp.pid == 0
    {
        return Err(Failure::Unavailable);
    }
    Ok(Some(f))
}
/// Stage all bytes in the trusted process. The transaction is consumed
/// on commit or cancellation. A lost commit reply must never be retried.
pub struct SaveAs {
    parent: OwnedHandle,
    name: String,
    prior: Option<(StatReply, Vec<u8>)>,
    expected: usize,
    bytes: Vec<u8>,
}
impl SaveAs {
    pub fn begin(
        view: Handle,
        parent: OwnedHandle,
        app: &str,
        name: &str,
        expected: usize,
    ) -> Result<Option<Self>> {
        if expected > LIMIT {
            return Err(Failure::TooLarge);
        }
        let prior = match open(raw(&parent), name) {
            Err(Failure::Refused(NOT_FOUND)) => None,
            Err(e) => return Err(e),
            Ok((f, s)) => {
                if s.size > LIMIT as u64 {
                    return Err(Failure::TooLarge);
                }
                let body = file::read_all(raw(&f), LIMIT, until()).map_err(Failure::Refused)?;
                if body.len() as u64 != s.size {
                    return Err(Failure::Changed);
                }
                Some((s, body))
            }
        };
        let purpose = if prior.is_some() {
            Purpose::Replace
        } else {
            Purpose::Create
        };
        if choose(view, app, name, purpose)? != Selection::First {
            return Ok(None);
        }
        Ok(Some(Self {
            parent,
            name: name.into(),
            prior,
            expected,
            bytes: Vec::with_capacity(expected),
        }))
    }
    pub fn write(&mut self, chunk: &[u8]) -> Result<()> {
        if chunk.len() > self.expected - self.bytes.len() {
            return Err(Failure::TooLarge);
        }
        self.bytes.extend_from_slice(chunk);
        Ok(())
    }
    pub fn commit(self) -> Result<()> {
        if self.bytes.len() != self.expected {
            return Err(Failure::Incomplete);
        }
        let prior = self.prior.as_ref().map(|(s, bytes)| Prior {
            service: s.service_id,
            file: s.file_id,
            mtime_ns: s.mtime_ns,
            bytes,
        });
        let q = Publish {
            name: &self.name,
            prior,
            bytes: &self.bytes,
        };
        let mut b = vec![0; sumi_abi::MSG_MAX_BYTES];
        let n = q.encode(&mut b).map_err(Failure::Refused)?;
        let mut reply = [0; 16];
        let info = call(
            raw(&self.parent),
            &mut b[..n],
            &[],
            &mut reply,
            &mut [],
            until(),
        )
        .map_err(|_| Failure::Uncertain)?;
        let h = Header::decode(&reply).map_err(|_| Failure::Uncertain)?;
        if info.bytes != 16
            || h.flags != 0
            || h.ordinal != dir::publish::PUBLISH
            || info.stamp.pid == 0
        {
            return Err(Failure::Uncertain);
        }
        match h.status {
            OK => Ok(()),
            sumi_proto::EXISTS | sumi_proto::BUSY | NOT_FOUND => Err(Failure::Changed),
            sumi_proto::IO => Err(Failure::Uncertain),
            s => Err(Failure::Refused(s)),
        }
    }
}
