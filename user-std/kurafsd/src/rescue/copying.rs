//! Stage 7C. The operator first admits one destination. Only a second
//! confirmation spends a reviewed selection. The destination stays in
//! `Export` until that transfer. The service never hands a raw handle,
//! private home node or reusable permission to the menu.
//!
//! The job id is stable across reboots for resume. The review token is
//! deliberately different. It belongs to one admission, caller and mount.
//! After taking the plan, even a failed worker start consumes that token.

use super::*;
use crate::export::wire::{Admission, Exact};
use std::time::Duration;
use sumi_kurafs::{Guid, InstallRecord, RootId};
use sumi_kurafs_serve::export::{Access, PoolSource, Selection, SourceFault};

mod worker;

type Owner = (u32, Guid);

/// The approval window and the maximum silence between progress polls.
const IDLE_NS: u64 = Duration::from_secs(120).as_nanos() as u64;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Cut {
    device: Guid,
    pool: Guid,
    root: RootId,
    installation: Option<InstallRecord>,
}

impl Cut {
    /// Public export can salvage the readable root even when history
    /// leaves the latest account state uncertain. Owner access cannot.
    fn read<D: Disk>(pool: &Pool<D>, private: bool) -> Option<Self> {
        let (device, root) = if private {
            pool.recovery_head()?
        } else {
            pool.committed_root()?
        };
        Some(Self {
            device,
            root,
            pool: pool.uuid(),
            installation: pool.install_record(),
        })
    }
}

struct Review {
    cut: Cut,
    admission: Admission,
    owner: Option<Owner>,
    login: String,
    path: String,
    dir: FileRef,
    binding: authority::Plan,
    privacy: bool,
    skipped: usize,
}

enum Stage {
    Review(Box<Review>),
    Running(worker::Task),
}

pub(super) struct CopySession {
    pub(super) conn: u64,
    pub(super) deadline: u64,
    stamp: Stamp,
    token: Guid,
    stage: Stage,
}

fn stale() -> ExportAnswer {
    refused(
        ExportRefusal::Stale,
        "This copy is no longer available. Review the disk and files again.",
    )
}

fn digest(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = blake3::Hasher::new_derive_key("org.sumi.kurafs.export.review.v1");
    for part in parts {
        h.update(&(part.len() as u64).to_le_bytes());
        h.update(part);
    }
    *h.finalize().as_bytes()
}

impl<D: Disk + Clone + 'static> Served<D> {
    /// Even a relayed handle cannot move a review to a different process.
    pub(super) fn copy_caller(&self, conn: u64, stamp: &Stamp) -> bool {
        self.conns.get(conn).is_some_and(|c| {
            matches!(c.at, At::Tree(_))
                && c.kind == kind::DIR
                && c.access == dir::Access::ReadOnly
                && c.opener == Some((stamp.pid, stamp.app))
                && c.who == Who::from_stamp(stamp)
        })
    }

    /// The selection challenge expires on a re-admission, even when the
    /// driver reports the same generation for a disk that never moved.
    #[cfg_attr(not(target_os = "sumi"), allow(dead_code))]
    pub(super) fn private_target(&self, conn: u64) -> Option<([u8; 32], u64)> {
        let a = self.export.as_ref()?.admission(conn)?;
        let check = u8::from(a.access == Access::Check);
        Some((
            digest(&[&a.digest, &a.serial.to_le_bytes(), &[check]]),
            a.generation,
        ))
    }

    /// Resolve a private copy only from the server's frozen review. The
    /// owner identity and path never come from the confirmation message.
    #[cfg_attr(not(target_os = "sumi"), allow(dead_code))]
    pub(super) fn private_plan(
        &self,
        conn: u64,
        token: Guid,
        privacy: bool,
    ) -> Option<(&str, u32, Guid, authority::Plan)> {
        let c = self.copy.as_ref()?;
        let Stage::Review(r) = &c.stage else {
            return None;
        };
        let (uid, home) = r.owner?;
        (c.conn == conn
            && token == c.token
            && privacy == r.privacy
            && self.export.as_ref()?.admission(conn)?.serial == r.admission.serial)
            .then_some((r.login.as_str(), uid, home, r.binding))
    }

    pub(super) fn select_public(
        &mut self,
        conn: u64,
        node: Node,
        ask: ExportAsk,
        asker: Asker<'_>,
    ) -> ExportAnswer {
        let Node::In { vol, obj } = node else {
            return refused(ExportRefusal::Source, "Choose a folder inside a volume.");
        };
        let Some(c) = self.conns.get(conn) else {
            return stale();
        };
        if !self.mount.read_only
            || self.copy.is_some()
            || !self
                .export
                .as_mut()
                .is_some_and(|x| x.may_plan(conn).is_ok())
        {
            return stale();
        }
        let selection = match PublicAccess::new(&c.who).select(
            self.fs.pool_mut(),
            View::Live,
            vol,
            obj,
            c.at == At::Tree(node),
        ) {
            Ok(s) if !private_folder(&s) => s,
            Err(SourceFault::SelectionTooLarge) => {
                return refused(
                    ExportRefusal::Source,
                    "This selection is too large. Choose a smaller folder.",
                );
            }
            _ => return refused(ExportRefusal::Source, "Choose a publicly readable folder."),
        };
        self.review_copy(conn, ask, asker, FileRef { vol, obj }, selection, None)
    }

    /// An owner selection reaches this point only after consuming
    /// the password verdict. Public selections come from the open node.
    pub(super) fn review_copy(
        &mut self,
        conn: u64,
        ask: ExportAsk,
        asker: Asker<'_>,
        dir: FileRef,
        selection: Selection,
        owner: Option<Owner>,
    ) -> ExportAnswer {
        let ExportAsk::Select {
            owner: login,
            path,
            target,
            best_effort,
            skip_collisions,
            fresh,
        } = ask
        else {
            return stale();
        };
        let Some(parts) = rescue::target_parts(&target) else {
            return stale();
        };
        if login.is_empty() != owner.is_none()
            || !self.copy_caller(conn, asker.stamp)
            || self.copy.is_some()
        {
            return stale();
        }
        let Some(admission) = self.export.as_ref().and_then(|x| x.admission(conn)) else {
            return stale();
        };
        let Some(cut) = Cut::read(self.fs.pool(), owner.is_some()) else {
            return stale();
        };
        let Some(installed) = cut.installation else {
            return stale();
        };
        let Ok(random) = (self.random)() else {
            return stale();
        };
        let token: Guid = digest(&[
            &random,
            &conn.to_le_bytes(),
            &admission.serial.to_le_bytes(),
            &admission.digest,
            &cut.root.digest,
        ])[..16]
            .try_into()
            .unwrap();
        let skipped = selection.skipped.len();
        let zone = pool_zone(&mut self.fs, &Who::from_stamp(asker.stamp));
        let plan = PlanAsk {
            source: SourceId {
                pool: cut.pool,
                commit: cut.root.commit,
            },
            dir,
            selection,
            target: parts.into_iter().map(String::from).collect(),
            best_effort,
            skip_collisions,
            zone,
            clock_ns: asker.clock,
            wall_ns: asker.wall,
        };
        // Check the held root before a Kura destination open can settle
        // earlier work. Any read error or change invalidates this plan.
        let Ok(mut pool) = Pool::open(self.view.clone(), Mode::ReadOnly) else {
            return stale();
        };
        if Cut::read(&pool, owner.is_some()) != Some(cut) {
            return stale();
        }
        // The configured owner and group for new directories and
        // progress records come from the verified home root. Files
        // retain their own individual groups.
        let account = if let Some((uid, home)) = owner {
            let Ok(root) = pool.stat(dir.vol, sumi_kurafs::ROOT_OBJ) else {
                return stale();
            };
            if root.uid != uid {
                return stale();
            }
            Some((
                sumi_kurafs_serve::export::ExportOwner { uid, gid: root.gid },
                home,
            ))
        } else {
            None
        };
        let mut source = PoolSource {
            pool: &mut pool,
            view: View::Live,
        };
        let exact = Exact {
            source: &mut source,
            root: cut.root,
            installation: installed.install,
            owner: account,
            fresh: (fresh && admission.access == Access::Write).then_some(token),
        };
        let export = self.export.as_mut().unwrap();
        let answer = export.make_plan(conn, plan, Some(exact));
        let ExportAnswer::Planned(plan) = answer else {
            return answer;
        };
        // A dirty disk permits only this comparison. Discard its device
        // now. No token from this response can ever start a writer.
        if admission.access == Access::Check || plan.damaged {
            export.ask_end(conn);
            return ExportAnswer::Review { token, plan };
        }
        let Some(prepared) = export.planned(conn) else {
            return stale();
        };
        let job = &prepared.job;
        let binding = authority::Plan {
            selection: digest(&[&job.id, &cut.root.digest, login.as_bytes(), path.as_bytes()]),
            destination: admission.digest,
            media_generation: admission.generation,
            target: digest(&[target.as_bytes()]),
            options: job.options,
            attempt: token,
        };
        let privacy = owner.is_some() && plan.unprotected;
        // Verification can be long. Charge the operator only for time
        // after the review is ready, using the loop's monotonic clock.
        #[cfg(target_os = "sumi")]
        let now = sumi_rt::clock_get();
        #[cfg(not(target_os = "sumi"))]
        let now = asker.clock;
        self.copy = Some(CopySession {
            conn,
            stamp: *asker.stamp,
            token,
            deadline: now.saturating_add(IDLE_NS),
            stage: Stage::Review(Box::new(Review {
                cut,
                admission,
                owner,
                login,
                path,
                dir,
                binding,
                privacy,
                skipped,
            })),
        });
        ExportAnswer::Review { token, plan }
    }

    /// Consume the review before spawning the worker. Compare the source
    /// again at run time, after the operator has had time to decide.
    pub(super) fn run_export(
        &mut self,
        conn: u64,
        asker: Asker<'_>,
        token: Guid,
        privacy: bool,
        owner: Option<Owner>,
    ) -> ExportAnswer
    where
        D: Send,
    {
        let Some(c) = self.copy.as_ref() else {
            return stale();
        };
        let Stage::Review(r) = &c.stage else {
            return stale();
        };
        if !self.copy_caller(conn, asker.stamp)
            || c.stamp != *asker.stamp
            || c.conn != conn
            || c.token != token
            || r.privacy != privacy
            || r.owner != owner
            || asker.clock >= c.deadline
            || Cut::read(self.fs.pool(), owner.is_some()) != Some(r.cut)
        {
            return stale();
        }
        let Some(x) = self.export.as_mut() else {
            return stale();
        };
        if x.admission(conn)
            .is_none_or(|a| a.serial != r.admission.serial || a.access != Access::Write)
        {
            return stale();
        }
        let Some(plan) = x.take_plan(conn) else {
            return stale();
        };
        let mut c = self.copy.take().unwrap();
        let Stage::Review(review) = c.stage else {
            unreachable!()
        };
        let task = match worker::start(
            self.view.clone(),
            plan,
            review,
            Who::from_stamp(asker.stamp),
        ) {
            Ok(task) => task,
            Err(_) => {
                x.ask_end(conn);
                return refused(ExportRefusal::Stopped, "The copy worker could not start.");
            }
        };
        c.stage = Stage::Running(task);
        self.copy = Some(c);
        self.poll_copy(conn, asker, token, false)
    }

    pub(super) fn poll_copy(
        &mut self,
        conn: u64,
        asker: Asker<'_>,
        token: Guid,
        cancel: bool,
    ) -> ExportAnswer {
        let Some(c) = self.copy.as_mut() else {
            return stale();
        };
        if c.stamp != *asker.stamp
            || c.conn != conn
            || c.token != token
            || asker.clock >= c.deadline
        {
            return stale();
        }
        let Stage::Running(task) = &mut c.stage else {
            return stale();
        };
        c.deadline = asker.clock.saturating_add(IDLE_NS);
        task.poll(cancel)
    }

    /// Joining on close prevents a rescan from reusing a device or
    /// releasing the source while the export is still settling a batch.
    pub(super) fn end_copy(&mut self, conn: u64) -> ExportAnswer {
        self.authority.closed(conn);
        self.copy.take_if(|c| c.conn == conn);
        self.export.as_mut().map_or_else(stale, |x| x.ask_end(conn))
    }
}
