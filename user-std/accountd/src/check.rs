//! The recovery-only entry point of accountd (Stages 7B–7C, A1–A3, K9).
//!
//! Init supplies one private connection per rescue mount. Each request
//! brings the four account inputs, a single-use password channel and a
//! separate reply channel. Only the storage service holds the reply peer.
//! Refusal always closes that channel without a message. The console never
//! receives a uid, a hash or a reason for authentication failure.
//!
//! This binary never starts the installed service, opens a path, publishes
//! an account node or receives authority to launch a process as a user.

#[cfg(target_os = "sumi")]
mod recovery;

#[cfg(target_os = "sumi")]
fn main() -> std::process::ExitCode {
    if service::run().is_some() {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

#[cfg(not(target_os = "sumi"))]
fn main() {
    eprintln!("account-check runs on Sumi");
}

#[cfg(any(test, target_os = "sumi"))]
mod input {
    use sumi_accounts::files::RECORD_BYTES_MAX;
    use sumi_accounts::{Record, Zeroize, Zeroizing};
    use sumi_proto::accounts::{VERIFY, Verify};
    use sumi_proto::rescue::{RESCUE_GID, RESCUE_UID, VerifyRead};
    use sumi_proto::{Header, Stamp};

    /// Keep a potentially damaged record private even when a secret
    /// occurs in an unexpected field. Record already clears the hash text.
    pub(super) struct Private(pub Record);

    impl Drop for Private {
        fn drop(&mut self) {
            self.0.passwd.zeroize();
            self.0.group.zeroize();
            self.0.retired.zeroize();
        }
    }

    /// The VMO contains the four adjacent fields in RECORD_FILES order.
    /// Preflight the aggregate size before allocating. A failed read can
    /// have copied a prefix, so every buffer is guarded before the call.
    pub(super) fn record(
        sizes: [u64; 4],
        mut read: impl FnMut(u64, &mut [u8]) -> Option<()>,
    ) -> Option<Private> {
        if sizes.into_iter().try_fold(0, u64::checked_add)? > RECORD_BYTES_MAX {
            return None;
        }
        let mut offset = 0;
        let mut field = |size| {
            let len = usize::try_from(size).ok()?;
            let mut buf = Zeroizing::new(Vec::new());
            buf.try_reserve_exact(len).ok()?;
            buf.resize(len, 0);
            if len != 0 {
                read(offset, &mut buf)?;
            }
            offset += size;
            // Transfer the allocation. On invalid UTF-8 the error owns
            // those same bytes, which it would otherwise drop uncleared.
            match String::from_utf8(std::mem::take(&mut buf)) {
                Ok(s) => Some(Zeroizing::new(s)),
                Err(e) => {
                    e.into_bytes().zeroize();
                    None
                }
            }
        };
        let mut passwd = field(sizes[0])?;
        let mut group = field(sizes[1])?;
        let hashes = field(sizes[2])?;
        let mut retired = field(sizes[3])?;
        Some(Private(Record {
            passwd: std::mem::take(&mut passwd),
            group: std::mem::take(&mut group),
            hashes,
            retired: std::mem::take(&mut retired),
        }))
    }

    /// Match the password sender to the actual storage request. An
    /// account name inside the message cannot supply any of these facts.
    /// The regular Verify decoder permits RPC headers. Here we require
    /// a single event and retain the password in the scrubbed envelope.
    pub(super) fn proof<'a>(
        request: &VerifyRead,
        stamp: Stamp,
        bytes: &'a mut [u8],
    ) -> Option<(Zeroizing<String>, &'a mut [u8])> {
        let expected = Stamp {
            pid: request.pid,
            app: request.app,
            uid: RESCUE_UID,
            gid: RESCUE_GID,
            ..Stamp::default()
        };
        if stamp != expected
            || stamp.pid == 0
            || stamp.app == 0
            || Header::decode(bytes).ok()? != Header::new(VERIFY)
        {
            return None;
        }
        let message = Verify::decode(bytes).ok()?;
        // Verify ends in the password blob. Confirm that relationship
        // before borrowing the same bytes mutably for clearing.
        let start = bytes.len().checked_sub(message.password.len())?;
        if !std::ptr::eq(message.password, &bytes[start..]) {
            return None;
        }
        let name = Zeroizing::new(message.name.to_owned());
        Some((name, &mut bytes[start..]))
    }
}

#[cfg(target_os = "sumi")]
mod service {
    use super::input;
    use super::recovery::{Attempt, Scope, Snapshot, Worker};
    use sumi_accounts::Zeroizing;
    use sumi_proto::rescue::{OwnerVerdict, VERIFY_PORT, Verdict, VerifyOwner, VerifyRead};
    use sumi_rt::{
        Error, HANDLE_KIND_MEMORY, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, WAIT_FOREVER,
        bootstrap, channel_read, channel_write, clock_get, debug_write, handle_close, handle_info,
        lifecycle, port_create, port_wait, rights, vmo_read, wait_async, wait_one,
    };

    const POLICY: &str = include_str!("../../../user/conf/policy.conf");
    const STOP: u64 = 1;
    const INIT: u64 = 2;
    const SIGNALS: u32 = SIG_READABLE | SIG_PEER_CLOSED;

    /// Every successful transfer has exactly one local owner. Dropping
    /// the receiving endpoint also discards oversized queued messages
    /// and releases their handles without importing them into this job.
    struct Owned(Handle);

    impl Drop for Owned {
        fn drop(&mut self) {
            if self.0 != Handle(0) {
                let _ = handle_close(self.0);
            }
        }
    }

    fn receive<const N: usize>(channel: Handle, bytes: &mut [u8]) -> Option<(MsgInfo, [Owned; N])> {
        let mut handles = [Handle(0); N];
        let mut info = MsgInfo::default();
        channel_read(channel, bytes, &mut handles, &mut info).ok()?;
        let owned = handles.map(Owned);
        (info.handles as usize == N).then_some((info, owned))
    }

    /// Only a live, empty channel may carry a pending operation. An
    /// additional password, closed peer, new mount or shutdown invalidates
    /// the request. A wait error is never evidence of liveness.
    fn quiet(h: Handle) -> bool {
        wait_one(h, SIGNALS, 0) == Err(Error::TimedOut)
    }

    /// Read once without waiting for input. A stalled console cannot
    /// monopolize the worker or delay shutdown by withholding a message.
    fn check(
        worker: &mut Worker,
        request: VerifyRead,
        owner: Option<&str>,
        [vmo, password, reply]: [Owned; 3],
        control: [Handle; 3],
    ) -> Option<()> {
        let live = |now| {
            now < request.deadline
                && control.into_iter().all(quiet)
                && quiet(password.0)
                && quiet(reply.0)
        };
        let mut bytes = Zeroizing::new([0u8; 512]);
        let (info, []) = receive(password.0, &mut *bytes)?;
        let (name, secret) =
            input::proof(&request, info.stamp, bytes.get_mut(..info.bytes as usize)?)?;
        let memory = handle_info(vmo.0).ok()?;
        if memory.kind != HANDLE_KIND_MEMORY
            || memory.rights != (rights::READ | rights::TRANSFER)
            || !live(clock_get())
        {
            return None;
        }

        // Storage retains the only writable copy for wiping after this
        // request. Never map it or use any bytes outside the four fields.
        let record = input::record(request.sizes, |offset, buf| {
            vmo_read(vmo.0, offset, buf).ok()
        })?;
        drop(vmo);
        let snapshot = Snapshot::load(&record.0)?;
        drop(record);
        // A private choice never falls back to maintenance policy, even
        // when this person also belongs to the administrator group.
        let scope = match owner {
            Some(login) => snapshot.owner_scope(login),
            None => Scope::System(POLICY),
        };
        let uid = worker.prove_password(
            &snapshot,
            Attempt::new(&name, secret),
            scope,
            clock_get,
            live,
        )?;
        let mut answer = [0; 128];
        let len = match owner {
            Some(_) => OwnerVerdict { uid }.encode(&mut answer),
            None => Verdict { uid }.encode(&mut answer),
        }
        .ok()?;
        if !live(clock_get()) {
            return None;
        }
        channel_write(reply.0, &answer[..len], &[]).ok()
    }

    pub(super) fn run() -> Option<()> {
        let mut boot = bootstrap();
        let init = Owned(boot.take(VERIFY_PORT)?);
        let stop = Owned(lifecycle::take()?);
        let port = Owned(port_create().ok()?);
        let mut worker = Worker::new()?;
        lifecycle::watch(stop.0, port.0, STOP).ok()?;
        wait_async(init.0, SIGNALS, port.0, INIT).ok()?;
        if let Some(log) = boot.take("debug_log").map(Owned) {
            let _ = debug_write(log.0, "recovery password verifier ready");
        }

        // Keep only the rate limiter and preallocated memory through a
        // rescan. A fresh key for every replacement ensures a packet from
        // the previous connection cannot dispatch on the next one.
        let mut key = INIT;
        let mut current: Option<Owned> = None;
        loop {
            let packet = port_wait(port.0, WAIT_FOREVER).ok()?;
            match packet.key {
                STOP => {
                    if lifecycle::on_packet(stop.0, port.0, STOP).is_some() {
                        return Some(());
                    }
                }
                INIT => {
                    drop(current.take());
                    let (_, [new]) = receive(init.0, &mut [])?;
                    key = key.checked_add(1)?;
                    wait_async(new.0, SIGNALS, port.0, key).ok()?;
                    current = Some(new);
                    wait_async(init.0, SIGNALS, port.0, INIT).ok()?;
                }
                k if k == key => {
                    let Some(mount) = current.take() else {
                        continue;
                    };
                    let mut msg = Zeroizing::new([0; 128]);
                    let Some((info, handles)) = receive::<3>(mount.0, &mut *msg) else {
                        // The mount was retired or sent a malformed transfer.
                        // Retain this worker for the next handoff from init.
                        continue;
                    };
                    let body = &msg[..info.bytes as usize];
                    let control = [init.0, stop.0, mount.0];
                    if let Ok(request) = VerifyRead::decode(body) {
                        let _ = check(&mut worker, request, None, handles, control);
                    } else if let Ok(owner) = VerifyOwner::decode(body) {
                        let _ = check(&mut worker, owner.read, Some(owner.name), handles, control);
                    }
                    wait_async(mount.0, SIGNALS, port.0, key).ok()?;
                    current = Some(mount);
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
#[path = "check/tests.rs"]
mod tests;
