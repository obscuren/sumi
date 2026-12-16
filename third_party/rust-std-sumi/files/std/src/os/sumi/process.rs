//! Sumi's additions to `std::process`: passing a child extra handles by name, starting it in
//! another job or as another user, and reaching its `ctl` channel and its process handle
//! (consoles spec §11.2, §12.4, §16.4), saying which of its streams are the console's
//! (phase 7.5b spec §5.1), marking a start that gives the child more authority than whoever
//! chose its environment (phase 7.7 spec §4.5), and choosing the child's `session` (phase
//! 7.6).

use crate::os::sumi::handle::{OwnedHandle, RawHandle};
use crate::process;
use crate::sys::{AsInner, AsInnerMut, IntoInner};

/// Sumi's additions to [`process::Command`].
pub impl(self) trait CommandExt {
    /// Runs a frozen static executable from its snapshot on every spawn.
    /// The program name still supplies argv[0] and the log tag. Neither it
    /// nor PATH is looked up, even after a failed spawn. Dynamic executables
    /// need a separately verified loader and are refused here.
    fn frozen_program(&mut self, snapshot: OwnedHandle, len: u64) -> &mut process::Command;

    /// Pairs a frozen dynamic program with its verified Sumi interpreter.
    /// Call after frozen_program. Supply a restricted "sys" handle for each
    /// spawn. This marks the child secure and disables ambient loader lookup.
    fn frozen_interpreter(&mut self, snapshot: OwnedHandle, len: u64) -> &mut process::Command;

    /// Gives the child `handle` under `name` (at most 32 bytes; not a name the command already
    /// gives: `ctl`, `fd:0`–`fd:2` as its `Stdio` say, or the spawn fails with
    /// `InvalidInput`). `ns` is allowed: it replaces the fresh connection to this process's
    /// root that the child gets otherwise (a narrower view, say). The handle leaves with the
    /// next spawn; a later spawn of the same command does not have it.
    fn handle(&mut self, name: &str, handle: OwnedHandle) -> &mut process::Command;

    /// Starts the child in `job` (a job handle with `SPAWN`) instead of the process's own
    /// `job`.
    fn job(&mut self, job: OwnedHandle) -> &mut process::Command;

    /// Starts the child as user `uid`, primary group `gid` and the supplementary `groups` (at
    /// most `MAX_GROUPS`, 16, or the spawn fails with `InvalidInput`), through the identity
    /// authority `authority` (a handle with `SPAWN_AS`, which the caller keeps: only `logind`
    /// and `privd` hold one, invariant A3). Without it the child runs as this process does. A
    /// handle without `SPAWN_AS` fails the spawn with `PermissionDenied`.
    fn identity(
        &mut self,
        authority: RawHandle,
        uid: u32,
        gid: u32,
        groups: &[u32],
    ) -> &mut process::Command;

    /// Marks the child's `fd:i` a terminal for each bit `i` of `marks` (bits past 2 dropped;
    /// phase 7.5b spec §5.1). Without it the child's streams are marked as they are inherited:
    /// one of this process's own that is a terminal here, given on unchanged. A starter that
    /// hands the child a console stream of its own (a shell's launcher) says so here. A child
    /// with a mark and no `tty` (or `tty:job`) given through [`CommandExt::handle`] gets a
    /// connection to this process's terminal's job as `tty`; if the console refuses one, the
    /// child starts unmarked.
    fn terminal(&mut self, marks: u8) -> &mut process::Command;

    /// Marks the child's start (`sumi_proto::startup::FLAG_SECURE`): its environment, working
    /// directory and view come from someone with less authority than the child is started
    /// with, and it must not load code by them. For a broker (`privd`), which must also take
    /// every `LD_*` variable out of the environment and give the child a connection to
    /// `/sys`, opened in its own view, as the handle `sys` (invariant A8): a marked C program
    /// takes the system image through that handle and nothing else, and without one it cannot
    /// load a library at all. Only this command's children are marked: what a marked child
    /// starts is unmarked unless that child says so again. A Rust program ignores the mark.
    fn secure(&mut self) -> &mut process::Command;

    /// Chooses the child's `session` (phase 7.6, invariant P2): the handle of a login
    /// session's job that `ps` lists and describes it from. `Some(handle)`: that one, as it
    /// is; `None`: none (a broker's root program gets none). Without this call the child gets
    /// a duplicate of this process's own `session` with exactly `SESSION_RIGHTS` (list,
    /// describe, hand on; nothing that acts), or none if this process has none. The handle
    /// leaves with the next spawn: a later spawn of the same command gives none. A `session`
    /// given through [`CommandExt::handle`] replaces the default too; both at once fail the
    /// spawn (`InvalidInput`: two handles of one name).
    fn session(&mut self, session: Option<OwnedHandle>) -> &mut process::Command;
}

impl CommandExt for process::Command {
    fn frozen_program(&mut self, snapshot: OwnedHandle, len: u64) -> &mut process::Command {
        self.as_inner_mut().set_frozen_program(snapshot.into_inner(), len);
        self
    }

    fn frozen_interpreter(&mut self, snapshot: OwnedHandle, len: u64) -> &mut process::Command {
        self.as_inner_mut().set_frozen_interpreter(snapshot.into_inner(), len);
        self
    }

    fn handle(&mut self, name: &str, handle: OwnedHandle) -> &mut process::Command {
        self.as_inner_mut().add_handle(name, handle.into_inner());
        self
    }

    fn job(&mut self, job: OwnedHandle) -> &mut process::Command {
        self.as_inner_mut().set_job(job.into_inner());
        self
    }

    fn identity(
        &mut self,
        authority: RawHandle,
        uid: u32,
        gid: u32,
        groups: &[u32],
    ) -> &mut process::Command {
        self.as_inner_mut()
            .set_identity(authority, uid, gid, groups);
        self
    }

    fn terminal(&mut self, marks: u8) -> &mut process::Command {
        self.as_inner_mut().set_terminal(marks);
        self
    }

    fn secure(&mut self) -> &mut process::Command {
        self.as_inner_mut().set_secure();
        self
    }

    fn session(&mut self, session: Option<OwnedHandle>) -> &mut process::Command {
        self.as_inner_mut()
            .set_session(session.map(OwnedHandle::into_inner));
        self
    }
}

/// Sumi's additions to [`process::Child`].
pub impl(self) trait ChildExt {
    /// The starter's end of the child's `ctl` channel: the child's `HandlesInterrupts` comes on
    /// it, and `Interrupt` goes out on it. Borrowed: the `Child` keeps it and closes it when
    /// dropped.
    fn ctl(&self) -> RawHandle;

    /// The child's process handle (with `WAIT` and `MANAGE`), to wait for its end with other
    /// things (`SIG_EXITED` on a port). Borrowed: the `Child` keeps it and closes it when
    /// dropped.
    fn process(&self) -> RawHandle;

    /// Takes the child apart: its process handle and the starter's end of its `ctl`, owned,
    /// to hand on (a channel end cannot be duplicated, so [`ChildExt::ctl`] cannot be given
    /// away). The child runs on; nothing here waits for it any more.
    fn into_handles(self) -> (OwnedHandle, OwnedHandle)
    where
        Self: Sized;
}

impl ChildExt for process::Child {
    fn ctl(&self) -> RawHandle {
        self.as_inner().ctl()
    }

    fn process(&self) -> RawHandle {
        self.as_inner().handle()
    }

    fn into_handles(self) -> (OwnedHandle, OwnedHandle) {
        let (process, ctl) = self.into_inner().into_handles();
        (
            OwnedHandle::from_inner(process),
            OwnedHandle::from_inner(ctl),
        )
    }
}
