//! The trusted picker runs off the broker loop. The supervisor gives it
//! the user's documents directory and the protected display endpoint.
//! No application can ask it to open arbitrary paths or acquire a parent.
use std::os::sumi::handle::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::atomic::{AtomicBool, Ordering};
use sumi_proto::{
    Header, NOT_FOUND, OK, Status,
    app::consent::{
        PATH, Token,
        picker::{Pick, Purpose, Selection, label},
    },
    dir::{
        self,
        publish::{LIMIT, Prior, Publish},
    },
    file::StatReply,
    kind,
};
use sumi_rt::{Handle, call, deadline_after, file, ns, random_get};

pub use crate::saving::{Taken, free_name};
use crate::saving::{exists, target, within};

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
    choose_until(
        view,
        app,
        first,
        purpose,
        deadline_after(121_000_000_000),
        &AtomicBool::new(false),
    )
}
fn choose_until(
    view: Handle,
    app: &str,
    first: &str,
    purpose: Purpose<'_>,
    deadline: u64,
    cancelled: &AtomicBool,
) -> Result<Selection> {
    if cancelled.load(Ordering::Acquire) || sumi_rt::clock_get() >= deadline {
        return Err(Failure::Unavailable);
    }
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
    // Never resend an unanswered selection. Close the one-shot channel
    // promptly if its application disappears while the form is visible.
    use sumi_rt::{MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, channel_read, channel_write, wait_one};
    sumi_proto::header::set_txid(&mut b[..n], 1).map_err(|_| Failure::Invalid)?;
    channel_write(h, &b[..n], &[]).map_err(|_| Failure::Unavailable)?;
    loop {
        if cancelled.load(Ordering::Acquire) || sumi_rt::clock_get() >= deadline {
            return Err(Failure::Unavailable);
        }
        match wait_one(
            h,
            SIG_READABLE | SIG_PEER_CLOSED,
            deadline.min(deadline_after(250_000_000)),
        ) {
            Ok(_) => break,
            Err(sumi_rt::Error::TimedOut) => continue,
            Err(_) => return Err(Failure::Unavailable),
        }
    }
    let mut info = MsgInfo::default();
    channel_read(h, &mut response, &mut [], &mut info).map_err(|_| Failure::Unavailable)?;
    if info.stamp.pid == 0
        || Header::decode(&response[..info.bytes as usize])
            .map_err(Failure::Refused)?
            .txid
            != 1
    {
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
        Selection::Next => return Err(Failure::Invalid),
    };
    deliver(parent, names[i], f, before).map(Some)
}
fn deliver(parent: Handle, name: &str, f: OwnedHandle, before: StatReply) -> Result<OwnedHandle> {
    let (_, after) = open(parent, name)?;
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
    Ok(f)
}
/// Take one bounded listing. Only names the trusted display can render
/// unambiguously are eligible. Open both visible objects before painting.
/// Next cycles through the same list, including a partial last page.
pub fn browse(view: Handle, parent: Handle, app: &str) -> Result<Option<(OwnedHandle, String)>> {
    browse_until(
        view,
        parent,
        app,
        deadline_after(121_000_000_000),
        &AtomicBool::new(false),
    )
}
/// The absolute deadline covers all pages. Next never renews authority.
/// Returns the chosen file and its name in `parent`.
pub fn browse_until(
    view: Handle,
    parent: Handle,
    app: &str,
    deadline: u64,
    cancelled: &AtomicBool,
) -> Result<Option<(OwnedHandle, String)>> {
    let mut names = Vec::new();
    let mut count = 0usize;
    let mut cursor = 0;
    let mut reply = vec![0; sumi_proto::HEADER_LEN + 10 + dir::READ_DIR_MAX];
    loop {
        let mut req = [0; 32];
        let n = dir::ReadDir { cursor }
            .encode(&mut req)
            .map_err(Failure::Refused)?;
        let info = call(parent, &mut req[..n], &[], &mut reply, &mut [], until())
            .map_err(|_| Failure::Unavailable)?;
        if info.stamp.pid == 0 {
            return Err(Failure::Invalid);
        }
        let page =
            dir::ReadDirReply::decode(&reply[..info.bytes as usize]).map_err(Failure::Refused)?;
        count += page.entries.len();
        if count > 256 {
            return Err(Failure::TooLarge);
        }
        if page.next_cursor != 0 && (page.next_cursor == cursor || page.entries.is_empty()) {
            return Err(Failure::Changed);
        }
        for e in page.entries {
            if e.kind == kind::FILE && label(e.name) && !e.name.starts_with('.') {
                if names.len() == 64 {
                    return Err(Failure::TooLarge);
                }
                names.push(e.name.to_owned());
            }
        }
        if page.next_cursor == 0 {
            break;
        }
        cursor = page.next_cursor;
    }
    if names.is_empty() {
        return Ok(None);
    }
    names.sort_unstable();
    if names.windows(2).any(|p| p[0] == p[1]) {
        return Err(Failure::Changed);
    }
    let count = names.len().div_ceil(2);
    let mut index = 0;
    loop {
        let first = &names[2 * index];
        let second = names.get(2 * index + 1).map(String::as_str);
        let a = open(parent, first)?;
        let b = second.map(|name| open(parent, name)).transpose()?;
        let purpose = Purpose::Page {
            second,
            number: (index + 1) as u8,
            count: count as u8,
        };
        let (name, (f, before)) =
            match choose_until(view, app, first, purpose, deadline, cancelled)? {
                Selection::Cancel => return Ok(None),
                Selection::First => (first.as_str(), a),
                Selection::Second => (second.ok_or(Failure::Invalid)?, b.ok_or(Failure::Invalid)?),
                Selection::Next if count > 1 => {
                    index = (index + 1) % count;
                    continue;
                }
                Selection::Next => return Err(Failure::Invalid),
            };
        let file = deliver(parent, name, f, before)?;
        return Ok(Some((file, name.to_owned())));
    }
}
/// Whether something in the folder has the name. It is only opened, never read.
fn look(parent: Handle, name: &str, deadline: u64, cancelled: &AtomicBool) -> Result<bool> {
    if cancelled.load(Ordering::Acquire) {
        return Err(Failure::Unavailable);
    }
    let opened = match ns::open(parent, name, 0, until().min(deadline)) {
        Ok((h, _)) => {
            drop(own(h));
            Ok(())
        }
        Err(e) => Err(e),
    };
    exists(opened).map_err(Failure::Refused)
}
/// The file that the new one would replace, and what is in it.
fn prior(parent: Handle, name: &str) -> Result<Option<(StatReply, Vec<u8>)>> {
    let (f, s) = match open(parent, name) {
        Err(Failure::Refused(NOT_FOUND)) => return Ok(None),
        r => r?,
    };
    if s.size > LIMIT as u64 {
        return Err(Failure::TooLarge);
    }
    let body = file::read_all(raw(&f), LIMIT, until()).map_err(Failure::Refused)?;
    if body.len() as u64 != s.size {
        return Err(Failure::Changed);
    }
    Ok(Some((s, body)))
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
        Self::begin_until(
            view,
            parent,
            app,
            name,
            Taken::Replace,
            expected,
            deadline_after(121_000_000_000),
            &AtomicBool::new(false),
        )
    }
    /// The box shows the name that the file will have. If something gets that name while the box is
    /// up, the volume refuses the file, and no other name is tried: the person agreed to this one.
    #[allow(clippy::too_many_arguments)]
    pub fn begin_until(
        view: Handle,
        parent: OwnedHandle,
        app: &str,
        name: &str,
        taken: Taken,
        expected: usize,
        deadline: u64,
        cancelled: &AtomicBool,
    ) -> Result<Option<Self>> {
        // Validate before probing whether the destination exists.
        if !label(name) || name.starts_with('.') {
            return Err(Failure::Invalid);
        }
        if expected > LIMIT {
            return Err(Failure::TooLarge);
        }
        let folder = raw(&parent);
        let Some((name, prior)) = target(
            name,
            taken,
            |name| prior(folder, name),
            within(
                deadline,
                sumi_rt::clock_get,
                || Failure::Unavailable,
                |name, end| look(folder, name, end, cancelled),
            ),
        )?
        else {
            return Err(Failure::Refused(sumi_proto::EXISTS));
        };
        let purpose = if prior.is_some() {
            Purpose::Replace
        } else {
            Purpose::Create
        };
        if choose_until(view, app, &name, purpose, deadline, cancelled)? != Selection::First {
            return Ok(None);
        }
        Ok(Some(Self {
            parent,
            name,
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
        let mut staged = self.stage(until(), &AtomicBool::new(false))?;
        send(
            raw(&staged.parent),
            &mut staged.message,
            staged.ordinal,
            until(),
        )
    }
    /// Send only non-publishing parts. Dropping the directory connection
    /// abandons the assembly, including on cancellation or failed validation.
    pub fn stage(self, deadline: u64, cancelled: &AtomicBool) -> Result<Staged> {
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
        use dir::publish::{CHUNK, MAX_REQUEST, Part, STAGE};
        let mut b = vec![0; MAX_REQUEST];
        let n = q.encode(&mut b).map_err(Failure::Refused)?;
        if n <= sumi_abi::MSG_MAX_BYTES {
            b.truncate(n);
            return Ok(Staged {
                parent: self.parent,
                message: b,
                ordinal: dir::publish::PUBLISH,
            });
        }
        let mut random = [0; 8];
        random_get(&mut random).map_err(|_| Failure::Unavailable)?;
        let token = u64::from_le_bytes(random).max(1);
        let mut msg = vec![0; sumi_abi::MSG_MAX_BYTES];
        for (i, data) in b[..n].chunks(CHUNK).enumerate() {
            let size = Part {
                token,
                offset: (i * CHUNK) as u32,
                total: n as u32,
                data,
            }
            .encode(&mut msg)
            .map_err(Failure::Refused)?;
            if cancelled.load(Ordering::Acquire) || sumi_rt::clock_get() >= deadline {
                return Err(Failure::Unavailable);
            }
            if i * CHUNK + data.len() == n {
                msg.truncate(size);
                return Ok(Staged {
                    parent: self.parent,
                    message: msg,
                    ordinal: STAGE,
                });
            }
            send(
                raw(&self.parent),
                &mut msg[..size],
                STAGE,
                until().min(deadline),
            )?;
        }
        Err(Failure::Incomplete)
    }
}

/// Exactly one request remains, either PUBLISH or the final STAGE part.
pub struct Staged {
    parent: OwnedHandle,
    message: Vec<u8>,
    ordinal: u32,
}
impl Staged {
    /// Consume the one-shot transaction on the broker thread immediately
    /// after revalidating its owner. No filesystem wait on this path.
    pub fn submit(mut self) -> Result<Publication> {
        // A dedicated connection with no outstanding requests.
        sumi_proto::header::set_txid(&mut self.message, 1).map_err(Failure::Refused)?;
        sumi_rt::channel_write(raw(&self.parent), &self.message, &[])
            .map_err(|_| Failure::Unavailable)?;
        Ok(Publication {
            parent: self.parent,
            ordinal: self.ordinal,
        })
    }
}
pub struct Publication {
    parent: OwnedHandle,
    ordinal: u32,
}
impl Publication {
    /// False means the reply has not arrived yet. Never send a second request.
    pub fn poll(&self) -> Result<bool> {
        let mut reply = [0; 16];
        let mut info = sumi_rt::MsgInfo::default();
        match sumi_rt::channel_read(raw(&self.parent), &mut reply, &mut [], &mut info) {
            Err(sumi_rt::Error::ShouldWait) => return Ok(false),
            Err(_) => return Err(Failure::Uncertain),
            Ok(()) => (),
        }
        if Header::decode(&reply).map_err(|_| Failure::Uncertain)?.txid != 1 {
            return Err(Failure::Uncertain);
        }
        check(reply, info, self.ordinal)?;
        Ok(true)
    }
}
fn send(parent: Handle, msg: &mut [u8], ordinal: u32, deadline: u64) -> Result<()> {
    let mut reply = [0; 16];
    let info =
        call(parent, msg, &[], &mut reply, &mut [], deadline).map_err(|_| Failure::Uncertain)?;
    check(reply, info, ordinal)
}
fn check(reply: [u8; 16], info: sumi_rt::MsgInfo, ordinal: u32) -> Result<()> {
    let h = Header::decode(&reply).map_err(|_| Failure::Uncertain)?;
    if info.bytes != 16 || h.flags != 0 || h.ordinal != ordinal || info.stamp.pid == 0 {
        return Err(Failure::Uncertain);
    }
    match h.status {
        OK => Ok(()),
        sumi_proto::EXISTS | sumi_proto::BUSY | NOT_FOUND => Err(Failure::Changed),
        sumi_proto::IO => Err(Failure::Uncertain),
        s => Err(Failure::Refused(s)),
    }
}
