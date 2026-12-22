//! Sumi transport for protected reads, export and exclusive actions. The verifier
//! has no filesystem connection. Give it the current account inputs,
//! requested scope and two new channels per request, one for the
//! password and one for the answer.
use super::authority::{Authority, Principal};
use super::inputs::Inputs;
use super::*;
use crate::mount::RescuePoolDisk;
use sumi_accounts::Zeroizing;
use sumi_proto::rescue::{BEGIN_READ, BeginRead, OwnerVerdict, Verdict, VerifyOwner, VerifyRead};
use sumi_rt::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, channel_create, channel_read,
    channel_write, clock_get, deadline_after, handle_close, handle_duplicate, rights, vmo_create,
    vmo_write, wait_one,
};

struct Owned(Handle);

impl Drop for Owned {
    fn drop(&mut self) {
        let _ = handle_close(self.0);
    }
}

/// A different connection for each mounted storage process. Only init
/// has the capability to introduce this peer to the boot verifier.
pub(in crate::rescue) struct Endpoint {
    verifier: Owned,
    mount: u64,
    generation: u64,
}

impl Endpoint {
    pub(in crate::rescue) fn live(&self) -> bool {
        wait_one(self.verifier.0, SIG_READABLE | SIG_PEER_CLOSED, 0) == Err(Error::TimedOut)
    }
}

/// Storage keeps the sole writable handle. Keep track of the prefix
/// to wipe even on failure part way through a field or a failed send.
struct Buffer {
    vmo: Owned,
    used: u64,
}

impl Drop for Buffer {
    fn drop(&mut self) {
        const ZERO: [u8; 8192] = [0; 8192];
        while self.used != 0 {
            let n = self.used.min(ZERO.len() as u64);
            self.used -= n;
            let _ = vmo_write(self.vmo.0, self.used, &ZERO[..n as usize]);
        }
    }
}

impl Buffer {
    fn copy<D: Disk>(mut files: Inputs<'_, D>, request: &Request, sizes: [u64; 4]) -> Option<Self> {
        let total = sizes.into_iter().try_fold(0, u64::checked_add)?;
        if total == 0 || total > sumi_accounts::files::RECORD_BYTES_MAX {
            return None;
        }
        let mut buf = Self {
            vmo: Owned(vmo_create(total).ok()?),
            used: 0,
        };
        let mut scratch = Zeroizing::new(vec![0u8; 8192]);
        for (index, size) in sizes.into_iter().enumerate() {
            let mut offset = 0;
            while offset < size {
                let n = files.read(request.source, index, offset, &mut scratch)?;
                if n == 0 {
                    return None;
                }
                let start = buf.used;
                buf.used += n as u64;
                vmo_write(buf.vmo.0, start, &scratch[..n]).ok()?;
                offset += n as u64;
            }
        }
        Some(buf)
    }
}

/// The public caller can supply a password receiver but never a response
/// channel. Keep the reply receiver local, single-use and handle-free.
fn verify<D: Disk>(
    endpoint: &Endpoint,
    files: Inputs<'_, D>,
    password: Owned,
    req: &Request,
    deadline: u64,
    owner: Option<&str>,
) -> Option<u32> {
    let sizes = files.lengths();
    let buffer = Buffer::copy(files, req, sizes)?;
    let readonly = Owned(handle_duplicate(buffer.vmo.0, rights::READ | rights::TRANSFER).ok()?);
    let (reader, reply) = channel_create().ok()?;
    let (reader, reply) = (Owned(reader), Owned(reply));
    let mut bytes = Zeroizing::new([0u8; 128]);
    // The operator has finished typing. Bound the synchronous wait for
    // verification independently of the much longer interactive timeout.
    let deadline = deadline.min(deadline_after(10_000_000_000));
    let stamp = req.client.stamp;
    let read = VerifyRead {
        pid: stamp.pid,
        app: stamp.app,
        deadline,
        sizes,
    };
    let n = match owner {
        Some(name) => VerifyOwner { read, name }.encode(&mut *bytes),
        None => read.encode(&mut *bytes),
    }
    .ok()?;
    if !endpoint.live() || clock_get() >= deadline {
        return None;
    }
    channel_write(
        endpoint.verifier.0,
        &bytes[..n],
        &[readonly.0, password.0, reply.0],
    )
    .ok()?;
    // The kernel consumes all three handles together on a successful write.
    std::mem::forget((readonly, password, reply));
    let signals = wait_one(reader.0, SIG_READABLE | SIG_PEER_CLOSED, deadline).ok()?;
    if signals & SIG_READABLE == 0 {
        return None;
    }
    let mut info = MsgInfo::default();
    channel_read(reader.0, &mut *bytes, &mut [], &mut info).ok()?;
    let answer = bytes.get(..info.bytes as usize)?;
    let uid = match owner {
        Some(_) => OwnerVerdict::decode(answer).ok()?.uid,
        None => Verdict::decode(answer).ok()?.uid,
    };
    (info.handles == 0 && clock_get() < deadline && endpoint.live()).then_some(uid)
}

impl Served<RescuePoolDisk> {
    pub(crate) fn attach_verifier(&mut self, peer: Handle) {
        let verifier = Owned(peer);
        let Some(mount) = (self.random)()
            .ok()
            .map(|bytes| u64::from_le_bytes(bytes[..8].try_into().unwrap()))
            .filter(|id| *id != 0)
        else {
            return;
        };
        let disk = self.view.clone().into_inner();
        let Ok(current) = disk.inner.lock() else {
            return;
        };
        // The source is configured as fixed media. Its generation alone
        // cannot detect a swap (D17). Recheck the live device, head and
        // installation on each request. Rescan replaces the endpoint.
        self.verifier = Some(Endpoint {
            verifier,
            mount,
            generation: current.generation(),
        });
        self.authority = Authority::connected();
    }

    /// Take ownership of every transferred handle, including on malformed
    /// messages. Refusals disclose neither the account nor the failed test.
    pub(crate) fn password_request(
        &mut self,
        conn: u64,
        header: &Header,
        msg: &[u8],
        handles: &[Handle],
        asker: Asker<'_>,
    ) -> actions::Step<Vec<u8>> {
        use actions::Step::{Answer, Transition};
        let password = match handles {
            [h] => Some(Owned(*h)),
            _ => {
                for &h in handles {
                    drop(Owned(h));
                }
                None
            }
        };
        let response = (|| {
            heap_room().ok()?;
            let endpoint = self.verifier.as_ref()?;
            if !endpoint.live() || header.txid == 0 {
                return None;
            }
            if header.ordinal == BEGIN_READ && handles.is_empty() {
                let (question, _) = self.question(conn, BeginRead::decode(msg).ok()?.request)?;
                self.prompt(conn, asker, question, endpoint.mount, endpoint.generation)?;
                return Some(Answer(status_bytes(header, sumi_proto::OK)));
            }
            let (action, personal) = self.question(conn, msg)?;
            let (request, challenge) = self.resume(conn, asker, action)?;
            let result = self.authenticate(
                request,
                password?,
                personal.as_ref().map(|p| p.name.as_str()),
            );
            let accepted = self.authority.verified(
                clock_get(),
                challenge,
                result.map(|principal| (request, principal)),
            );
            if !accepted {
                return None;
            }
            let mut current = request;
            let endpoint = self.verifier.as_ref()?;
            current.client = self.client(conn, asker.stamp)?;
            current.source = self.source(endpoint.mount, endpoint.generation)?;
            let asker = Asker {
                clock: clock_get(),
                ..asker
            };
            if !endpoint.live() {
                return None;
            }
            if personal.is_some() {
                let answer = self.personal_answer(conn, asker, current, result?, msg)?;
                return Some(Answer(encoded(header, rescue::EXPORT_MAX, |b| {
                    answer.encode(b)
                })));
            }
            if header.ordinal == rescue::ACTION {
                return Some(match self.protected_change(asker, current, result?, msg)? {
                    Answer(reply) => {
                        Answer(encoded(header, rescue::ACTION_MAX, |b| reply.encode(b)))
                    }
                    Transition(change) => Transition(change),
                });
            }
            let read = self.verified_read(conn, asker, current, result).ok()?;
            Some(Answer(answer(header, read)))
        })();
        response.unwrap_or_else(|| {
            self.authority.closed(conn);
            self.proposal.take_if(|p| p.connection() == conn);
            Answer(status_bytes(header, denied()))
        })
    }

    fn authenticate(
        &mut self,
        request: Request,
        password: Owned,
        owner: Option<&str>,
    ) -> Option<Principal> {
        // Check the live disk before copying account bytes. The final
        // dispatch independently checks the live root and record again.
        let endpoint = self.verifier.as_ref()?;
        let source = self.source(endpoint.mount, endpoint.generation)?;
        let record = self.fs.pool().install_record();
        if source != request.source
            || !Pool::open(&mut self.view, Mode::ReadOnly)
                .is_ok_and(|pool| source.matches_pool(&pool) && pool.install_record() == record)
        {
            self.authority.revoke();
            return None;
        }
        let files = Inputs::open(self.fs.pool_mut(), source)?;
        let uid = verify(
            endpoint,
            files,
            password,
            &request,
            self.authority.deadline()?,
            owner,
        )?;
        match owner {
            Some(login) => self.verified_home(login, uid),
            None => Some(Principal::Administrator { uid }),
        }
    }
}
