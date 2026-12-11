//! Process system calls: `spawn`, `process_status`, `process_kill`, `process_read_memory`,
//! `debug_open_process`, and the caller's own thread state: `set_fs_base`. (Thread system
//! calls are in `thread`.)

use alloc::sync::Arc;
#[cfg(feature = "ktest")]
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use sumi_abi::{
    DEBUG_PROCESS_RIGHTS, Error, Handle, MSG_MAX_BYTES, PROCESS_RIGHTS, ProcessStatus,
    SPAWN_CMDLINE_MAX, SPAWN_MAX_HANDLES, SPAWN_NAME_MAX, SPAWN_NAMES_MAX, STATUS_EXITED,
    STATUS_KILLED, STATUS_RUNNING, SpawnArgs, SpawnIdentity, rights,
};
use sumi_elf::USER_TOP;

use super::{handle_arg, job, lookup};
use crate::klog::kwarn;
use crate::object::Object;
use crate::object::handle::HandleTable;
use crate::object::memory::MemoryObject;
use crate::object::wait;
use crate::sched::{self, ExitStatus};
use crate::sync::IrqSpinGuard;
use crate::user::identity::Identity;
use crate::user::loader::{ElfSource, Image};
use crate::user::process::{self, Process, names_match};
use crate::user::usercopy::{
    check_user_bounds, check_user_readable, check_user_writable, copy_from_user, copy_to_user,
    fill_user, read_translated,
};

/// The process `h` names, if `h` holds `required`.
fn process_object(table: &HandleTable, h: Handle, required: u32) -> Result<Arc<Process>, Error> {
    lookup(table, h, required, |object| match object {
        Object::Process(process) => Some(process),
        _ => None,
    })
}

/// Checks the handles `list` names in `table` for moving to a new process: each must exist
/// (`BadHandle`), hold `TRANSFER` (`AccessDenied`) and be listed once (`Invalid`), checked
/// handle by handle in order.
fn check_listed(table: &HandleTable, list: &[Handle]) -> Result<(), Error> {
    for (i, &h) in list.iter().enumerate() {
        // A clone; the table keeps the object, so dropping it here tears nothing down.
        table.get(h, rights::TRANSFER)?;
        if list[..i].contains(&h) {
            return Err(Error::Invalid);
        }
    }
    Ok(())
}

/// The memory object `h` names as a file to load a program from, which needs `READ`, and the
/// handle's rights: [`handed_over_as_code`] reads `EXECUTE` in them, once the child's name is
/// known, and the loader may map the file's pages into the program in place of a copy only
/// if they also hold `MAP` (`loader`, invariant M6). The errors are [`lookup`]'s.
fn image_object(table: &HandleTable, h: Handle) -> Result<(Arc<MemoryObject>, u32), Error> {
    // A clone; if it is dropped here (wrong type), the table still holds the object.
    let (object, have) = table.get(h, 0)?;
    let Object::Memory(vmo) = object else {
        return Err(Error::WrongType);
    };
    if have & rights::READ == 0 {
        return Err(Error::AccessDenied);
    }
    Ok((vmo, have))
}

/// What `spawn` says when a program's file (`what` is `"file"`) or its run-time linker's
/// (`"run-time linker"`) was handed in through a handle without `EXECUTE`.
fn not_code(name: &str, what: &str) -> Error {
    kwarn!(
        tag: "user",
        "{name}: its {what} was not handed over as code (the handle has no EXECUTE)"
    );
    Error::AccessDenied
}

/// Whether the handles of the program's file (`elf`) and of its run-time linker's
/// (`interp`, if one was handed in) both hold `EXECUTE`, which only a handle to an object
/// nobody can write again has: the system image, a slice, an object frozen through the code
/// authority (invariants M6, M15). Else `AccessDenied`, the program's file first, logged with
/// the child's `name` (one line per refused call, as `spawn`'s other logged refusals).
fn handed_over_as_code(name: &str, elf: u32, interp: Option<u32>) -> Result<(), Error> {
    if elf & rights::EXECUTE == 0 {
        return Err(not_code(name, "file"));
    }
    if interp.is_some_and(|have| have & rights::EXECUTE == 0) {
        return Err(not_code(name, "run-time linker"));
    }
    Ok(())
}

/// Whether the loader may map a file's pages into the program in place of a copy, by the
/// rights of the handle it was handed in through: only with `EXECUTE` and `MAP`.
fn may_share(have: u32) -> bool {
    let share = rights::EXECUTE | rights::MAP;
    have & share == share
}

/// `spawn(args)`: starts a process from an ELF image in a memory object, moving the listed
/// handles into its bootstrap message (see `sumi_abi::SYS_SPAWN` for the rules and the order
/// of the checks). Returns the new pid and writes the process handle to `args.out_process`.
///
/// Everything that can fail is done first, with the caller's table untouched: the arguments
/// are copied in and checked, and the child is made with everything charged
/// ([`process::prepare_linked`]), its image, and its run-time linker's if its file names one
/// and `args.interp_vmo` gives one, read from their memory objects as they load (never
/// copied whole into the kernel heap; mapped in place where a handle allows it: `loader`).
/// The start-up bytes (up to 64 KiB, so
/// never through a kernel stack) are copied from user memory straight into the bootstrap
/// message's tail, which `prepare` allocated; a `Fault` there (the range was checked early,
/// but another thread may have unmapped it since) drops the child unstarted, which releases
/// every charge. Then, under the caller's table lock,
/// the process handle goes in and its value is written to `args.out_process`: the commit
/// point (see `usercopy`). If that write faults (another thread unmapped the page since the
/// early check), the handle comes out again under the same lock and the child, which never
/// ran, is dropped: `Fault`, with nothing changed. Otherwise the listed handles come out and
/// the child starts; nothing can fail after that.
pub(super) fn spawn(args: u64) -> Result<u64, Error> {
    let caller = sched::current_process().ok_or(Error::Fault)?;
    let mut image = [0u8; size_of::<SpawnArgs>()];
    copy_from_user(&mut image, args)?;
    let args = SpawnArgs::from_bytes(&image);
    let (job, (elf_vmo, elf_rights), interp) = {
        let table = caller.handles.lock();
        let job = job::job(&table, Handle(args.job), rights::SPAWN)?;
        let elf = image_object(&table, Handle(args.elf_vmo))?;
        let interp = match args.interp_vmo {
            0 => None,
            h => Some(image_object(&table, Handle(h))?),
        };
        (job, elf, interp)
    };
    let (nhandles, names_len, name_len, startup_len, cmdline_len) = (
        args.nhandles as usize,
        args.names_len as usize,
        args.name_len as usize,
        args.startup_len as usize,
        args.cmdline_len as usize,
    );
    // The names and the start-up bytes share one message.
    if nhandles > SPAWN_MAX_HANDLES
        || names_len > SPAWN_NAMES_MAX
        || name_len > SPAWN_NAME_MAX
        || cmdline_len > SPAWN_CMDLINE_MAX
        || names_len + startup_len > MSG_MAX_BYTES
    {
        return Err(Error::Invalid);
    }
    let identity = if args.identity.is_null() {
        caller.identity
    } else {
        spawn_identity(&caller, args.identity as u64)?
    };
    let mut raw = [0u8; 8 * SPAWN_MAX_HANDLES];
    copy_from_user(&mut raw[..8 * nhandles], args.handles as u64)?;
    let mut list = [Handle(0); SPAWN_MAX_HANDLES];
    for (h, value) in list.iter_mut().zip(raw.as_chunks::<8>().0) {
        *h = Handle(u64::from_ne_bytes(*value));
    }
    let list = &list[..nhandles];
    let mut names = [0u8; SPAWN_NAMES_MAX];
    let names = &mut names[..names_len];
    copy_from_user(names, args.names as u64)?;
    let mut name = [0u8; SPAWN_NAME_MAX];
    let name = &mut name[..name_len];
    copy_from_user(name, args.name as u64)?;
    let mut cmdline = [0u8; SPAWN_CMDLINE_MAX];
    let cmdline = &mut cmdline[..cmdline_len];
    copy_from_user(cmdline, args.cmdline as u64)?;
    let out = args.out_process as u64;
    let startup = args.startup as u64;
    // Early, so a bad pointer costs no child; the write at the commit point, and the copy of
    // the start-up bytes, cope if a page goes meanwhile. That write is made under the table's
    // lock, where it cannot fill a page that is filled when touched: so `out`'s pages are
    // filled here (`NoMemory` if the job has no room for them), which checks them too.
    fill_user(out, 8, true)?;
    check_user_readable(&caller.space(), startup, startup_len as u64)?;
    let name = core::str::from_utf8(name).map_err(|_| Error::Invalid)?;
    // It tags the child's log lines: no control or bidi character (invariant B10).
    if !sumi_abi::process_name_ok(name) {
        return Err(Error::Invalid);
    }
    // The starter's word, shown to whoever lists the child (`process_info`): the same rule,
    // so it can be printed as it is (invariant J14).
    let cmdline = core::str::from_utf8(cmdline).map_err(|_| Error::Invalid)?;
    if !sumi_abi::process_name_ok(cmdline) {
        return Err(Error::Invalid);
    }
    if !names_match(names, nhandles) {
        return Err(Error::Invalid);
    }
    check_listed(&caller.handles.lock(), list)?;
    // Device memory the kernel never reads: refused before anything is charged, as when the
    // image was copied out first (final review item 11, Task 3b M1).
    if elf_vmo.is_physical() || interp.as_ref().is_some_and(|(vmo, _)| vmo.is_physical()) {
        return Err(Error::Invalid);
    }
    // Only code runs (invariant M6): checked last of the arguments, before anything is
    // charged, so that the refusal is logged with a name that passed its checks.
    handed_over_as_code(name, elf_rights, interp.as_ref().map(|&(_, have)| have))?;

    let prepared = {
        let elf = Image {
            object: &elf_vmo,
            share: may_share(elf_rights),
        };
        let interp = interp.as_ref().map(|(object, have)| Image {
            object,
            share: may_share(*have),
        });
        process::prepare_linked(
            &job,
            &elf,
            interp.as_ref().map(|image| image as &dyn ElfSource),
            name,
            cmdline,
            identity,
            nhandles,
            names,
            startup_len,
        )
    };
    // No lock is held: if the caller closed its handles meanwhile, these may be the objects'
    // last references (but for the mappings of the segments the child shares, which hold
    // them as long as it lives).
    drop((elf_vmo, interp));
    let mut prepared = prepared?;
    // Unread: they are the spawner's, for the child (consoles spec §11.2). No lock is held, and
    // a fault drops the unstarted child, which releases everything it was charged.
    copy_from_user(prepared.startup_mut(), startup)?;

    let child = Object::Process(prepared.process().clone());
    let mut table = caller.handles.lock();
    // Under the lock nothing else changes the table, but check again rather than rely on it.
    // Then the commit check: no process starts in a killed job (ruling R22).
    let handle = check_listed(&table, list)
        .and_then(|()| prepared.check_job().map_err(Error::from))
        .and_then(|()| table.insert(child, PROCESS_RIGHTS));
    let handle = match handle {
        Ok(handle) => handle,
        Err(e) => {
            drop(table);
            // Unstarted, the child releases everything it was charged.
            drop(prepared);
            return Err(e);
        }
    };
    if let Err(e) = copy_to_user(out, &handle.0.to_ne_bytes()) {
        // `prepared` holds the process, so this is not its last reference.
        let removed = table.remove(handle);
        drop(table);
        drop(removed);
        // Never started, the child releases everything it was charged (with interrupts on,
        // as its teardown needs).
        drop(prepared);
        return Err(e);
    }
    let moved = move_out(caller.pid, table, list);
    let (pid, _) = prepared.start(moved.into_iter().flatten());
    Ok(pid)
}

/// The handles `list` names (checked) leave `table`, the locked table of process `pid`, for a
/// new process; returns them, in order. The lock is released here. Then, with no lock held,
/// the observations made through them are cancelled and the threads waiting through them
/// woken, handle by handle (`wait::handle_left`): cancelling them all under the table's lock
/// would keep interrupts off for up to 64 walks of observer lists.
pub(crate) fn move_out(
    pid: u64,
    mut table: IrqSpinGuard<'_, HandleTable>,
    list: &[Handle],
) -> [Option<(Object, u32)>; SPAWN_MAX_HANDLES] {
    // Room for the moved handles, so taking them out of the table allocates nothing.
    let mut moved: [Option<(Object, u32)>; SPAWN_MAX_HANDLES] = [const { None }; SPAWN_MAX_HANDLES];
    for (slot, &h) in moved.iter_mut().zip(list) {
        *slot = Some(table.remove(h).expect("checked above, under the same lock"));
    }
    drop(table);
    for ((object, _), &h) in moved.iter().flatten().zip(list) {
        wait::handle_left(object, pid, h);
    }
    moved
}

/// The identity a spawn asks for with the [`SpawnIdentity`] at `at`: `Fault` if it is not
/// readable; for its `authority`, `BadHandle`, `WrongType` or `AccessDenied` unless it names
/// the identity authority with `SPAWN_AS` in `caller`'s table; `Invalid` for more than
/// `MAX_GROUPS` groups.
fn spawn_identity(caller: &Process, at: u64) -> Result<Identity, Error> {
    let mut image = [0u8; size_of::<SpawnIdentity>()];
    copy_from_user(&mut image, at)?;
    let asked = SpawnIdentity::from_bytes(&image);
    let authority = lookup(
        &caller.handles.lock(),
        Handle(asked.authority),
        rights::SPAWN_AS,
        |object| match object {
            Object::IdentityAuthority(authority) => Some(authority),
            _ => None,
        },
    )?;
    let groups = asked
        .groups
        .get(..asked.ngroups as usize)
        .ok_or(Error::Invalid)?;
    authority.identity(asked.uid, asked.gid, groups)
}

/// `process_status(h, out)`: writes a zero-padded image of how the process `h` (with `WAIT`)
/// stands to `out`. Returns 0.
pub(super) fn process_status(h: u64, out: u64) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    let caller = sched::current_process().ok_or(Error::BadHandle)?;
    let process = process_object(&caller.handles.lock(), h, rights::WAIT)?;
    let status = status_image(process.status());
    copy_to_user(out, &status.to_bytes())?;
    Ok(0)
}

/// The [`ProcessStatus`] of a process or thread that ended as `status` (`None`: running).
pub(super) fn status_image(status: Option<ExitStatus>) -> ProcessStatus {
    match status {
        None => ProcessStatus {
            state: STATUS_RUNNING,
            ..ProcessStatus::default()
        },
        Some(ExitStatus::Exited(code)) => ProcessStatus {
            state: STATUS_EXITED,
            code,
            ..ProcessStatus::default()
        },
        Some(ExitStatus::Killed { vector }) => ProcessStatus {
            state: STATUS_KILLED,
            vector,
            ..ProcessStatus::default()
        },
    }
}

/// `process_kill(h)`: kills the process `h` (with `MANAGE`): it ends as
/// `Killed { vector: KILL_BY_MANAGE }` unless it was ending already, and every thread of it
/// is killed (see `process`'s "Life and death"). Returns 0.
pub(super) fn process_kill(h: u64) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    let caller = sched::current_process().ok_or(Error::BadHandle)?;
    let process = process_object(&caller.handles.lock(), h, rights::MANAGE)?;
    process.kill();
    Ok(0)
}

/// Bytes of another process's memory copied per step, through a buffer on the kernel stack.
const READ_CHUNK: u64 = 4096;

/// `process_read_memory(h, addr, buf, len)`: copies `len` bytes of the memory of the process
/// `h` (with `INSPECT`) at `addr` to `buf`. Returns 0.
///
/// Order of checks: `h`; the caller's buffer and the target range's bounds (`Fault`); the
/// target still has its address space (`Invalid`). Then it copies page by page (ruling R21):
/// each page is checked mapped readable (`Fault`) and copied into a kernel buffer under the
/// target's address-space lock, which is released before the buffer goes to the caller. So the
/// target's lock is held for one page at a time, and no thread ever holds two address-space
/// locks (`copy_to_user` takes none). While it holds the target's lock the caller runs at the
/// kernel's level (`Process::with_space`, ruling S21). A caller killed meanwhile stops before
/// the next page.
pub(super) fn process_read_memory(h: u64, addr: u64, buf: u64, len: u64) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    let caller = sched::current_process().ok_or(Error::BadHandle)?;
    let target = process_object(&caller.handles.lock(), h, rights::INSPECT)?;
    check_user_writable(&caller.space(), buf, len)?;
    check_user_bounds(addr, len)?;
    target.with_space(|_| ()).ok_or(Error::Invalid)?;
    let mut chunk = [0u8; READ_CHUNK as usize];
    let mut done = 0;
    while done < len {
        // A killed thread stops at the next page: it ends at its return (`exit_if_killed`).
        if sched::killed() {
            return Err(wait::KILLED);
        }
        let at = addr + done;
        let n = (len - done).min(READ_CHUNK - at % READ_CHUNK);
        let piece = &mut chunk[..n as usize];
        target
            .with_space(|space| {
                #[cfg(feature = "ktest")]
                hold_for_test();
                read_translated(space, at, piece)
            })
            .ok_or(Error::Invalid)??;
        copy_to_user(buf + done, piece)?;
        #[cfg(feature = "ktest")]
        READ_MEMORY_PAGES.fetch_add(1, Ordering::SeqCst);
        done += n;
    }
    Ok(0)
}

/// Test hook (ktest builds): when nonzero, the next page `process_read_memory` copies holds
/// the target's address-space lock for at most this long, napping 1 ms at a time, or until
/// [`READ_MEMORY_RELEASE`] is set. [`READ_MEMORY_HOLDING`] is set once it holds.
#[cfg(feature = "ktest")]
pub static READ_MEMORY_HOLD_NS: AtomicU64 = AtomicU64::new(0);
/// Pages `process_read_memory` has copied to its callers (ktest builds).
#[cfg(feature = "ktest")]
pub static READ_MEMORY_PAGES: AtomicU64 = AtomicU64::new(0);
/// Set by the hold of [`READ_MEMORY_HOLD_NS`] once it holds the lock (ktest builds).
#[cfg(feature = "ktest")]
pub static READ_MEMORY_HOLDING: AtomicBool = AtomicBool::new(false);
/// Ends the hold of [`READ_MEMORY_HOLD_NS`] early (ktest builds).
#[cfg(feature = "ktest")]
pub static READ_MEMORY_RELEASE: AtomicBool = AtomicBool::new(false);

/// The hold of [`READ_MEMORY_HOLD_NS`], once (ktest builds).
#[cfg(feature = "ktest")]
fn hold_for_test() {
    let ns = READ_MEMORY_HOLD_NS.swap(0, Ordering::SeqCst);
    if ns == 0 {
        return;
    }
    READ_MEMORY_HOLDING.store(true, Ordering::SeqCst);
    let start = crate::time::nanos_since_boot();
    while !READ_MEMORY_RELEASE.load(Ordering::SeqCst)
        && crate::time::nanos_since_boot().saturating_sub(start) < ns
    {
        sched::sleep(1_000_000);
    }
}

/// `debug_open_process(debug_authority, pid)`: returns a handle with [`DEBUG_PROCESS_RIGHTS`]
/// (`INSPECT` included) to the live process `pid`, wherever it is. `debug_authority` must name
/// the debug authority with `INSPECT`; with SIP on there is none, so this always fails.
pub(super) fn debug_open_process(debug_authority: u64, pid: u64) -> Result<u64, Error> {
    let h = handle_arg(debug_authority)?;
    let caller = sched::current_process().ok_or(Error::BadHandle)?;
    let authority = lookup(
        &caller.handles.lock(),
        h,
        rights::INSPECT,
        |object| match object {
            Object::DebugAuthority(authority) => Some(authority),
            _ => None,
        },
    )?;
    let process = authority.find_process(pid).ok_or(Error::Invalid)?;
    // The process is dropped, if this was its last reference, after the lock is released.
    let h = caller
        .handles
        .lock()
        .insert(Object::Process(process.clone()), DEBUG_PROCESS_RIGHTS);
    drop(process);
    Ok(h?.0)
}

/// `set_fs_base(addr)`: sets the calling thread's FS base (thread-local storage). Caller-only:
/// it changes nothing but the caller's own register, so it needs no handle. `Invalid` for an
/// address at or above `USER_TOP` (every non-canonical and kernel-half address among them),
/// with the FS base left as it was.
pub(super) fn set_fs_base(addr: u64) -> Result<u64, Error> {
    if addr >= USER_TOP {
        return Err(Error::Invalid);
    }
    // System calls come only from user threads, which all have an FS base.
    if !sched::set_fs_base(addr) {
        return Err(Error::Invalid);
    }
    Ok(0)
}
