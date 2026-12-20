//! Memory-object system calls; quotas, which charge memory objects to another job; and the
//! claim of the screen, which makes a memory object over the framebuffer.

use crate::arch::vm::VirtAddr;
use alloc::sync::Arc;

use sumi_abi::{
    Error, FRAMEBUFFER_MEMORY_RIGHTS, FramebufferInfo, Handle, MAP_EXEC, MAP_REPLACE, MAP_WRITE,
    QUOTA_RIGHTS, VMO_FROZEN_RIGHTS, VMO_SLICE_RIGHTS, rights,
};
use sumi_elf::USER_TOP;

use super::{handle_arg, lookup};
use crate::mm::vmm::{Access, FILL_PAGES_MAX, MapError};
use crate::object::Object;
use crate::object::handle::HandleTable;
use crate::object::memory::{MemoryObject, VMO_ON_TOUCH_RIGHTS, VMO_RIGHTS};
use crate::object::quota::Quota;
use crate::object::wait;
use crate::sched;
use crate::user::process::Process;
use crate::user::usercopy::{
    check_user_readable, check_user_writable, copy_from_user, copy_to_user, fill_user_before_copy,
};

/// The memory object `h` names, if `h` holds `required`.
pub(super) fn memory_object(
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

const PAGE_SIZE: u64 = 4096;

/// Stops a copy of [`vmo_write`] or [`vmo_read`] (or `dma_pin`'s) at a chunk boundary if the
/// calling thread has been killed (it ends at its return, `exit_if_killed`): a killed thread runs
/// at the kernel's level, and must not finish a copy of a size the user chose at it. Every chunk
/// before is whole, as when the copy stops with `Fault`.
pub(super) fn stop_if_killed() -> Result<(), Error> {
    if sched::killed() {
        return Err(wait::KILLED);
    }
    Ok(())
}

/// `vmo_create(size)`: creates a memory object of `size` bytes (rounded up to whole pages),
/// charged to the caller's job, and returns its handle (with [`VMO_RIGHTS`]).
pub(super) fn vmo_create(size: u64) -> Result<u64, Error> {
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let vmo = MemoryObject::create(&process.job, size)?;
    insert_vmo(&process, vmo, VMO_RIGHTS)
}

/// `vmo_create_on_touch(size)`: creates a memory object of `size` bytes (rounded up to whole
/// pages) whose pages are filled when first touched
/// ([`MemoryObject::create_on_touch`]), and returns its handle, with [`VMO_ON_TOUCH_RIGHTS`]:
/// no `TRANSFER` and no `EXECUTE`, so it never leaves the process that made it and is never
/// mapped executable (invariant M8). Only its table is charged to the caller's job now; each
/// page is charged to that job when it is first touched.
///
/// Errors: `Invalid` if `size` is 0 or above `layout::ON_TOUCH_MAX`; `NoMemory` if the job
/// has no room for the table, or the handle table is full.
pub(super) fn vmo_create_on_touch(size: u64) -> Result<u64, Error> {
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let vmo = MemoryObject::create_on_touch(&process.job, size)?;
    insert_vmo(&process, vmo, VMO_ON_TOUCH_RIGHTS)
}

/// `vmo_slice(h, offset, len)`: makes a slice of the memory object `h`, a new memory object
/// that is its pages `offset..offset + len` ([`MemoryObject::slice`], invariant M12), and
/// returns its handle. The slice shares those pages, keeps the object alive and is never
/// written, mapped writable or pinned. Its handle holds the rights of `h` that are among
/// [`VMO_SLICE_RIGHTS`]: never `WRITE`, `EXECUTE` only if `h` has it, never a right `h` has
/// not. Its record is charged to the caller's job.
///
/// Order of checks: `h` (`BadHandle`, `WrongType`, `AccessDenied` without `DUPLICATE`: a
/// slice is a second handle to the same pages); then the range and the object (`Invalid`:
/// `offset` or `len` not a multiple of 4096, `len` 0, the range not inside the object, or a
/// fill-on-touch, physical or framebuffer object); then room (`NoMemory`: the caller's job
/// has none for the record, or the handle table is full).
pub(super) fn vmo_slice(h: u64, offset: u64, len: u64) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    // Not `memory_object`: the rights `h` holds decide the slice's.
    let (object, have) = process.handles.lock().get(h, 0)?;
    let Object::Memory(vmo) = object else {
        return Err(Error::WrongType);
    };
    if have & rights::DUPLICATE == 0 {
        return Err(Error::AccessDenied);
    }
    let slice = vmo.slice(&process.job, offset, len)?;
    // With no lock held: another thread may have closed `h` meanwhile.
    drop(vmo);
    insert_vmo(&process, slice, have & VMO_SLICE_RIGHTS)
}

/// `vmo_freeze(code, h)`: freezes the memory object `h` for good through the code authority
/// `code` ([`MemoryObject::freeze`], invariant M15) and returns a new handle to it with
/// [`VMO_FROZEN_RIGHTS`], the one call that gives a handle a right (`EXECUTE`) its source
/// lacked. The caller's `h` stays (its `WRITE` is dead: the object refuses every write);
/// nothing is charged anew.
///
/// Order of checks; a call that fails has changed nothing: `code` (`BadHandle`, `WrongType`
/// if it is not the code authority, `AccessDenied` without `CODE`); `h` (`BadHandle`,
/// `WrongType`, `AccessDenied` without all of `READ`, `WRITE` and `DUPLICATE`); the object
/// (`Invalid`: a slice, fill-on-touch, physical, the framebuffer's, or frozen already); room
/// for the new handle (`NoMemory`, as `vmo_slice` for a full table), its slot taken before
/// the freeze; then the freeze itself (`Busy` while the object is mapped writable anywhere,
/// being written or pinned). All of it in one hold of the caller's handle-table lock, so the
/// handles it checked are the ones it acts on, and the new handle goes into the slot it
/// made room for.
pub(super) fn vmo_freeze(code: u64, h: u64, tag: u64) -> Result<u64, Error> {
    let (code, h) = (handle_arg(code)?, handle_arg(h)?);
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let (frozen, vmo) = {
        let mut table = process.handles.lock();
        let authority = lookup(&table, code, rights::CODE, |object| match object {
            Object::CodeAuthority(authority) => Some(authority),
            _ => None,
        })?;
        // A clone, which the table still holds: dropping it under the lock (on an error
        // below) tears nothing down.
        let vmo = memory_object(&table, h, rights::READ | rights::WRITE | rights::DUPLICATE)?;
        vmo.can_freeze()?;
        table.make_room()?;
        authority.freeze(&vmo, tag)?;
        let frozen = table
            .insert(Object::Memory(vmo.clone()), VMO_FROZEN_RIGHTS)
            .expect("vmo_freeze: room was made in this hold of the table");
        (frozen, vmo)
    };
    // With no lock held: another thread may have closed `h` meanwhile (the new handle holds
    // the object anyway).
    drop(vmo);
    Ok(frozen.0)
}

/// The quota `h` names, if `h` holds `required`.
fn quota_of(table: &HandleTable, h: Handle, required: u32) -> Result<Arc<Quota>, Error> {
    lookup(table, h, required, |object| match object {
        Object::Quota(quota) => Some(quota),
        _ => None,
    })
}

/// Puts `vmo` into the caller's table with `rights` ([`VMO_RIGHTS`], a fill-on-touch
/// object's [`VMO_ON_TOUCH_RIGHTS`], or a slice's own); returns its handle. The table gets a clone, so a failed
/// insert frees nothing under the lock; `vmo` is dropped (and the object with it, then) after
/// the lock is released.
fn insert_vmo(process: &Process, vmo: Arc<MemoryObject>, rights: u32) -> Result<u64, Error> {
    let h = process
        .handles
        .lock()
        .insert(Object::Memory(vmo.clone()), rights);
    drop(vmo);
    Ok(h?.0)
}

/// `quota_create(max_pages)`: creates a quota for the caller's own job, its record charged to
/// that job, and returns its handle (with [`QUOTA_RIGHTS`]). Any `max_pages` is valid.
pub(super) fn quota_create(max_pages: u64) -> Result<u64, Error> {
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let quota = Quota::new(&process.job, max_pages)?;
    // As in `insert_vmo`: a quota's teardown releases a charge, which may be its job's last
    // reference.
    let h = process
        .handles
        .lock()
        .insert(Object::Quota(quota.clone()), QUOTA_RIGHTS);
    drop(quota);
    Ok(h?.0)
}

/// `quota_used(quota)`: the pages of the quota live memory objects made from it hold.
pub(super) fn quota_used(h: u64) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let quota = quota_of(&process.handles.lock(), h, rights::READ)?;
    Ok(quota.used())
}

/// `vmo_create_charged(quota, size)`: creates a memory object of `size` bytes charged to the
/// quota's job and counted against the quota (see [`MemoryObject::create_charged`]), and
/// returns its handle in the caller's table (with [`VMO_RIGHTS`]).
pub(super) fn vmo_create_charged(h: u64, size: u64) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let quota = quota_of(&process.handles.lock(), h, rights::WRITE)?;
    let vmo = MemoryObject::create_charged(&quota, size)?;
    drop(quota);
    insert_vmo(&process, vmo, VMO_RIGHTS)
}

/// `vmo_write(h, offset, ptr, len)`: copies `len` user bytes at `ptr` into the memory object
/// `h` at `offset`. Returns 0.
///
/// Order of checks: `h` (`BadHandle`, `WrongType`, `AccessDenied` without `WRITE`); the range
/// in the object (`Invalid`); an executable mapping of the object anywhere (`Invalid`: W^X
/// across mappings, see `memory`); the user range (`Fault`); then the pages that are filled
/// when touched (`NoMemory` if their job has no room: [`fill_ranges`]), those of the user
/// range, which the copy reads, and those of the object's range, if it is a fill-on-touch
/// object. Nothing is written unless all pass. The object counts as writable for the whole
/// copy, so it cannot be mapped executable meanwhile. If another thread unmaps the user range
/// meanwhile, the copy stops there with `Fault`, and the object keeps what was written before
/// it; if the caller is killed meanwhile, the copy stops at the next chunk, and the object
/// keeps the chunks written before.
pub(super) fn vmo_write(h: u64, offset: u64, ptr: u64, len: u64) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let vmo = memory_object(&process.handles.lock(), h, rights::WRITE)?;
    vmo.check_range(offset, len)?;
    let writer = vmo.writer()?;
    check_user_readable(&process.space(), ptr, len)?;
    fill_ranges(ptr, len, false, |at, n| writer.fill(offset + at, n))?;
    let mut buf = [0u8; VMO_COPY_CHUNK];
    let mut done = 0;
    while done < len {
        stop_if_killed()?;
        let n = (len - done).min(VMO_COPY_CHUNK as u64);
        let chunk = &mut buf[..n as usize];
        copy_from_user(chunk, ptr + done)?;
        writer.write(offset + done, chunk)?;
        done += n;
    }
    Ok(0)
}

/// Before a copy between a user range and a memory object ([`vmo_write`], [`vmo_read`]):
/// fills the pages of `ptr..ptr + len` that are filled when touched, for a read or, if
/// `write`, a write (`usercopy::fill_user_before_copy`), then calls `object(at, n)` for each
/// step `at..at + n` of `0..len`, which fills that part of the object's range if the object
/// is filled when touched. So `NoMemory` comes before the first byte is copied. A range of a
/// size user code chose is never walked in one go: a step is at most `FILL_PAGES_MAX` pages,
/// with a check for a kill of the calling thread between steps.
fn fill_ranges(
    ptr: u64,
    len: u64,
    write: bool,
    object: impl Fn(u64, u64) -> Result<(), Error>,
) -> Result<(), Error> {
    fill_user_before_copy(ptr, len, write)?;
    let mut at = 0;
    while at < len {
        stop_if_killed()?;
        let n = (len - at).min(FILL_PAGES_MAX * PAGE_SIZE);
        object(at, n)?;
        at += n;
    }
    Ok(())
}

/// `vmo_read(h, offset, ptr, len)`: copies `len` bytes of the memory object `h` from `offset`
/// to user memory at `ptr`. Returns 0. Checks as for [`vmo_write`], with `READ`, and the user
/// range writable (its pages that are filled when touched are filled before the copy:
/// `NoMemory` if their job has no room). A page of a fill-on-touch object that was never
/// touched reads as zeros, and stays untouched.
pub(super) fn vmo_read(h: u64, offset: u64, ptr: u64, len: u64) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let vmo = memory_object(&process.handles.lock(), h, rights::READ)?;
    vmo.check_range(offset, len)?;
    check_user_writable(&process.space(), ptr, len)?;
    fill_ranges(ptr, len, true, |_, _| Ok(()))?;
    let mut buf = [0u8; VMO_COPY_CHUNK];
    let mut done = 0;
    while done < len {
        stop_if_killed()?;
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
/// for `MAP_WRITE | MAP_EXEC`, whatever the rights, and for `MAP_EXEC` on a fill-on-touch
/// object, which is never executable: invariant M8); the rights (`AccessDenied`: `READ` and
/// `MAP`, plus `WRITE` for `MAP_WRITE`, `EXECUTE` for `MAP_EXEC`); `addr` not page aligned
/// (`Invalid`);
/// the range not below `USER_TOP` (`Fault`); a page of it already mapped (`Invalid`); the
/// object writable and executable at once (`Invalid`: `MAP_EXEC` while it is mapped writable
/// anywhere or a `vmo_write` to it is under way, `MAP_WRITE` while it is mapped executable
/// anywhere; see `memory`); no room in the job (`NoMemory`).
pub(super) fn vmo_map(h: u64, addr: u64, flags: u64) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    // Not `lookup`, which checks the rights right after the type: here the flags come in
    // between (type, then flags, then rights). A clone; the table still holds the object, so
    // dropping it here tears nothing down.
    let (object, have) = process.handles.lock().get(h, 0)?;
    let Object::Memory(vmo) = object else {
        return Err(Error::WrongType);
    };
    let access = map_access(&vmo, have, flags)?;
    if !addr.is_multiple_of(4096) {
        return Err(Error::Invalid);
    }
    match addr.checked_add(vmo.size()) {
        Some(end) if end <= USER_TOP => {}
        _ => return Err(Error::Fault),
    }
    // `addr < USER_TOP`, so it is canonical.
    let result = process
        .space()
        .map_object(VirtAddr::new(addr), &vmo, access);
    match result {
        Ok(()) => Ok(addr),
        Err(MapError::OutOfFrames | MapError::OutOfMemory) => Err(Error::NoMemory),
        Err(MapError::NotUserAddress) => Err(Error::Fault),
        Err(MapError::Killed) => Err(wait::KILLED),
        Err(
            MapError::AlreadyMapped
            | MapError::Unaligned
            | MapError::HugePage
            | MapError::WriteExecute,
        ) => Err(Error::Invalid),
    }
}

/// What `flags` (of `vmo_map`, or of `vmo_map_range` without `MAP_REPLACE`) ask of a mapping
/// of `vmo` through a handle with the rights `have`, in the order both calls check:
/// `Invalid` for unknown bits and for `MAP_WRITE | MAP_EXEC`, whatever the rights, and for
/// `MAP_EXEC` on a fill-on-touch object (never executable: invariant M8); then
/// `AccessDenied` without `READ` and `MAP`, plus `WRITE` for `MAP_WRITE` or `EXECUTE` for
/// `MAP_EXEC`. Every mapping is readable, so every mapping needs `READ`: a handle narrowed
/// to `MAP` alone maps nothing, as it reads nothing through `vmo_read` (ruling 77-T2a-read).
fn map_access(vmo: &MemoryObject, have: u32, flags: u64) -> Result<Access, Error> {
    /// What any mapping needs: it is readable whatever else it is.
    const READABLE: u32 = rights::READ | rights::MAP;
    let (access, required) = match flags {
        0 => (Access::Read, READABLE),
        MAP_WRITE => (Access::ReadWrite, READABLE | rights::WRITE),
        MAP_EXEC => (Access::ReadExecute, READABLE | rights::EXECUTE),
        _ => return Err(Error::Invalid),
    };
    if access == Access::ReadExecute && vmo.is_on_touch() {
        return Err(Error::Invalid);
    }
    if have & required != required {
        return Err(Error::AccessDenied);
    }
    Ok(access)
}

/// `vmo_map_range(h, addr, offset, len, flags)`: maps the pages `offset..offset + len` of
/// the memory object `h` at `addr` in the caller's address space
/// ([`AddressSpace::map_range`](crate::mm::vmm::AddressSpace::map_range), invariant M13).
/// With `MAP_REPLACE` the pages of the caller's own mappings in the range are unmapped
/// first, in the same hold of the address-space lock. Returns 0.
///
/// Order of checks: `h` (`BadHandle`, `WrongType`); `flags` and the rights, exactly as
/// `vmo_map` checks them ([`map_access`]: `MAP_REPLACE` aside, which asks no right of its
/// own, since it takes away only what the caller mapped and could unmap); then `Invalid`
/// for `addr`, `offset` or `len` not a multiple of 4096, `len` 0, a range that does not lie
/// in user space or inside the object, and part of a fill-on-touch object (mapped whole or
/// not at all); then, under the lock, `Invalid` for what is at the addresses (without
/// `MAP_REPLACE`, any mapped page; with it, a page the program was loaded with or part of a
/// fill-on-touch mapping) and for an object writable and executable at once (as `vmo_map`);
/// then `NoMemory` (a record or a page table the job cannot pay). Whatever the error,
/// nothing has changed.
pub(super) fn vmo_map_range(
    h: u64,
    addr: u64,
    offset: u64,
    len: u64,
    flags: u64,
) -> Result<u64, Error> {
    let h = handle_arg(h)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    // As in `vmo_map`: the flags come between the type and the rights.
    let (object, have) = process.handles.lock().get(h, 0)?;
    let Object::Memory(vmo) = object else {
        return Err(Error::WrongType);
    };
    let access = map_access(&vmo, have, flags & !MAP_REPLACE)?;
    if !offset.is_multiple_of(PAGE_SIZE) || !len.is_multiple_of(PAGE_SIZE) {
        return Err(Error::Invalid);
    }
    match offset.checked_add(len) {
        Some(end) if end <= vmo.size() => {}
        _ => return Err(Error::Invalid),
    }
    // The address space checks `addr` and the range in user space, an empty range, a
    // fill-on-touch object mapped in part, and what is there.
    let removed = process.space().map_range(
        addr,
        &vmo,
        offset / PAGE_SIZE,
        len / PAGE_SIZE,
        access,
        flags & MAP_REPLACE != 0,
    )?;
    // After the lock is released: a record replaced may hold its object's last reference.
    drop(removed);
    drop(vmo);
    Ok(0)
}

/// `vm_unmap(addr, len)`: takes the pages of `addr..addr + len` out of every memory-object
/// mapping of the caller's own
/// ([`AddressSpace::unmap_range`](crate::mm::vmm::AddressSpace::unmap_range), invariant
/// M13); pages of the range that nothing maps are no error. Returns 0. `Invalid`, with
/// nothing changed, if the range is not page aligned, is empty, does not lie in user space,
/// holds a page the program was loaded with, or holds part of a fill-on-touch mapping and
/// not all of it; `NoMemory`, with nothing changed, if the job has no room for the record
/// of what is left of a mapping the range lies inside. Needs no handle: the range is the
/// caller's own memory, and only what the caller mapped is taken.
pub(super) fn vm_unmap(addr: u64, len: u64) -> Result<u64, Error> {
    let process = sched::current_process().ok_or(Error::Invalid)?;
    let removed = process.space().unmap_range(addr, len)?;
    // After the lock is released: a record may hold its object's last reference.
    drop(removed);
    Ok(0)
}

/// `vm_protect(addr, len)`: takes write away from every page of `addr..addr + len` of the
/// caller's address space, for good
/// ([`AddressSpace::protect_range`](crate::mm::vmm::AddressSpace::protect_range), invariant
/// M14); read and execute stay. Returns 0. `Invalid`, with nothing changed, unless the range
/// is page aligned, not empty and in user space, every page of it is mapped, and none lies
/// in a fill-on-touch mapping; `NoMemory`, with nothing changed, if the job has no room for
/// the record of a part that stays writable. Needs no handle and no right: it only takes
/// away, from the caller's own memory. No call gives write back.
pub(super) fn vm_protect(addr: u64, len: u64) -> Result<u64, Error> {
    let process = sched::current_process().ok_or(Error::Invalid)?;
    process.space().protect_range(addr, len)?;
    Ok(0)
}

/// `vmo_unmap(addr)`: removes the memory-object mapping that starts at `addr` from the
/// caller's address space: the whole object as `vmo_map` mapped it, the pages
/// `vmo_map_range` mapped, or the part of either that the range calls left (one record:
/// invariant M13). Returns 0; `Invalid` if no mapping of the caller's own starts there (a
/// page the program was loaded with is never unmapped).
pub(super) fn vmo_unmap(addr: u64) -> Result<u64, Error> {
    let process = sched::current_process().ok_or(Error::Invalid)?;
    let addr = VirtAddr::try_new(addr).map_err(|_| Error::Invalid)?;
    let vmo = process
        .space()
        .unmap_object(addr)
        .map_err(|_| Error::Invalid)?;
    // After the lock is released: this may be the object's last reference.
    drop(vmo);
    Ok(0)
}

/// `vm_give_back(addr, len)`: gives the touched pages of `addr..addr + len` of the caller's
/// address space back to the system (see `sumi_abi::SYS_VM_GIVE_BACK` and
/// [`AddressSpace::give_back`](crate::mm::vmm::AddressSpace::give_back)): the frames are
/// freed and the job that made the object is charged that many fewer. Returns 0. `Invalid`,
/// with nothing changed, unless the range is page aligned, not empty, in user space and
/// wholly inside one mapping of a fill-on-touch memory object. Needs no handle: the range
/// is the caller's own memory, and only its own job is charged less.
///
/// Takes the address-space lock (interrupts on, nothing else held: L6.8) for the whole
/// range, with a check for a kill of the thread every 512 pages.
pub(super) fn vm_give_back(addr: u64, len: u64) -> Result<u64, Error> {
    let process = sched::current_process().ok_or(Error::Invalid)?;
    // Before `VirtAddr::new`, which takes canonical addresses only: the range lies in user
    // space. The address space checks the rest.
    match addr.checked_add(len) {
        Some(end) if end <= USER_TOP && len != 0 => {}
        _ => return Err(Error::Invalid),
    }
    process.space().give_back(VirtAddr::new(addr), len)?;
    Ok(0)
}

/// `framebuffer_claim(fb, out)`: claims the screen through the framebuffer `fb`
/// ([`Framebuffer::claim`](crate::object::framebuffer::Framebuffer::claim)), writes its
/// description to `out` (a [`FramebufferInfo`] image) and returns the claimed memory object's
/// handle, with [`FRAMEBUFFER_MEMORY_RIGHTS`].
///
/// Order of checks: `fb` (`BadHandle`, `WrongType`, `AccessDenied` without `WRITE`: ruling
/// F23); `out` not writable user memory (`Fault`); a live claim (`Busy`); no room in the job
/// (`NoMemory`). The commit point is the handle's insertion: if writing `out` faults first
/// (another thread unmapped it meanwhile), or the handle table is full, the object is dropped
/// here, with no lock held, which takes the screen back.
pub(super) fn framebuffer_claim(fb: u64, out: u64) -> Result<u64, Error> {
    let h = handle_arg(fb)?;
    let process = sched::current_process().ok_or(Error::BadHandle)?;
    let fb = lookup(
        &process.handles.lock(),
        h,
        rights::WRITE,
        |object| match object {
            Object::Framebuffer(fb) => Some(fb),
            _ => None,
        },
    )?;
    let len = size_of::<FramebufferInfo>() as u64;
    check_user_writable(&process.space(), out, len)?;
    let (vmo, info) = fb.claim(&process.job)?;
    copy_to_user(out, &info.to_bytes())?;
    // The table gets a clone, so a failed insert frees nothing under the lock; `vmo` (the last
    // reference then) is dropped after it.
    let h = process
        .handles
        .lock()
        .insert(Object::Memory(vmo.clone()), FRAMEBUFFER_MEMORY_RIGHTS);
    drop(vmo);
    Ok(h?.0)
}
