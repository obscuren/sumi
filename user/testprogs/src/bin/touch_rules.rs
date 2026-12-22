//! Exercises fill-on-touch memory objects (`vmo_create_on_touch`) through the system calls.
//! Exits with 0 if every rule held, otherwise with the number of the first check that failed.
//! Its bootstrap names its part:
//!
//! - `debug_log`, `job` (its own job, with `MANAGE`), `self_elf` (this program's image) and
//!   `log_source`: the rules ([`rules`]): sizes, charging by touch, what never leaves the
//!   process, mapping over it, unmapping it, and every system call output into a page that was
//!   never touched. Logs `touch_rules: rules held`.
//! - `give_back_job` (its own job, with `MANAGE`): handing touched pages back
//!   ([`give_back`], `vm_give_back`): what is freed and reads as zeros, what is refused,
//!   every mapping of the object, and a stack.
//! - `budget_job` (its own job, with `MANAGE`, capped in frames): what a system call's fill
//!   does when the job has no frame left ([`budget`]): `NoMemory`, and nothing changed.
//! - `target_ready` (a channel end): maps a fill-on-touch object, touches part of it, says so
//!   and idles until killed ([`target`]).
//! - `target` (that process, with `INSPECT`), `ready` (the channel's other end) and `job` (the
//!   job of both): reads the target's memory as a debugger would ([`debugger`]).
//!
//! What must kill the program (a touch over the job's budget, a write through a read-only
//! mapping) is `touch_hog`'s.
#![no_std]
#![no_main]

use sumi_abi::layout::ON_TOUCH_MAX;
use sumi_rt::{
    Error, Handle, MAP_EXEC, MAP_WRITE, MsgInfo, Packet, ProcessStatus, SIG_EXITED, STATUS_EXITED,
    STATUS_RUNNING, SpawnArgs, WAIT_FOREVER, bootstrap, channel_create, channel_create_raw,
    channel_read, channel_read_blocking, channel_read_raw, channel_write, channel_write_raw,
    debug_write, futex_wait_raw, handle_close, handle_duplicate, job_create_raw, job_info,
    job_info_raw, job_list_raw, job_usage, job_usage_raw, log_panic_report_raw, log_read_raw,
    log_reader_create, port_create, port_queue, port_wait, port_wait_raw, process_kill,
    process_read_memory, process_read_memory_raw, process_status_raw, random_get_raw, rights,
    spawn, spawn_raw, stream_create, stream_create_raw, stream_peek_raw, stream_read,
    stream_read_raw, stream_write, stream_write_raw, thread_self, thread_status_raw, touch_stack,
    vm_give_back, vmo_create, vmo_create_on_touch, vmo_map, vmo_read, vmo_read_raw, vmo_unmap,
    vmo_write, vmo_write_raw, wait_one, yield_now,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

const PAGE: u64 = 4096;

/// Free user addresses for the mappings: below every zone a position-independent program
/// uses (its image is at 1 TiB or above, `sumi_abi::layout`). Each starts a 2 MiB range of its own,
/// so that the pages of one mapping share one page table and no other mapping's.
const A: u64 = 0x1000_0000;
const B: u64 = 0x2000_0000;
const B2: u64 = 0x2800_0000;
const C: u64 = 0x3000_0000;
const D: u64 = 0x4000_0000;
/// Where [`target`] maps its object.
const T: u64 = 0x5000_0000;
/// The end of user space (`sumi_elf::USER_TOP`): the last page ends here.
const USER_TOP: u64 = 0x0000_8000_0000_0000;

fn peek(addr: u64) -> u8 {
    // SAFETY: callers pass an address inside a live readable mapping.
    unsafe { core::ptr::read_volatile(addr as *const u8) }
}

fn poke(addr: u64, value: u8) {
    // SAFETY: callers pass an address inside a live writable mapping.
    unsafe { core::ptr::write_volatile(addr as *mut u8, value) }
}

fn peek_u64(addr: u64) -> u64 {
    // SAFETY: callers pass an 8-aligned address inside a live readable mapping.
    unsafe { core::ptr::read_volatile(addr as *const u64) }
}

/// The frames the job `job` is charged, or `u64::MAX` if it cannot be asked.
fn frames(job: Handle) -> u64 {
    job_usage(job).map_or(u64::MAX, |u| u.frames)
}

/// The byte [`target`] writes at offset `i` of its touched page.
fn pattern(i: u64) -> u8 {
    (i * 7 + 3) as u8
}

/// Hands out the pages of a fill-on-touch mapping one by one, each never touched before.
struct Fresh {
    next: u64,
}

impl Fresh {
    fn page(&mut self) -> u64 {
        let p = self.next;
        self.next += PAGE;
        p
    }
}

/// What every copy of this program touches of its stack first: more than anything it does
/// afterwards reaches below `main`.
const REACH: usize = 8 << 10;

#[unsafe(no_mangle)]
fn main() -> i64 {
    // Rule E1 (docs/invariants.md): this program counts its job's frames exactly, and runs
    // one copy with its job at its cap. A stack is charged a page at a time, as it is first
    // touched (invariant M10): the stack is touched here, before any count, so that no later
    // call is charged a stack page (or killed for one) in the middle of a count.
    touch_stack(REACH);
    let mut boot = bootstrap();
    if let Some(job) = boot.take("budget_job") {
        return budget(job);
    }
    if let Some(job) = boot.take("give_back_job") {
        return give_back(job);
    }
    if let Some(ready) = boot.take("target_ready") {
        return target(ready);
    }
    if let Some(process) = boot.take("target") {
        let (Some(ready), Some(job)) = (boot.take("ready"), boot.take("job")) else {
            return 100;
        };
        return debugger(process, ready, job);
    }
    let (Some(log), Some(job), Some(elf), Some(source)) = (
        boot.take("debug_log"),
        boot.take("job"),
        boot.take("self_elf"),
        boot.take("log_source"),
    ) else {
        return 100;
    };
    let failed = rules(job, elf, source);
    if failed == 0 {
        let _ = debug_write(log, "touch_rules: rules held\n");
    }
    failed
}

fn rules(job: Handle, elf: Handle, source: Handle) -> i64 {
    let mut one = [0u8; 1];

    // create_sizes: 0 and more than the limit are Invalid; the limit itself is fine, and
    // charges no frame; a size rounds up to whole pages.
    check!(1, vmo_create_on_touch(0) == Err(Error::Invalid));
    check!(
        2,
        vmo_create_on_touch(ON_TOUCH_MAX + 1) == Err(Error::Invalid)
    );
    check!(3, vmo_create_on_touch(u64::MAX) == Err(Error::Invalid));
    let before = frames(job);
    let Ok(big) = vmo_create_on_touch(ON_TOUCH_MAX) else {
        return 4;
    };
    check!(5, frames(job) == before);
    check!(6, handle_close(big).is_ok());
    let Ok(two) = vmo_create_on_touch(5000) else {
        return 7;
    };
    check!(8, vmo_read(two, 8191, &mut one) == Ok(()) && one[0] == 0);
    check!(9, vmo_read(two, 8192, &mut one) == Err(Error::Invalid));
    check!(10, handle_close(two).is_ok() && frames(job) == before);

    // charges_only_touched: mapping a 1 MiB object charges no frame; the first touch makes
    // the page tables for the range and one page; from then on each new page touched (read
    // or written) is one frame, and a page touched again is none.
    let Ok(h) = vmo_create_on_touch(1 << 20) else {
        return 11;
    };
    let unmapped = frames(job);
    check!(12, vmo_map(h, A, MAP_WRITE) == Ok(A));
    check!(13, frames(job) == unmapped);
    check!(14, peek(A) == 0);
    let tables = frames(job);
    check!(15, tables > unmapped && tables <= unmapped + 4);
    poke(A + 5 * PAGE, 0x55);
    check!(16, peek(A + 6 * PAGE + 123) == 0);
    poke(A + 200 * PAGE + 4095, 0x77);
    check!(17, frames(job) == tables + 3);
    check!(
        18,
        peek(A + 5 * PAGE) == 0x55 && peek(A + 200 * PAGE + 4095) == 0x77
    );
    check!(19, peek(A + 5 * PAGE + 1) == 0 && frames(job) == tables + 3);

    // reads_untouched_as_zero: vmo_read of pages never touched gives zeros and charges
    // nothing; it sees what a touch wrote; vmo_write fills the pages it writes (charged), and
    // memory sees them at the next touch without a further charge.
    let mut buf = [0xaau8; 64];
    let f = frames(job);
    check!(20, vmo_read(h, 10 * PAGE + 4064, &mut buf) == Ok(()));
    check!(21, vmo_read(h, 11 * PAGE - 32, &mut buf) == Ok(()));
    check!(22, buf == [0; 64] && frames(job) == f);
    check!(
        23,
        vmo_read(h, 5 * PAGE, &mut one) == Ok(()) && one[0] == 0x55
    );
    check!(
        24,
        vmo_write(h, 20 * PAGE + 4090, b"across a page") == Ok(())
    );
    check!(25, frames(job) == f + 2);
    check!(
        26,
        peek(A + 20 * PAGE + 4090) == b'a' && peek(A + 21 * PAGE + 1) == b'a'
    );
    check!(27, frames(job) == f + 2);
    // Past the end: Invalid, as for any object.
    check!(
        28,
        vmo_write(h, (1 << 20) - 1, b"xy") == Err(Error::Invalid)
    );

    // never_leaves: the handle has no TRANSFER and cannot get it, so no message carries it;
    // it is never executable, whatever is asked.
    let Ok((ca, cb)) = channel_create() else {
        return 30;
    };
    check!(
        31,
        channel_write(ca, b"x", &[h]) == Err(Error::AccessDenied)
    );
    // Nor does a new process get it (Task 1 review m5): a spawn with the handle in its list
    // is refused whole, and every handle stays here.
    check!(
        150,
        spawn(job, elf, None, &[h], b"mem\0", "touch_child", None, &[]).err()
            == Some(Error::AccessDenied)
    );
    check!(32, vmo_map(h, B, MAP_EXEC) == Err(Error::Invalid));
    check!(
        33,
        handle_duplicate(h, rights::TRANSFER) == Err(Error::AccessDenied)
    );
    check!(
        34,
        handle_duplicate(h, rights::READ | rights::TRANSFER) == Err(Error::AccessDenied)
    );
    check!(
        35,
        handle_duplicate(h, rights::EXECUTE) == Err(Error::AccessDenied)
    );
    let Ok(dup) = handle_duplicate(h, rights::READ | rights::MAP) else {
        return 36;
    };
    check!(37, vmo_map(dup, B, MAP_WRITE) == Err(Error::AccessDenied));
    check!(38, vmo_map(dup, B, MAP_EXEC) == Err(Error::Invalid));
    // Nothing moved: the handle is still this process's, and the message was not sent.
    check!(
        39,
        vmo_read(h, 5 * PAGE, &mut one) == Ok(()) && one[0] == 0x55
    );
    let mut info = MsgInfo::default();
    check!(
        40,
        channel_read(cb, &mut buf, &mut [], &mut info) == Err(Error::ShouldWait)
    );

    // map_over_untouched_refused: a page of the mapping that was never touched is still
    // mapped as far as vmo_map goes.
    let Ok(other) = vmo_create(PAGE) else {
        return 41;
    };
    check!(42, vmo_map(other, A + 100 * PAGE, 0) == Err(Error::Invalid));
    check!(43, vmo_map(other, A + 255 * PAGE, 0) == Err(Error::Invalid));
    check!(44, vmo_map(other, A + 5 * PAGE, 0) == Err(Error::Invalid));
    check!(45, vmo_map(other, A + 256 * PAGE, 0) == Ok(A + 256 * PAGE));
    check!(46, vmo_unmap(A + 256 * PAGE) == Ok(()));
    let Ok(wide) = vmo_create_on_touch(2 << 20) else {
        return 47;
    };
    check!(
        48,
        vmo_map(wide, A - (1 << 20), MAP_WRITE) == Err(Error::Invalid)
    );
    check!(
        49,
        handle_close(wide).is_ok() && handle_close(other).is_ok()
    );
    // The page is still the object's: a touch fills it.
    poke(A + 100 * PAGE, 9);
    check!(
        50,
        vmo_read(h, 100 * PAGE, &mut one) == Ok(()) && one[0] == 9
    );

    // write_then_touch_then_unmap: the object has a page the mapping never saw, the mapping
    // has pages, most of the range has none; unmapping takes whatever is there.
    let Ok(t) = vmo_create_on_touch(16 * PAGE) else {
        return 51;
    };
    check!(52, vmo_write(t, 3 * PAGE, b"three") == Ok(()));
    check!(53, vmo_map(t, B, MAP_WRITE) == Ok(B));
    poke(B + 5 * PAGE, 0x15);
    check!(54, peek(B + 3 * PAGE) == b't');
    check!(55, vmo_unmap(B) == Ok(()));
    check!(56, vmo_unmap(B) == Err(Error::Invalid));
    // The pages stay the object's: mapped again, they are there.
    check!(57, vmo_map(t, B, MAP_WRITE) == Ok(B));
    check!(
        58,
        peek(B + 5 * PAGE) == 0x15 && peek(B + 3 * PAGE + 4) == b'e'
    );

    // mapped_twice: one object at two places; a page filled through one is the same page
    // through the other, charged once; each unmap takes what its own range holds.
    check!(59, vmo_map(t, B2, 0) == Ok(B2));
    let f = frames(job);
    poke(B + PAGE, 0x21);
    check!(60, peek(B2 + PAGE) == 0x21);
    check!(61, peek(B2 + 2 * PAGE) == 0);
    check!(62, frames(job) == f + 2);
    poke(B + 2 * PAGE, 0x22);
    check!(63, peek(B2 + 2 * PAGE) == 0x22);
    check!(64, vmo_write(t, 7 * PAGE, b"seven") == Ok(()));
    check!(65, peek(B2 + 7 * PAGE) == b's' && frames(job) == f + 3);
    check!(66, vmo_unmap(B) == Ok(()));
    check!(67, peek(B2 + PAGE) == 0x21 && peek(B2 + 5 * PAGE) == 0x15);
    check!(68, vmo_unmap(B2) == Ok(()));
    check!(69, vmo_unmap(B2) == Err(Error::Invalid));
    // Closing the last handle gives back the five pages it had (1, 2, 3, 5 and 7).
    let f = frames(job);
    check!(70, handle_close(t).is_ok() && frames(job) + 5 == f);

    // A read-only mapping: a read fills it, but a system call's write there is Fault, to a
    // page that is present and to one that is not, and charges nothing. A system call's read
    // from a page never touched fills it.
    let Ok(r) = vmo_create_on_touch(8 * PAGE) else {
        return 71;
    };
    check!(72, vmo_map(r, D, 0) == Ok(D));
    check!(73, peek(D) == 0);
    let f = frames(job);
    check!(74, random_get_raw(D, 16) == Error::Fault as i64);
    check!(75, random_get_raw(D + PAGE, 16) == Error::Fault as i64);
    check!(
        76,
        vmo_read_raw(h, 0, D + 2 * PAGE, 8) == Error::Fault as i64
    );
    check!(77, frames(job) == f && peek(D) == 0);
    // One frame for the page read from, one for the object's page written to.
    check!(78, vmo_write_raw(h, 30 * PAGE, D + 3 * PAGE, 8) == 0);
    check!(79, frames(job) == f + 2);
    check!(80, vmo_unmap(D) == Ok(()) && handle_close(r).is_ok());

    // every_output_into_an_untouched_page: each call writes (or reads) at the start of a page
    // of the arena that was never touched, and succeeds as if the page had been there.
    let Ok(arena) = vmo_create_on_touch(64 * PAGE) else {
        return 81;
    };
    check!(82, vmo_map(arena, C, MAP_WRITE) == Ok(C));
    let mut fresh = Fresh { next: C };

    // channel_create, stream_create: the two handles.
    let p = fresh.page();
    check!(83, channel_create_raw(p) == 0);
    let (a, b) = (Handle(peek_u64(p)), Handle(peek_u64(p + 8)));
    check!(84, a.0 != 0 && b.0 != 0 && a != b);
    let p = fresh.page();
    check!(85, stream_create_raw(0, p) == 0);
    let (s0, s1) = (Handle(peek_u64(p)), Handle(peek_u64(p + 8)));
    check!(86, s0.0 != 0 && s1.0 != 0);

    // random_get: one frame for one page, two for a copy across two.
    let f = frames(job);
    let p = fresh.page();
    check!(87, random_get_raw(p, 64) == 64 && frames(job) == f + 1);
    check!(88, (0..64).any(|i| peek(p + i) != 0));
    let (p, _) = (fresh.page(), fresh.page());
    check!(89, random_get_raw(p + PAGE - 8, 16) == 16);
    check!(90, frames(job) == f + 3);

    // job_usage, job_info, job_list.
    // (The usage is taken before the page it is written to is filled, or after.)
    let (f, p) = (frames(job), fresh.page());
    check!(91, job_usage_raw(job, p) == 0);
    check!(100, (f..=f + 1).contains(&peek_u64(p + 8)));
    let p = fresh.page();
    check!(92, job_info_raw(job, p) == 0 && peek_u64(p + 8) != 0);
    let p = fresh.page();
    check!(93, job_list_raw(job, p, 8) >= 1 && peek_u64(p) != 0);

    // vmo_read into it, vmo_write from it (zeros).
    let p = fresh.page();
    check!(94, vmo_read_raw(h, 5 * PAGE, p, 1) == 0 && peek(p) == 0x55);
    poke(A + 40 * PAGE, 0x40);
    let p = fresh.page();
    check!(
        95,
        vmo_write_raw(h, 40 * PAGE, p, 16) == 0 && peek(A + 40 * PAGE) == 0
    );

    // channel_read: the bytes, the handles and the info, each into a page of its own.
    let Ok(sent) = handle_duplicate(s0, rights::WRITE | rights::TRANSFER) else {
        return 96;
    };
    check!(97, channel_write(a, b"hello", &[sent]) == Ok(()));
    let (bytes, handles, info_at) = (fresh.page(), fresh.page(), fresh.page());
    check!(
        98,
        channel_read_raw(b, bytes, PAGE, handles, 1, info_at) == 0
    );
    check!(99, peek(bytes) == b'h' && peek(bytes + 4) == b'o');
    check!(101, peek_u64(handles) != 0);
    // SAFETY: the kernel wrote a `MsgInfo` at the start of this page, which is mapped
    // readable and aligned for it.
    let got = unsafe { core::ptr::read_volatile(info_at as *const MsgInfo) };
    check!(102, got.bytes == 5 && got.handles == 1);
    // The sizes of a message that does not fit, too.
    check!(103, channel_write(a, b"0123456789", &[]) == Ok(()));
    let info_at = fresh.page();
    check!(
        104,
        channel_read_raw(b, buf.as_mut_ptr() as u64, 1, 0, 0, info_at) == Error::Invalid as i64
    );
    // SAFETY: as above.
    let got = unsafe { core::ptr::read_volatile(info_at as *const MsgInfo) };
    check!(105, got.bytes == 10 && got.handles == 0);
    check!(106, channel_read(b, &mut buf, &mut [], &mut info) == Ok(()));
    // channel_write: the bytes from it (zeros); the handle list from it names handle 0.
    let p = fresh.page();
    check!(107, channel_write_raw(a, p, 8, 0, 0) == 0);
    buf = [0xaa; 64];
    check!(108, channel_read(b, &mut buf, &mut [], &mut info) == Ok(()));
    check!(109, info.bytes == 8 && buf[..8] == [0; 8]);
    let p = fresh.page();
    check!(
        110,
        channel_write_raw(a, buf.as_ptr() as u64, 1, p, 1) == Error::BadHandle as i64
    );

    // port_wait: the packet; port_queue: a packet read from it (zeros).
    let Ok(port) = port_create() else {
        return 111;
    };
    let packet = Packet {
        key: 7,
        ..Packet::default()
    };
    check!(112, port_queue(port, &packet) == Ok(()));
    let p = fresh.page();
    check!(113, port_wait_raw(port, 0, p) == 0 && peek_u64(p) == 7);
    let p = fresh.page();
    // SAFETY: the page is mapped readable (it reads as zeros until touched), aligned for a
    // `Packet`, and nothing writes it.
    check!(
        114,
        port_queue(port, unsafe { &*(p as *const Packet) }) == Ok(())
    );
    check!(115, port_wait(port, 0).is_ok_and(|got| got.key == 0));

    // stream_peek and stream_read into it; stream_write from it (zeros); a read across two pages.
    check!(116, stream_write(s0, b"stream") == Ok(6));
    let p = fresh.page();
    check!(151, stream_peek_raw(s1, p, 100) == 6 && peek(p) == b's');
    let p = fresh.page();
    check!(117, stream_read_raw(s1, p, 100) == 6 && peek(p) == b's');
    let p = fresh.page();
    check!(118, stream_write_raw(s0, p, 32) == 32);
    buf = [0xaa; 64];
    check!(
        119,
        stream_read(s1, &mut buf) == Ok(32) && buf[..32] == [0; 32]
    );
    let (p, _) = (fresh.page(), fresh.page());
    check!(120, stream_write_raw(s0, A + 5 * PAGE, 8192) == 8192);
    check!(121, stream_read_raw(s1, p, 8192) == 8192 && peek(p) == 0x55);

    // futex_wait: the word in it reads 0.
    let p = fresh.page();
    check!(122, futex_wait_raw(p, 1, 0) == Error::ValueChanged as i64);
    let p = fresh.page();
    check!(123, futex_wait_raw(p, 0, 0) == Error::TimedOut as i64);

    // spawn: the new process's handle; process_status and thread_status: the status.
    let name = b"touch_child";
    let p = fresh.page();
    let args = SpawnArgs {
        job: job.0,
        elf_vmo: elf.0,
        handles: core::ptr::null(),
        nhandles: 0,
        names: core::ptr::null(),
        names_len: 0,
        identity: core::ptr::null(),
        name: name.as_ptr(),
        name_len: name.len() as u32,
        out_process: p as *mut u64,
        startup: core::ptr::null(),
        startup_len: 0,
        interp_vmo: 0,
        cmdline: core::ptr::null(),
        cmdline_len: 0,
    };
    check!(124, spawn_raw(&args as *const SpawnArgs as u64) > 0);
    let child = Handle(peek_u64(p));
    check!(125, child.0 != 0);
    // Without a part to play it exits with 100 at once.
    check!(
        126,
        wait_one(child, SIG_EXITED, WAIT_FOREVER).is_ok_and(|s| s & SIG_EXITED != 0)
    );
    let p = fresh.page();
    check!(127, process_status_raw(child, p) == 0);
    // SAFETY: the kernel wrote a `ProcessStatus` at the start of this page, which is mapped
    // readable and aligned for it.
    let status = unsafe { core::ptr::read_volatile(p as *const ProcessStatus) };
    check!(128, status.state == STATUS_EXITED && status.code == 100);
    let Ok(me) = thread_self() else {
        return 129;
    };
    let p = fresh.page();
    check!(130, thread_status_raw(me.handle(), p) == 0);
    // SAFETY: as above.
    let status = unsafe { core::ptr::read_volatile(p as *const ProcessStatus) };
    check!(131, status.state == STATUS_RUNNING);

    // job_create: the limits read from it (zeros, whatever the kernel makes of them).
    let p = fresh.page();
    let made = job_create_raw(job, p, 0);
    check!(132, made != Error::Fault as i64);
    if let Ok(made) = u64::try_from(made) {
        check!(133, handle_close(Handle(made)).is_ok());
    }

    // log_read and log_panic_report: the records, the report.
    let Ok(reader) = log_reader_create(source) else {
        return 134;
    };
    let p = fresh.page();
    check!(135, log_read_raw(reader, p, PAGE) > 0);
    let p = fresh.page();
    check!(136, log_panic_report_raw(source, p, PAGE) >= 0);

    // Each page was filled where a call used it, and only there: the rest of the arena is
    // not charged.
    let used = (fresh.next - C) / PAGE;
    check!(137, used < 64);
    let f = frames(job);
    check!(138, handle_close(arena).is_ok() && vmo_unmap(C) == Ok(()));
    let freed = f - frames(job);
    // Exactly the pages handed out (31 here), less the one `job_create` was refused before
    // it read (check 132): a frame a page. (The page tables under the arena stay until the
    // address space is dropped, invariant M11.)
    check!(139, freed + u64::from(made < 0) == used);

    // top_of_user_space: a mapping may end exactly at the top of user space, whose end is
    // not an address at all; mapping there, touching, and unmapping all work, for an
    // ordinary object and for a fill-on-touch one.
    let Ok(last) = vmo_create(PAGE) else {
        return 140;
    };
    check!(
        141,
        vmo_map(last, USER_TOP - PAGE, MAP_WRITE) == Ok(USER_TOP - PAGE)
    );
    poke(USER_TOP - 1, 0x71);
    check!(142, vmo_unmap(USER_TOP - PAGE) == Ok(()));
    check!(143, handle_close(last).is_ok());
    // The program's stack ends one page below the top: only the last page is free.
    let Ok(last) = vmo_create_on_touch(PAGE) else {
        return 144;
    };
    check!(
        145,
        vmo_map(last, USER_TOP - PAGE, MAP_WRITE) == Ok(USER_TOP - PAGE)
    );
    // An output that ends at the very top, into the page while it is untouched.
    check!(146, random_get_raw(USER_TOP - 8, 8) == 8);
    poke(USER_TOP - 1, 0x72);
    check!(
        147,
        peek(USER_TOP - PAGE) == 0 && vmo_unmap(USER_TOP - PAGE) == Ok(())
    );
    check!(148, vmo_read(last, PAGE - 1, &mut one) == Ok(()));
    check!(149, one[0] == 0x72 && handle_close(last).is_ok());
    0
}

/// The byte [`give_back`] writes in page `i` of a mapping, at offset `i` of the page.
fn mark(i: u64) -> u8 {
    0xa0 + i as u8
}

/// Handing touched pages back (`vm_give_back`; invariants M8 and J1): the frames go back to
/// the job at once and exactly, the pages read as zeros and cost a frame again when touched,
/// every mapping of the object lets go of them, and any range that is not wholly inside one
/// fill-on-touch mapping is refused with nothing changed. Checks from 400.
///
/// Rule E1: one thread, its stack touched in `main`; every count is taken between two calls
/// of this function's own.
fn give_back(job: Handle) -> i64 {
    let mut one = [0xffu8; 1];

    // give_back_frees_and_zeroes: touch 8 pages, each with a mark; give the middle 4 back.
    let Ok(h) = vmo_create_on_touch(16 * PAGE) else {
        return 400;
    };
    check!(401, vmo_map(h, A, MAP_WRITE) == Ok(A));
    for i in 0..8 {
        poke(A + i * PAGE + i, mark(i));
    }
    let full = frames(job);
    check!(402, vm_give_back(A + 2 * PAGE, 4 * PAGE) == Ok(()));
    // Exactly the 4 frames, at once.
    check!(403, frames(job) + 4 == full);
    // The object has no such page any more: a read of it gives zeros and charges nothing.
    check!(404, vmo_read(h, 3 * PAGE + 3, &mut one) == Ok(()));
    check!(405, one[0] == 0 && frames(job) + 4 == full);
    // In memory the 4 read as zeros, and each costs a frame again.
    check!(406, peek(A + 2 * PAGE + 2) == 0 && frames(job) + 3 == full);
    for i in 3..6 {
        check!(407, peek(A + i * PAGE + i) == 0);
    }
    check!(408, frames(job) == full);
    // The outer 4 keep their marks.
    for i in [0, 1, 6, 7] {
        check!(409, peek(A + i * PAGE + i) == mark(i));
    }
    // A page that came back holds what is written now, in memory and in the object.
    poke(A + 4 * PAGE + 9, 0x4d);
    check!(410, vmo_read(h, 4 * PAGE + 9, &mut one) == Ok(()));
    check!(411, one[0] == 0x4d && frames(job) == full);
    // A page given back and then written through the object is one frame again.
    check!(412, vm_give_back(A + 5 * PAGE, PAGE) == Ok(()));
    check!(413, frames(job) + 1 == full);
    check!(414, vmo_write(h, 5 * PAGE + 1, &[0x5e]) == Ok(()));
    check!(415, frames(job) == full && peek(A + 5 * PAGE + 1) == 0x5e);
    check!(416, peek(A + 5 * PAGE + 5) == 0 && frames(job) == full);
    for i in 2..5 {
        poke(A + i * PAGE + i, mark(i));
    }
    poke(A + 5 * PAGE + 5, mark(5));
    poke(A + 5 * PAGE + 1, 0);
    poke(A + 4 * PAGE + 9, 0);

    // give_back_refusals: each is `Invalid` and changes nothing. A second fill-on-touch
    // mapping right after the first, an ordinary object's mapping, and a free address.
    let (Ok(next), Ok(plain)) = (vmo_create_on_touch(16 * PAGE), vmo_create(2 * PAGE)) else {
        return 420;
    };
    check!(
        421,
        vmo_map(next, A + 16 * PAGE, MAP_WRITE) == Ok(A + 16 * PAGE)
    );
    check!(422, vmo_map(plain, B, MAP_WRITE) == Ok(B));
    poke(A + 15 * PAGE, 0x15);
    poke(A + 16 * PAGE, 0x16);
    poke(A + 31 * PAGE, 0x31);
    poke(B, 0xb0);
    poke(B + PAGE, 0xb1);
    let before = frames(job);
    let invalid = Err(Error::Invalid);
    // Not page aligned: the address, the length.
    check!(423, vm_give_back(A + 1, PAGE) == invalid);
    check!(424, vm_give_back(A, PAGE + 1) == invalid);
    check!(425, vm_give_back(A, 100) == invalid);
    // No length.
    check!(426, vm_give_back(A, 0) == invalid);
    // The end overflows, or passes the top of user space.
    check!(427, vm_give_back(A, 0u64.wrapping_sub(PAGE)) == invalid);
    check!(
        428,
        vm_give_back(0u64.wrapping_sub(PAGE), 2 * PAGE) == invalid
    );
    check!(429, vm_give_back(USER_TOP - PAGE, 2 * PAGE) == invalid);
    check!(430, vm_give_back(A, USER_TOP) == invalid);
    // A kernel address.
    check!(431, vm_give_back(0xFFFF_8000_0000_0000, PAGE) == invalid);
    check!(432, vm_give_back(0xFFFF_FFFF_8000_0000, PAGE) == invalid);
    // Across two mappings, though both are fill-on-touch and they touch.
    check!(433, vm_give_back(A + 15 * PAGE, 2 * PAGE) == invalid);
    check!(434, vm_give_back(A, 32 * PAGE) == invalid);
    // Partly outside the mapping: past its end, before its start.
    check!(435, vm_give_back(A + 31 * PAGE, 2 * PAGE) == invalid);
    check!(436, vm_give_back(A - PAGE, 2 * PAGE) == invalid);
    // An ordinary object's mapping.
    check!(437, vm_give_back(B, PAGE) == invalid);
    check!(438, vm_give_back(B, 2 * PAGE) == invalid);
    // Nothing mapped there; and a page of the program's own image.
    check!(439, vm_give_back(C, PAGE) == invalid);
    let image = (&raw const MARKED).addr() as u64 & !(PAGE - 1);
    check!(440, vm_give_back(image, PAGE) == invalid);
    // Nothing changed: not a frame, not a byte.
    check!(441, frames(job) == before);
    for i in 0..8 {
        check!(442, peek(A + i * PAGE + i) == mark(i));
    }
    check!(
        443,
        peek(A + 15 * PAGE) == 0x15 && peek(A + 16 * PAGE) == 0x16
    );
    check!(444, peek(A + 31 * PAGE) == 0x31);
    check!(445, peek(B) == 0xb0 && peek(B + PAGE) == 0xb1);
    // SAFETY: a read of this program's own static.
    check!(
        446,
        unsafe { core::ptr::read_volatile(&raw const MARKED) } == 0x5a5a_5a5a
    );
    check!(447, frames(job) == before);
    // Each mapping whole, and each side of the border on its own, is fine.
    check!(448, vm_give_back(A + 15 * PAGE, PAGE) == Ok(()));
    check!(449, vm_give_back(A + 16 * PAGE, PAGE) == Ok(()));
    check!(450, frames(job) + 2 == before);
    check!(451, vm_give_back(A + 16 * PAGE, 16 * PAGE) == Ok(()));
    check!(452, frames(job) + 3 == before);
    check!(
        453,
        vmo_unmap(A + 16 * PAGE) == Ok(()) && handle_close(next).is_ok()
    );
    check!(454, vmo_unmap(B) == Ok(()) && handle_close(plain).is_ok());

    // give_back_twice_is_harmless: pages that are not there cost nothing to give back,
    // whether they were given back before or never touched.
    let before = frames(job);
    check!(460, vm_give_back(A + 2 * PAGE, 4 * PAGE) == Ok(()));
    check!(461, frames(job) + 4 == before);
    check!(462, vm_give_back(A + 2 * PAGE, 4 * PAGE) == Ok(()));
    check!(463, frames(job) + 4 == before);
    // Never touched (pages 8 to 14), and a range of both kinds.
    check!(464, vm_give_back(A + 8 * PAGE, 7 * PAGE) == Ok(()));
    check!(465, vm_give_back(A + PAGE, 6 * PAGE) == Ok(()));
    check!(466, frames(job) + 6 == before);
    // The whole mapping, twice: pages 0 and 7 were left.
    check!(467, vm_give_back(A, 16 * PAGE) == Ok(()));
    check!(468, vm_give_back(A, 16 * PAGE) == Ok(()));
    check!(469, frames(job) + 8 == before);
    for i in 0..16 {
        check!(470, peek(A + i * PAGE + i) == 0);
    }
    check!(471, frames(job) + 8 == before + 16);
    check!(472, vmo_unmap(A) == Ok(()) && handle_close(h).is_ok());

    // give_back_every_mapping: an object mapped twice. A page given back through one
    // mapping is gone from the other too, and comes back as one frame for both.
    let Ok(h) = vmo_create_on_touch(8 * PAGE) else {
        return 480;
    };
    check!(481, vmo_map(h, B, MAP_WRITE) == Ok(B));
    check!(482, vmo_map(h, B2, 0) == Ok(B2));
    for i in 0..4 {
        poke(B + i * PAGE + i, mark(i));
        // The read-only mapping has the page too, the same frame.
        check!(483, peek(B2 + i * PAGE + i) == mark(i));
    }
    let both = frames(job);
    check!(484, vm_give_back(B + PAGE, 2 * PAGE) == Ok(()));
    check!(485, frames(job) + 2 == both);
    // Through the other mapping: zeros, never the old bytes. Each read fills its page.
    check!(
        486,
        peek(B2 + PAGE + 1) == 0 && peek(B2 + 2 * PAGE + 2) == 0
    );
    check!(487, frames(job) == both);
    // The first mapping finds those pages: no frame is charged twice, and a write through
    // it shows in the other.
    check!(488, peek(B + PAGE + 1) == 0 && peek(B + 2 * PAGE + 2) == 0);
    check!(489, frames(job) == both);
    poke(B + PAGE + 1, 0x77);
    check!(490, peek(B2 + PAGE + 1) == 0x77 && frames(job) == both);
    // Given back through the read-only mapping: gone from the writable one as well.
    check!(491, vm_give_back(B2, 4 * PAGE) == Ok(()));
    check!(492, frames(job) + 4 == both);
    poke(B + PAGE + 2, 0x78);
    check!(493, peek(B + PAGE + 1) == 0 && peek(B2 + PAGE + 2) == 0x78);
    check!(494, peek(B) == 0 && peek(B2 + 3 * PAGE + 3) == 0);
    check!(495, frames(job) + 1 == both);
    // One mapping gone: the other still gives back, and the object's pages go with it.
    check!(496, vmo_unmap(B2) == Ok(()));
    check!(497, vm_give_back(B, 8 * PAGE) == Ok(()));
    check!(498, frames(job) + 4 == both);
    check!(499, vmo_unmap(B) == Ok(()) && handle_close(h).is_ok());

    // give_back_below: this thread's own stack. What `touch_stack` paid for goes back, and
    // the stack works on.
    let settled = frames(job);
    touch_stack(256 << 10);
    let deep = frames(job);
    check!(500, deep >= settled + 60 && deep <= settled + 70);
    check!(
        501,
        sumi_rt::stack::give_back_below(0) == Err(Error::Invalid)
    );
    check!(
        502,
        sumi_rt::stack::give_back_below(4095) == Err(Error::Invalid)
    );
    check!(503, frames(job) == deep);
    check!(
        504,
        sumi_rt::stack::give_back_below(PAGE as usize) == Ok(())
    );
    // Everything below this frame but the margin: the 64 pages, and what of `REACH` lay
    // below the margin. (One frame may stay: a page table, if the 256 KiB crossed into a
    // new 2 MiB range.)
    let after = frames(job);
    check!(505, after <= settled + 1 && after + 4 > settled);
    check!(
        506,
        sumi_rt::stack::give_back_below(PAGE as usize) == Ok(())
    );
    check!(507, frames(job) == after);
    touch_stack(REACH);
    check!(508, frames(job) <= settled + 2);
    0
}

/// A word of this program's image, for [`give_back`]'s refusals.
static MARKED: u32 = 0x5a5a_5a5a;

/// With the job at its cap in frames, a system call that would have to fill a page fails with
/// `NoMemory` and has done nothing; nothing kills the program.
fn budget(job: Handle) -> i64 {
    let (Ok(caps), Ok(h), Ok(spare)) = (
        job_info(job),
        vmo_create_on_touch(2 << 20),
        vmo_create(4 * PAGE),
    ) else {
        return 201;
    };
    let (Ok((w, r)), Ok((s0, s1)), Ok(port)) = (channel_create(), stream_create(), port_create())
    else {
        return 202;
    };
    check!(203, vmo_map(h, A, MAP_WRITE) == Ok(A));
    // The page tables of the range, and its first page.
    poke(A, 1);
    let Ok(usage) = job_usage(job) else {
        return 204;
    };
    check!(205, caps.frames > usage.frames);
    let left = caps.frames - usage.frames;
    check!(206, left < 500);
    for i in 1..=left {
        poke(A + i * PAGE, i as u8);
    }
    check!(207, frames(job) == caps.frames);
    let untouched = A + (left + 1) * PAGE;
    let mut buf = [0u8; 16];
    let mut info = MsgInfo::default();

    // channel_read (invariant C2): the message stays queued, whole, whichever output is the
    // one that cannot be filled.
    check!(208, channel_write(w, b"kept whole", &[]) == Ok(()));
    check!(
        209,
        channel_read_raw(r, untouched, PAGE, 0, 0, &raw mut info as u64) == Error::NoMemory as i64
    );
    check!(
        210,
        channel_read_raw(r, buf.as_mut_ptr() as u64, 16, 0, 0, untouched) == Error::NoMemory as i64
    );
    check!(211, channel_read(r, &mut buf, &mut [], &mut info) == Ok(()));
    check!(212, &buf[..10] == b"kept whole" && info.bytes == 10);
    check!(
        213,
        channel_read(r, &mut buf, &mut [], &mut info) == Err(Error::ShouldWait)
    );

    // The same when it is the handles' place that cannot be filled (Task 1 review m5): the
    // message stays queued with its handle, which moves only when a read takes both.
    let Ok((x, y)) = channel_create() else {
        return 234;
    };
    check!(235, channel_write(w, b"with a handle", &[y]) == Ok(()));
    check!(
        236,
        channel_read_raw(
            r,
            buf.as_mut_ptr() as u64,
            16,
            untouched,
            1,
            &raw mut info as u64
        ) == Error::NoMemory as i64
    );
    let mut got = [Handle(0)];
    check!(
        237,
        channel_read(r, &mut buf, &mut got, &mut info) == Ok(())
    );
    check!(
        238,
        &buf[..13] == b"with a handle" && info.handles == 1 && got[0].0 != 0
    );
    check!(239, handle_close(got[0]).is_ok() && handle_close(x).is_ok());

    // The others: no effect either.
    check!(214, random_get_raw(untouched, 16) == Error::NoMemory as i64);
    check!(
        215,
        vmo_write(h, (left + 1) * PAGE, b"x") == Err(Error::NoMemory)
    );
    check!(
        216,
        vmo_read_raw(h, 0, untouched, 1) == Error::NoMemory as i64
    );
    check!(217, stream_write(s0, b"data") == Ok(4));
    check!(
        240,
        stream_peek_raw(s1, untouched, 4) == Error::NoMemory as i64
    );
    check!(
        218,
        stream_read_raw(s1, untouched, 4) == Error::NoMemory as i64
    );
    check!(
        219,
        stream_read(s1, &mut buf) == Ok(4) && &buf[..4] == b"data"
    );
    check!(
        220,
        stream_write_raw(s0, untouched, 4) == Error::NoMemory as i64
    );
    check!(221, stream_read(s1, &mut buf) == Err(Error::ShouldWait));
    let packet = Packet {
        key: 9,
        ..Packet::default()
    };
    check!(222, port_queue(port, &packet) == Ok(()));
    check!(
        223,
        port_wait_raw(port, 0, untouched) == Error::NoMemory as i64
    );
    check!(224, port_wait(port, 0).is_ok_and(|got| got.key == 9));
    check!(
        225,
        futex_wait_raw(untouched, 0, 0) == Error::NoMemory as i64
    );
    check!(226, channel_create_raw(untouched) == Error::NoMemory as i64);
    check!(
        227,
        stream_create_raw(0, untouched) == Error::NoMemory as i64
    );
    check!(228, job_usage_raw(job, untouched) == Error::NoMemory as i64);

    // Nothing was charged, and the page still reads as zeros.
    check!(229, frames(job) == caps.frames);
    check!(
        230,
        vmo_read(h, (left + 1) * PAGE, &mut buf) == Ok(()) && buf == [0; 16]
    );
    // With room again, the same call fills the page.
    check!(231, handle_close(spare).is_ok());
    check!(232, random_get_raw(untouched, 16) == 16);
    check!(233, frames(job) == caps.frames - 3);
    0
}

/// Maps a fill-on-touch object at [`T`]: page 0 never touched, page 1 written through memory,
/// page 2 written by `vmo_write` (the object has it, the page tables do not). Says so on
/// `ready` and idles until killed.
fn target(ready: Handle) -> i64 {
    let Ok(h) = vmo_create_on_touch(8 * PAGE) else {
        return 1;
    };
    check!(2, vmo_map(h, T, MAP_WRITE) == Ok(T));
    for i in 0..PAGE {
        poke(T + PAGE + i, pattern(i));
    }
    check!(3, vmo_write(h, 2 * PAGE, b"object only") == Ok(()));
    check!(4, channel_write(ready, b"r", &[]) == Ok(()));
    loop {
        yield_now();
    }
}

/// Reads [`target`]'s memory with `INSPECT`: a page never touched reads as zeros, a page the
/// object has reads as it is (mapped in the target or not), and the read never fills or
/// charges anything of the target's.
fn debugger(process: Handle, ready: Handle, job: Handle) -> i64 {
    let mut info = MsgInfo::default();
    check!(
        301,
        channel_read_blocking(ready, &mut [0; 1], &mut [], &mut info) == Ok(())
    );
    let f = frames(job);
    let mut buf = [0xaau8; 64];
    check!(302, process_read_memory(process, T, &mut buf) == Ok(()));
    check!(303, buf == [0; 64]);
    check!(
        304,
        process_read_memory(process, T + PAGE, &mut buf) == Ok(())
    );
    check!(305, (0..64).all(|i| buf[i] == pattern(i as u64)));
    check!(
        306,
        process_read_memory(process, T + 2 * PAGE, &mut buf[..11]) == Ok(())
    );
    check!(307, &buf[..11] == b"object only");
    // Across the three kinds of page.
    check!(
        308,
        process_read_memory(process, T + PAGE - 8, &mut buf[..16]) == Ok(())
    );
    check!(
        309,
        buf[..8] == [0; 8] && (0..8).all(|i| buf[8 + i] == pattern(i as u64))
    );
    check!(
        310,
        process_read_memory(process, T + 2 * PAGE - 4, &mut buf[..8]) == Ok(())
    );
    check!(
        311,
        (0..4).all(|i| buf[i] == pattern(4092 + i as u64)) && &buf[4..8] == b"obje"
    );
    // Past the mapping there is nothing.
    check!(
        312,
        process_read_memory(process, T + 8 * PAGE, &mut buf[..1]) == Err(Error::Fault)
    );
    check!(
        313,
        process_read_memory(process, T + 8 * PAGE - 4, &mut buf[..8]) == Err(Error::Fault)
    );
    // Nothing was filled or charged: the job of both stands as it did.
    check!(314, frames(job) == f);
    // The bytes read, and a status, into pages of this process that were never touched.
    let Ok(arena) = vmo_create_on_touch(4 * PAGE) else {
        return 315;
    };
    check!(316, vmo_map(arena, C, MAP_WRITE) == Ok(C));
    check!(317, process_read_memory_raw(process, T + PAGE, C, 16) == 0);
    check!(318, (0..16).all(|i| peek(C + i) == pattern(i)));
    check!(319, process_status_raw(process, C + PAGE) == 0);
    // SAFETY: the kernel wrote a `ProcessStatus` at the start of this page, which is mapped
    // readable and aligned for it.
    let status = unsafe { core::ptr::read_volatile((C + PAGE) as *const ProcessStatus) };
    check!(320, status.state == STATUS_RUNNING);
    check!(321, process_kill(process) == Ok(()));
    0
}
