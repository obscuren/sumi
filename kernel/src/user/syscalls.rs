//! The system call handlers (numbers and errors from `sumi-abi`).

use alloc::sync::Arc;
use core::fmt;

use sumi_abi::{
    DEBUG_WRITE_MAX, Error, Handle, MAP_EXEC, MAP_WRITE, MSG_MAX_BYTES, MSG_MAX_HANDLES, MsgInfo,
    SYS_CHANNEL_CREATE, SYS_CHANNEL_READ, SYS_CHANNEL_WRITE, SYS_DEBUG_WRITE, SYS_EXIT,
    SYS_HANDLE_CLOSE, SYS_HANDLE_DUPLICATE, SYS_VMO_CREATE, SYS_VMO_MAP, SYS_VMO_READ,
    SYS_VMO_UNMAP, SYS_VMO_WRITE, SYS_WAIT_ONE, SYS_WAITSET_ADD, SYS_WAITSET_CREATE,
    SYS_WAITSET_REMOVE, SYS_WAITSET_WAIT, SYS_YIELD, WaitResult, rights,
};
use sumi_elf::USER_TOP;
use x86_64::VirtAddr;

use super::usercopy::{
    check_user_bounds, check_user_readable, check_user_writable, copy_from_user, copy_to_user,
};
use crate::klog::{self, Level};
use crate::mm::vmm::{Access, MapError};
use crate::object::Object;
use crate::object::channel::{self, END_RIGHTS, End, Message};
use crate::object::handle::HandleTable;
use crate::object::memory::{MemoryObject, VMO_RIGHTS};
use crate::object::wait::{self, WAITSET_RIGHTS, WaitSet, Waitable};
use crate::sched;

/// Test-only system call (ktest builds): returns 1 if the system call body runs with
/// interrupts enabled, else 0.
#[cfg(feature = "ktest")]
pub const SYS_TEST_IRQ_ENABLED: u64 = 0xFFFF_0001;

/// Runs system call `nr` with `args` (rdi, rsi, rdx, r10, r8, r9) and returns the value for
/// RAX: ≥ 0 on success, a negative [`Error`] otherwise. Called with interrupts enabled.
pub fn dispatch(nr: u64, args: [u64; 6]) -> i64 {
    let result = match nr {
        SYS_DEBUG_WRITE => debug_write(args[0], args[1], args[2]),
        SYS_HANDLE_CLOSE => handle_close(args[0]),
        SYS_HANDLE_DUPLICATE => handle_duplicate(args[0], args[1]),
        SYS_CHANNEL_CREATE => channel_create(args[0]),
        SYS_CHANNEL_WRITE => channel_write(args[0], args[1], args[2], args[3], args[4]),
        SYS_CHANNEL_READ => channel_read(args),
        SYS_WAIT_ONE => wait_one(args[0], args[1], args[2]),
        SYS_WAITSET_CREATE => waitset_create(),
        SYS_WAITSET_ADD => waitset_add(args[0], args[1], args[2], args[3]),
        SYS_WAITSET_REMOVE => waitset_remove(args[0], args[1]),
        SYS_WAITSET_WAIT => waitset_wait(args[0], args[1], args[2]),
        SYS_VMO_CREATE => vmo_create(args[0]),
        SYS_VMO_WRITE => vmo_write(args[0], args[1], args[2], args[3]),
        SYS_VMO_READ => vmo_read(args[0], args[1], args[2], args[3]),
        SYS_VMO_MAP => vmo_map(args[0], args[1], args[2]),
        SYS_VMO_UNMAP => vmo_unmap(args[0]),
        SYS_EXIT => sched::exit(args[0] as i64),
        SYS_YIELD => {
            sched::yield_now();
            Ok(0)
        }
        #[cfg(feature = "ktest")]
        SYS_TEST_IRQ_ENABLED => Ok(x86_64::instructions::interrupts::are_enabled() as u64),
        _ => Err(Error::BadSyscall),
    };
    match result {
        // Results are small (at most DEBUG_WRITE_MAX, a 32-bit handle or signal set, a user
        // address below USER_TOP, or 0), so they stay non-negative.
        Ok(value) => value as i64,
        Err(e) => e as i64,
    }
}

/// A handle value from a register: anything that does not fit 32 bits names nothing.
fn handle_arg(value: u64) -> Result<Handle, Error> {
    u32::try_from(value)
        .map(Handle)
        .map_err(|_| Error::BadHandle)
}

/// The object `h` names in `table`, as picked by `kind`, if `h` holds all of `required`:
/// `BadHandle` for no such handle, `WrongType` if `kind` does not accept the object, then
/// `AccessDenied` if a right is missing. The type is checked before the rights, so using a
/// handle for the wrong kind of call is always `WrongType`.
fn lookup<T>(
    table: &HandleTable,
    h: Handle,
    required: u32,
    kind: impl FnOnce(Object) -> Option<T>,
) -> Result<T, Error> {
    // A clone; if it is dropped here (wrong type), the table still holds the object.
    let (object, have) = table.get(h, 0)?;
    let object = kind(object).ok_or(Error::WrongType)?;
    if have & required != required {
        return Err(Error::AccessDenied);
    }
    Ok(object)
}

/// The channel end `h` names, if `h` holds `required`.
fn channel_end(table: &HandleTable, h: Handle, required: u32) -> Result<Arc<End>, Error> {
    lookup(table, h, required, |object| match object {
        Object::Channel(end) => Some(end),
        _ => None,
    })
}

/// The object `h` names if it has signals, and `h` holds `required`.
fn waitable(table: &HandleTable, h: Handle, required: u32) -> Result<Waitable, Error> {
    lookup(table, h, required, Waitable::from_object)
}

/// The wait set `h` names, if `h` holds `required`.
fn wait_set(table: &HandleTable, h: Handle, required: u32) -> Result<Arc<WaitSet>, Error> {
    lookup(table, h, required, |object| match object {
        Object::WaitSet(set) => Some(set),
        _ => None,
    })
}

/// A signal set from a register: `Invalid` if it does not fit 32 bits.
fn signals_arg(value: u64) -> Result<u32, Error> {
    u32::try_from(value).map_err(|_| Error::Invalid)
}

/// `debug_write(h, ptr, len)`: logs the bytes at `ptr` at Info level, tagged with the process
/// name, made safe for one log line by [`Sanitized`]. Returns `len`.
///
/// `h` must be a debug-log handle with `WRITE` (`BadHandle`, `WrongType`, `AccessDenied`),
/// checked before the pointer. A range that leaves user space is `Fault` whatever its length;
/// a user range longer than `DEBUG_WRITE_MAX` is `Invalid`; a range that is not readable user
/// memory is `Fault`.
fn debug_write(h: u64, ptr: u64, len: u64) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    lookup(
        &process.handles.lock(),
        h,
        rights::WRITE,
        |object| match object {
            Object::DebugLog => Some(()),
            _ => None,
        },
    )?;
    check_user_bounds(ptr, len)?;
    if len > DEBUG_WRITE_MAX as u64 {
        return Err(Error::Invalid);
    }
    let mut buf = [0u8; DEBUG_WRITE_MAX];
    let text = &mut buf[..len as usize];
    copy_from_user(text, ptr)?;
    klog::log(
        Level::Info,
        process.name,
        format_args!("{}", Sanitized(text)),
    );
    Ok(len)
}

/// `handle_close(h)`: removes `h` from the caller's table. Returns 0.
fn handle_close(h: u64) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    // Dropped after the lock is released: closing an object may run its teardown.
    let closed = process.handles.lock().remove(h)?;
    drop(closed);
    Ok(0)
}

/// `handle_duplicate(h, rights)`: returns a new handle to the object of `h` with `rights`.
fn handle_duplicate(h: u64, new_rights: u64) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    // Rights are 32 bits; a value with bits above them asks for rights `h` cannot have.
    let new_rights = u32::try_from(new_rights).map_err(|_| Error::AccessDenied)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let new = process.handles.lock().duplicate(h, new_rights)?;
    Ok(u64::from(new.0))
}

/// `channel_create(out)`: creates a channel charged to the caller's job, puts both ends in its
/// table and writes their handles to `out` (two `u32`s). Returns 0. All or nothing: on error
/// no handle is left in the table and nothing stays charged.
fn channel_create(out: u64) -> Result<u64, Error> {
    let process = sched::current_process().ok_or(Error::Fault)?;
    let mut values = [0u8; 8];
    check_user_writable(&process.space.lock(), out, values.len() as u64)?;
    let (a, b) = channel::create(&process.job)?;
    let mut table = process.handles.lock();
    // The table gets clones, so if an insert fails, dropping what it held tears nothing
    // down under the lock; `a` and `b` are dropped after it.
    let pair = table
        .insert(Object::Channel(a.clone()), END_RIGHTS)
        .and_then(
            |ha| match table.insert(Object::Channel(b.clone()), END_RIGHTS) {
                Ok(hb) => Ok((ha, hb)),
                Err(e) => {
                    let _ = table.remove(ha);
                    Err(e)
                }
            },
        );
    drop(table);
    let (ha, hb) = pair?;
    values[..4].copy_from_slice(&ha.0.to_ne_bytes());
    values[4..].copy_from_slice(&hb.0.to_ne_bytes());
    if let Err(e) = copy_to_user(out, &values) {
        // Checked above, so not expected; undo rather than leave handles the caller never saw.
        let mut table = process.handles.lock();
        let removed = [table.remove(ha), table.remove(hb)];
        drop(table);
        drop(removed);
        return Err(e);
    }
    Ok(0)
}

/// `channel_write(h, bytes, len, handles, nhandles)`: sends a message through the channel end
/// `h` (see [`End::write`] for the all-or-nothing rules). Returns 0.
///
/// Order of checks: `h` (`BadHandle`, `WrongType`, `AccessDenied`); the limits (`Invalid`);
/// the handle list and the payload (`Fault`); the job's room for the message (`NoMemory`);
/// then, under the handle-table lock, `h` again and everything [`End::write`] checks.
fn channel_write(h: u64, bytes: u64, len: u64, handles: u64, nhandles: u64) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    // Early, so a misused handle is reported before anything else.
    channel_end(&process.handles.lock(), h, rights::WRITE)?;
    if len > MSG_MAX_BYTES as u64 || nhandles > MSG_MAX_HANDLES as u64 {
        return Err(Error::Invalid);
    }
    let (len, nhandles) = (len as usize, nhandles as usize);
    let mut raw = [0u8; 4 * MSG_MAX_HANDLES];
    copy_from_user(&mut raw[..4 * nhandles], handles)?;
    let mut list = [Handle(0); MSG_MAX_HANDLES];
    for (h, value) in list.iter_mut().zip(raw.as_chunks::<4>().0) {
        *h = Handle(u32::from_ne_bytes(*value));
    }
    let stamp = process.identity.stamp(process.pid);
    let mut message = Message::new(&process.job, stamp, len, nhandles)?;
    copy_from_user(message.bytes_mut(), bytes)?;
    let mut table = process.handles.lock();
    // On error the message, which holds no handles yet, is dropped under the lock: that only
    // frees its memory and releases its charge.
    let result = channel_end(&table, h, rights::WRITE)
        .and_then(|end| end.write(message, &mut table, &list[..nhandles]));
    drop(table);
    result.map(|()| 0)
}

/// `channel_read(h, buf, buf_len, handles_out, handles_cap, info_out)`: takes the oldest
/// message queued for the channel end `h` (see [`End::read`]). Returns 0.
///
/// The ranges the message will be copied to are checked (`Fault`) before it leaves the queue,
/// so the copies after cannot fail (only this thread could unmap them; see `usercopy`).
/// `info_out` receives a zero-padded image of the [`MsgInfo`], also when the result is
/// `Invalid` for a buffer that is too small.
fn channel_read(args: [u64; 6]) -> Result<u64, Error> {
    let [h, buf, buf_len, handles_out, handles_cap, info_out] = args;
    let h = handle_arg(h)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let mut table = process.handles.lock();
    let end = channel_end(&table, h, rights::READ)?;
    let result = end.read(&mut table, buf_len as usize, handles_cap as usize, |info| {
        // Under the handle-table lock, which comes before the address space's.
        let space = process.space.lock();
        check_user_writable(&space, buf, u64::from(info.bytes))?;
        check_user_writable(&space, handles_out, 4 * u64::from(info.handles))?;
        check_user_writable(&space, info_out, size_of::<MsgInfo>() as u64)
    });
    drop(table);
    drop(end);
    match result {
        Ok(received) => {
            let mut raw = [0u8; 4 * MSG_MAX_HANDLES];
            for (dst, h) in raw
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(received.handles())
            {
                *dst = h.0.to_ne_bytes();
            }
            copy_to_user(buf, received.bytes())?;
            copy_to_user(handles_out, &raw[..4 * received.handles().len()])?;
            copy_to_user(info_out, &received.info.to_bytes())?;
            // Dropping `received` releases the message's charge: it has been read.
            Ok(0)
        }
        Err((e, Some(info))) => {
            copy_to_user(info_out, &info.to_bytes())?;
            Err(e)
        }
        Err((e, None)) => Err(e),
    }
}

/// `wait_one(h, signals, timeout_ns)`: blocks until the object of `h` asserts any of
/// `signals`; returns the signals it asserts. The deadline is taken from `timeout_ns` at entry
/// (see [`wait::deadline_after`]). No lock is held while blocked; the object is held by a
/// strong reference for the wait.
fn wait_one(h: u64, signals: u64, timeout_ns: u64) -> Result<u64, Error> {
    let deadline = wait::deadline_after(timeout_ns);
    let h = handle_arg(h)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let object = waitable(&process.handles.lock(), h, rights::WAIT)?;
    let signals = signals_arg(signals)?;
    wait::wait_one(&object, signals, deadline).map(u64::from)
}

/// `waitset_create()`: creates a wait set charged to the caller's job and returns its handle
/// (with [`WAITSET_RIGHTS`]).
fn waitset_create() -> Result<u64, Error> {
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let set = WaitSet::new(&process.job)?;
    // The table gets a clone, so a failed insert frees nothing under the lock.
    let h = process
        .handles
        .lock()
        .insert(Object::WaitSet(set.clone()), WAITSET_RIGHTS);
    drop(set);
    Ok(u64::from(h?.0))
}

/// `waitset_add(ws, h, signals, key)`: adds an entry for the object of `h` to the wait set
/// `ws` (see [`WaitSet::add`]), reported only while `h` names that object in the caller's
/// table. Both need `WAIT`; `ws` is checked first. Returns 0.
fn waitset_add(ws: u64, h: u64, signals: u64, key: u64) -> Result<u64, Error> {
    let ws = handle_arg(ws)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let h = handle_arg(h)?;
    let set = {
        let table = process.handles.lock();
        // Clones; the table keeps both objects, so dropping them here tears nothing down.
        let set = wait_set(&table, ws, rights::WAIT)?;
        waitable(&table, h, rights::WAIT)?;
        set
    };
    // The entry names the object through `h` in this process's table (ruling R17).
    set.add(&process, h, signals_arg(signals)?, key)?;
    Ok(0)
}

/// `waitset_remove(ws, key)`: removes the entry with `key` from the wait set `ws`, which
/// needs `WAIT`. Returns 0.
fn waitset_remove(ws: u64, key: u64) -> Result<u64, Error> {
    let ws = handle_arg(ws)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let set = wait_set(&process.handles.lock(), ws, rights::WAIT)?;
    set.remove(key)?;
    Ok(0)
}

/// `waitset_wait(ws, out, timeout_ns)`: blocks until an entry of the wait set `ws` is ready,
/// then writes a zero-padded image of its [`WaitResult`] to `out`. Returns 0. `out` is checked
/// before blocking (`Fault`); the deadline is taken at entry, as for `wait_one`.
fn waitset_wait(ws: u64, out: u64, timeout_ns: u64) -> Result<u64, Error> {
    let deadline = wait::deadline_after(timeout_ns);
    let ws = handle_arg(ws)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let set = wait_set(&process.handles.lock(), ws, rights::WAIT)?;
    check_user_writable(&process.space.lock(), out, size_of::<WaitResult>() as u64)?;
    let (key, signals) = set.wait(deadline)?;
    copy_to_user(out, &WaitResult { key, signals }.to_bytes())?;
    Ok(0)
}

/// The memory object `h` names, if `h` holds `required`.
fn memory_object(
    table: &HandleTable,
    h: Handle,
    required: u32,
) -> Result<Arc<MemoryObject>, Error> {
    lookup(table, h, required, |object| match object {
        Object::Memory(vmo) => Some(vmo),
        _ => None,
    })
}

/// Bytes copied between user memory and a memory object per step, through a buffer on the
/// kernel stack.
const VMO_COPY_CHUNK: usize = 4096;

/// `vmo_create(size)`: creates a memory object of `size` bytes (rounded up to whole pages),
/// charged to the caller's job, and returns its handle (with [`VMO_RIGHTS`]).
fn vmo_create(size: u64) -> Result<u64, Error> {
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let vmo = MemoryObject::create(&process.job, size)?;
    // The table gets a clone, so a failed insert frees nothing under the lock; `vmo` is
    // dropped (and the object with it, then) after the lock is released.
    let h = process
        .handles
        .lock()
        .insert(Object::Memory(vmo.clone()), VMO_RIGHTS);
    drop(vmo);
    Ok(u64::from(h?.0))
}

/// `vmo_write(h, offset, ptr, len)`: copies `len` user bytes at `ptr` into the memory object
/// `h` at `offset`. Returns 0.
///
/// Order of checks: `h` (`BadHandle`, `WrongType`, `AccessDenied` without `WRITE`); the range
/// in the object (`Invalid`); the user range (`Fault`). Nothing is written unless all pass, and
/// then all of it is (the user range cannot be unmapped meanwhile; see `usercopy`).
fn vmo_write(h: u64, offset: u64, ptr: u64, len: u64) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let vmo = memory_object(&process.handles.lock(), h, rights::WRITE)?;
    vmo.check_range(offset, len)?;
    check_user_readable(&process.space.lock(), ptr, len)?;
    let mut buf = [0u8; VMO_COPY_CHUNK];
    let mut done = 0;
    while done < len {
        let n = (len - done).min(VMO_COPY_CHUNK as u64);
        let chunk = &mut buf[..n as usize];
        copy_from_user(chunk, ptr + done)?;
        vmo.write(offset + done, chunk)?;
        done += n;
    }
    Ok(0)
}

/// `vmo_read(h, offset, ptr, len)`: copies `len` bytes of the memory object `h` from `offset`
/// to user memory at `ptr`. Returns 0. Checks as for [`vmo_write`], with `READ`, and the user
/// range writable.
fn vmo_read(h: u64, offset: u64, ptr: u64, len: u64) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let vmo = memory_object(&process.handles.lock(), h, rights::READ)?;
    vmo.check_range(offset, len)?;
    check_user_writable(&process.space.lock(), ptr, len)?;
    let mut buf = [0u8; VMO_COPY_CHUNK];
    let mut done = 0;
    while done < len {
        let n = (len - done).min(VMO_COPY_CHUNK as u64);
        let chunk = &mut buf[..n as usize];
        vmo.read(offset + done, chunk)?;
        copy_to_user(ptr + done, chunk)?;
        done += n;
    }
    Ok(0)
}

/// `vmo_map(h, addr, flags)`: maps the whole memory object `h` at `addr` in the caller's
/// address space (see [`AddressSpace::map_object`](crate::mm::vmm::AddressSpace::map_object)).
/// Returns `addr`.
///
/// Order of checks: `h` (`BadHandle`, `WrongType`); `flags` (`Invalid` for unknown bits and
/// for `MAP_WRITE | MAP_EXEC`, whatever the rights); the rights (`AccessDenied`: `MAP`, plus
/// `WRITE` for `MAP_WRITE`, `EXECUTE` for `MAP_EXEC`); `addr` not page aligned (`Invalid`);
/// the range not below `USER_TOP` (`Fault`); a page of it already mapped (`Invalid`); no room
/// in the job (`NoMemory`).
fn vmo_map(h: u64, addr: u64, flags: u64) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    // Not `lookup`, which checks the rights right after the type: here the flags come in
    // between (type, then flags, then rights). A clone; the table still holds the object, so
    // dropping it here tears nothing down.
    let (object, have) = process.handles.lock().get(h, 0)?;
    let Object::Memory(vmo) = object else {
        return Err(Error::WrongType);
    };
    let (access, required) = match flags {
        0 => (Access::Read, rights::MAP),
        MAP_WRITE => (Access::ReadWrite, rights::MAP | rights::WRITE),
        MAP_EXEC => (Access::ReadExecute, rights::MAP | rights::EXECUTE),
        _ => return Err(Error::Invalid),
    };
    if have & required != required {
        return Err(Error::AccessDenied);
    }
    if !addr.is_multiple_of(4096) {
        return Err(Error::Invalid);
    }
    match addr.checked_add(vmo.size()) {
        Some(end) if end <= USER_TOP => {}
        _ => return Err(Error::Fault),
    }
    // `addr < USER_TOP`, so it is canonical.
    let result = process
        .space
        .lock()
        .map_object(VirtAddr::new(addr), &vmo, access);
    match result {
        Ok(()) => Ok(addr),
        Err(MapError::OutOfFrames | MapError::OutOfMemory) => Err(Error::NoMemory),
        Err(MapError::NotUserAddress) => Err(Error::Fault),
        Err(MapError::AlreadyMapped | MapError::Unaligned | MapError::HugePage) => {
            Err(Error::Invalid)
        }
    }
}

/// `vmo_unmap(addr)`: removes the memory-object mapping that starts at `addr` from the
/// caller's address space. Returns 0; `Invalid` if no mapping starts there.
fn vmo_unmap(addr: u64) -> Result<u64, Error> {
    let process = sched::current_process().ok_or(Error::Invalid)?;
    let addr = VirtAddr::try_new(addr).map_err(|_| Error::Invalid)?;
    let vmo = process
        .space
        .lock()
        .unmap_object(addr)
        .map_err(|_| Error::Invalid)?;
    // After the lock is released: this may be the object's last reference.
    drop(vmo);
    Ok(0)
}

/// Displays user bytes as text that cannot break out of its log line: each invalid UTF-8
/// sequence becomes U+FFFD, C0 control characters (including `\n`, `\r` and ESC) and DEL are
/// shown as `\xNN`, and C1 control characters as `\u{NN}`. So user text can neither start a
/// line of its own (forging a kernel message) nor send escape sequences to a terminal.
struct Sanitized<'a>(&'a [u8]);

impl fmt::Display for Sanitized<'_> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for chunk in self.0.utf8_chunks() {
            let valid = chunk.valid();
            // Write runs of ordinary characters whole; escape each control character.
            let mut run = 0;
            for (i, c) in valid.char_indices() {
                if c.is_control() {
                    f.write_str(&valid[run..i])?;
                    match u8::try_from(c) {
                        Ok(b) if b < 0x80 => write!(f, "\\x{b:02x}")?,
                        _ => write!(f, "\\u{{{:x}}}", u32::from(c))?,
                    }
                    run = i + c.len_utf8();
                }
            }
            f.write_str(&valid[run..])?;
            if !chunk.invalid().is_empty() {
                f.write_str("\u{FFFD}")?;
            }
        }
        Ok(())
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::string::ToString;

    use super::*;
    use crate::ktest::ktest;

    ktest!(syscall_errors, {
        assert_eq!(dispatch(0, [0; 6]), Error::BadSyscall as i64);
        assert_eq!(dispatch(999, [0; 6]), Error::BadSyscall as i64);
        // A kernel thread has no process, so no handles: every handle is bad, and
        // `waitset_create` has no table to put one in. (The argument checks behind a valid
        // handle are covered by the user-mode tests.)
        for nr in [
            SYS_DEBUG_WRITE,
            SYS_HANDLE_CLOSE,
            SYS_HANDLE_DUPLICATE,
            SYS_CHANNEL_WRITE,
            SYS_CHANNEL_READ,
            SYS_WAIT_ONE,
            SYS_WAITSET_CREATE,
            SYS_WAITSET_ADD,
            SYS_WAITSET_REMOVE,
            SYS_WAITSET_WAIT,
            SYS_VMO_CREATE,
            SYS_VMO_WRITE,
            SYS_VMO_READ,
            SYS_VMO_MAP,
        ] {
            assert_eq!(
                dispatch(nr, [1, 0x40_0000, 1, 0, 0, 0]),
                Error::BadHandle as i64,
                "call {nr}"
            );
        }
        // `channel_create` takes no handle; a kernel thread has no memory to write them to.
        assert_eq!(
            dispatch(SYS_CHANNEL_CREATE, [0x40_0000, 0, 0, 0, 0, 0]),
            Error::Fault as i64
        );
        // `vmo_unmap` takes no handle; a kernel thread has no mapping to remove.
        assert_eq!(
            dispatch(SYS_VMO_UNMAP, [0x1000_0000, 0, 0, 0, 0, 0]),
            Error::Invalid as i64
        );
        // Handle values that do not fit 32 bits are bad whatever the process.
        assert_eq!(
            dispatch(SYS_DEBUG_WRITE, [1 << 32, 0x40_0000, 1, 0, 0, 0]),
            Error::BadHandle as i64
        );
    });

    ktest!(sanitized_replaces_invalid_utf8, {
        assert_eq!(Sanitized(b"ok").to_string(), "ok");
        assert_eq!(
            Sanitized(b"a\xffb\xe2\x82").to_string(),
            "a\u{FFFD}b\u{FFFD}"
        );
    });

    ktest!(sanitized_escapes_control_characters, {
        assert_eq!(Sanitized(b"x\nkmain fake").to_string(), "x\\x0akmain fake");
        assert_eq!(
            Sanitized(b"\0\t\r\x1b[31mred\x7f").to_string(),
            "\\x00\\x09\\x0d\\x1b[31mred\\x7f"
        );
        // C1 controls (here U+009B, the 8-bit CSI) are escaped too; other text is kept.
        assert_eq!(
            Sanitized("\u{9b}31m é ✓".as_bytes()).to_string(),
            "\\u{9b}31m é ✓"
        );
    });
}
