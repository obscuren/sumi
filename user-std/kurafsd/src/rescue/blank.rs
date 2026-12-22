//! Installation with no existing pool (K-R1, K-R2, K-R7, D33).
//!
//! A missing GPT is never proof of blankness. An unmounted recovery
//! service may review a pinned, read-only medium and an explicitly
//! identified primary disk. No mounted tree, export worker, account
//! verifier or raw device is delegated to the menu. Hold only the plan
//! while the operator reads it, never a writer or a media connection.

use super::install::{Identity, Medium};
use sumi_abi::Stamp;
use sumi_kurafs::{BlankError, BlankPlan, Disk};
use sumi_proto::kura::rescue::blank::{Ask, Reply, phrase};
use sumi_proto::rescue::{RESCUE_GID, RESCUE_UID};
use sumi_proto::{BAD_MESSAGE, Header, Status, UNAVAILABLE};

const WINDOW_NS: u64 = 120_000_000_000;
const STALE: &str = "The review expired or the disk changed. Start a new review.";
const UNKNOWN: &str =
    "Installation could not be verified. Stop. Restart in recovery and inspect the disk.";
const UNIDENTIFIED: &str =
    "Cannot identify a writable installation target. Start recovery with installation media.";
const NO_MEDIA: &str = "Connect this build's installation disk as the read-only second disk.";

/// The opener is rescued. Only its foreground menu gets the endpoint.
/// Recheck the kernel's stamp on every message, binding the full sender
/// (including process and application) across Review and Apply.
pub(crate) fn console(s: &Stamp) -> bool {
    s.pid != 0
        && s.app != 0
        && s.uid == RESCUE_UID
        && s.gid == RESCUE_GID
        && s.ngroups == 0
        && s.groups.iter().all(|&g| g == 0)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Client {
    conn: u64,
    stamp: Stamp,
}

/// Serial identifies a particular fixed QEMU attachment for this
/// launch. Generation also detects a driver restart. Neither by itself
/// proves that a host hasn't written data since the previous read.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Target {
    serial: u64,
    generation: u64,
    bytes: u64,
}

struct Consent {
    client: Client,
    ticket: [u8; 16],
    target: Target,
    deadline: u64,
}

impl Consent {
    fn accepts(&self, client: Client, ticket: [u8; 16], typed: &str, now: u64) -> bool {
        now < self.deadline
            && self.client == client
            && self.ticket == ticket
            && typed == phrase(self.target.serial)
    }
}

/// Trusted inputs to the projection. Only the resulting plan and
/// medium identity survive the review. The live payload is reopened
/// and verified against the boot pin before a writer can be acquired.
struct Installation<'a> {
    media: Box<Medium>,
    console_conf: &'a [u8],
    wall: u64,
}

struct Review {
    consent: Consent,
    source: Identity,
    plan: BlankPlan,
}

/// At most one proposal for this unmounted service. Applying spends
/// the service even on failure. Only a new start can inspect the result.
#[derive(Default)]
pub(crate) struct Session {
    pending: Option<(Client, Header, Ask)>,
    review: Option<Box<Review>>,
    retired: bool,
}

impl Session {
    /// Only a live, dedicated installer connection can queue a request.
    /// A malformed attempt also invalidates any proposal from its client.
    pub(crate) fn enqueue(
        &mut self,
        conn: u64,
        stamp: Stamp,
        h: Header,
        msg: &[u8],
        handles: usize,
    ) -> Result<(), Status> {
        if self.retired || self.pending.is_some() {
            return Err(UNAVAILABLE);
        }
        let Some(q) = Ask::decode(msg)
            .ok()
            .filter(|_| conn != 0 && h.txid != 0 && handles == 0 && console(&stamp))
        else {
            self.close(conn);
            return Err(BAD_MESSAGE);
        };
        self.pending = Some((Client { conn, stamp }, h, q));
        Ok(())
    }

    pub(crate) fn close(&mut self, conn: u64) {
        if self
            .pending
            .as_ref()
            .is_some_and(|(c, _, _)| c.conn == conn)
        {
            self.pending = None;
        }
        if self
            .review
            .as_ref()
            .is_some_and(|r| r.consent.client.conn == conn)
        {
            self.review = None;
        }
    }

    pub(crate) fn deadline(&self) -> Option<u64> {
        self.review.as_ref().map(|r| r.consent.deadline)
    }

    /// The complete payload and projected image are checked before
    /// displaying a target. Drop both readers when this function returns.
    fn propose(
        &mut self,
        client: Client,
        disk: &mut impl Disk,
        target: Target,
        installation: Installation<'_>,
        mut random: impl FnMut() -> Option<[u8; 16]>,
        clock: impl FnOnce() -> u64,
    ) -> Result<Reply, String> {
        let Installation {
            mut media,
            console_conf,
            wall,
        } = installation;
        let plan = BlankPlan::prepare(
            disk,
            &media.manifest,
            &media.system,
            console_conf,
            wall,
            &mut random,
            |e, off, buf| media.payload.read(e, off, buf),
        )
        .map_err(|e| e.to_string())?;
        let ticket = random().filter(|t| *t != [0; 16]).ok_or(STALE)?;
        let serial = target.serial;
        let text = format!(
            "Primary disk /dev/blk0, ID {serial:016X}, {} bytes.\n\
             Every byte read as zero. No existing partitions or files.\n\
             Installation disk /dev/blk1, pool {}. Build {}.\n\
             Create one Kura partition for Sumi, applications and user files. The initial data and metadata need {} bytes. Leave the boot drive and installation disk unchanged.\n\
             After installation, restart normally to create the first administrator on console 1.\n\
             Confirm within two minutes. Once writing starts you cannot undo it. Interruption can leave an unusable disk. Sumi will not resume automatically.",
            target.bytes,
            crate::rewind_view::uuid(&media.id.pool),
            media.manifest.identity().label,
            plan.required_bytes()
        );
        self.review = Some(Box::new(Review {
            consent: Consent {
                client,
                ticket,
                target,
                deadline: clock().saturating_add(WINDOW_NS),
            },
            source: media.id,
            plan,
        }));
        Ok(Reply::Review {
            ticket,
            serial,
            text,
        })
    }
}

impl Review {
    /// The target is opened exclusively only after checking both the
    /// typed line and the original source again. Wait for the writer to
    /// drop before cold verification. Never turn a lost reply into a retry.
    fn apply<D: Disk>(
        self,
        mut media: Box<Medium>,
        mut open: impl FnMut(bool) -> Option<(D, Target)>,
        live: impl Fn() -> bool,
    ) -> Reply {
        let expected = self.consent.target;
        if media.id != self.source || !live() {
            return Reply::Refused(STALE.into());
        }
        let Some((mut writer, id)) = open(true) else {
            return Reply::Refused(UNIDENTIFIED.into());
        };
        if expected != id {
            return Reply::Refused(STALE.into());
        }
        let receipt = match self.plan.execute(
            &mut writer,
            &media.manifest,
            |e, off, buf| media.payload.read(e, off, buf),
            live,
        ) {
            Ok(done) => done,
            Err(e @ BlankError::Uncertain(_)) => return Reply::Uncertain(e.to_string()),
            Err(e) => return Reply::Refused(e.to_string()),
        };
        drop(writer);
        let Some((reader, id)) = open(false) else {
            return Reply::Uncertain(UNKNOWN.into());
        };
        if id != expected
            || receipt
                .verify(&mut super::ReadOnlyDisk::new(reader), &media.manifest)
                .is_err()
        {
            return Reply::Uncertain(UNKNOWN.into());
        }
        Reply::Verified("Verified. Shut down and start normally without installation media. Create your first administrator on console 1.".into())
    }
}

#[cfg(target_os = "sumi")]
mod guest {
    use super::*;
    use crate::{
        blk::{BlkDisk, Channel},
        export, mount,
    };
    use std::io::Read;
    use sumi_proto::kura::rescue::blank;
    use sumi_rt::{Handle, clock_get, debug_write};

    fn target(write: bool) -> Option<(BlkDisk<Channel>, Target)> {
        let (mut disk, generation) = mount::action_disk(write)?;
        let serial = disk.bind_install_target().ok()?;
        let bytes = disk.size();
        Some((
            disk,
            Target {
                serial,
                generation,
                bytes,
            },
        ))
    }

    fn media(expected: Option<Identity>) -> Result<Box<Medium>, String> {
        let link = export::open_export()(export::INSPECT_FLAGS, export::INSPECT_RETRY_NS)
            .map_err(|_| NO_MEDIA)?;
        let disk = BlkDisk::open(link).map_err(|_| NO_MEDIA)?;
        Medium::read(disk, super::super::install::boot_pin(), None, expected).map_err(String::from)
    }

    impl Session {
        pub(crate) fn dispatch(
            &mut self,
            now: u64,
            connected: impl Fn(u64) -> bool,
            log: Handle,
        ) -> Option<(u64, Vec<u8>)> {
            if self.deadline().is_some_and(|end| now >= end) {
                self.review = None;
            }
            let (client, h, ask) = self.pending.take()?;
            let saved = self.review.take();
            let conn = client.conn;
            if !connected(conn) {
                return None;
            }
            let result = match ask {
                Ask::Cancel => Reply::Refused("Cancelled. No changes made.".into()),
                Ask::Review => self.inspect(client).unwrap_or_else(Reply::Refused),
                Ask::Apply { ticket, typed } => {
                    self.retired = true;
                    let result = (|| {
                        let r = saved
                            .filter(|r| r.consent.accepts(client, ticket, &typed, clock_get()))
                            .ok_or(STALE)?;
                        let deadline = r.consent.deadline;
                        let source = media(Some(r.source))?;
                        Ok(r.apply(source, target, || connected(conn) && clock_get() < deadline))
                    })()
                    .unwrap_or_else(Reply::Refused);
                    let _ = debug_write(
                        log,
                        match result {
                            Reply::Verified(_) => "blank installation: verified",
                            Reply::Uncertain(_) => "blank installation: outcome uncertain",
                            _ => "blank installation: refused before write",
                        },
                    );
                    result
                }
            };
            Some((
                conn,
                super::super::encoded(&h, blank::MAX, |b| result.encode(b)),
            ))
        }

        fn inspect(&mut self, client: Client) -> Result<Reply, String> {
            let (disk, id) = target(false).ok_or(UNIDENTIFIED)?;
            let mut conf = Vec::new();
            std::fs::File::open("/boot/etc/console.conf")
                .and_then(|f| f.take(65537).read_to_end(&mut conf))
                .map_err(|_| "The boot console settings are unavailable.")?;
            self.propose(
                client,
                &mut super::super::ReadOnlyDisk::new(disk),
                id,
                Installation {
                    media: media(None)?,
                    console_conf: &conf,
                    wall: mount::now(),
                },
                || mount::random_id().ok(),
                clock_get,
            )
        }
    }
}

#[cfg(test)]
mod tests;
