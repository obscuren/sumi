//! The services boot's checks (spec §15.3), run as a service below the `tests` supervisor. It
//! runs them in order and logs `selftest  <check> passed` or `selftest  <check> failed:
//! <reason>` for each, then `selftest  all checks passed` or `selftest  FAILED: <list>`.
//!
//! 1. `boot_listing`: `/boot` lists `bin` and `etc`; `etc/services.conf` read with `Read`
//!    equals its `GetVmo` copy; `GetVmo` of `bin/selftest` with a one-page quota is
//!    `NoMemory`.
//!
//!    1a. `boot_copies_are_frozen` (phase 7.8 Task 4: `spawn` runs only code): a `GetVmo`
//!    copy of `/boot/bin/nschild` is frozen by `init`: its handle has `EXECUTE` (a duplicate
//!    asking for it is granted) and no `WRITE` (a duplicate asking for it, and a `vmo_write`,
//!    are `AccessDenied`), and it reads the file's first bytes. Every program this program
//!    starts from `/boot` goes to `spawn` without `MAP` (`file::run_copied`), copied as before.
//! 2. `narrowing`: a view derived keeping only `/svc/echo`, given to `nschild` (spawned from
//!    `/boot/bin/nschild` into a job below this one's): it sees `NOT_FOUND` for `/boot` and
//!    `/dev`, `BAD_PATH` for `/svc/../boot`, and an `Echo` through `/svc/echo` comes back.
//!
//!    2a. `startup_message` (consoles spec §11.2): `startup_child` (`/boot/bin/startup_child`,
//!    in a job below this one's) is spawned with the start-up message `["startup_child",
//!    "one", "two"]`, `X=1`, cwd `/boot`, and sends back what `Bootstrap::startup` decoded:
//!    the same. First, the same spawn with names and start-up bytes one byte past 64 KiB
//!    together is `Invalid`, and its handles stay here (the spawn that follows passes them).
//!    Then once more with a variable `PAD` that makes them exactly 64 KiB: it comes back
//!    whole (the child reads a bootstrap message larger than its inline buffer).
//!
//!    2b. `random` (plan 7b Task 2): `random_get` of 300 bytes in one call is `Invalid` and
//!    writes nothing; of 256 bytes returns 256 and writes exactly those (not all zero); the
//!    typed `random_get` fills 300 bytes in two pieces; a buffer at address 0 is `Fault`.
//!
//!    2c. `std_without_startup` (plan 7b Review Focus 1): `hello-std` (`/boot/bin/hello-std`,
//!    a `std` program, in a job below this one's) is spawned as `hellostd0` with only a
//!    `debug_log` and no start-up bytes: it runs with no arguments and working directory
//!    `/`, and exits 0 (xtask checks its line `hellostd0  hello from std: args [], cwd /`).
//!
//!    2c'. `startup_garbled` (plan 7b Review Focus 2): `startup_child` (as `startup_bad`) and
//!    `hello-std` (as `hellostdbad`) are spawned with start-up bytes cut one byte short: each
//!    runs with no arguments, no environment and working directory `/`, and logs `startup
//!    message refused: BAD_MESSAGE` (xtask checks the lines).
//!
//!    2d. `std_start_out_of_memory` (plan 7b Task 1 review): `hello-std` is spawned with no
//!    handles and a start-up message of about 60 KiB (past the inline buffer `std`'s start
//!    reads it into first), in a job whose `frames` cap goes up by one per spawn from 1. Each
//!    spawn is refused (`NoMemory`), or the process is killed (a fault with no frame left), or
//!    it exits with 102 (`std`'s start had no memory for its thread-local block or for the
//!    message, `third_party/rust-std-sumi/SUMI.md`) or with 101 (an allocation after the
//!    start failed: `std`'s abort), until it exits 0; never with another code. It must have
//!    exited with 102 under at least as many caps as the message has pages (the frames its heap
//!    lacked for it; its thread-local block takes one): `std` never starts with its handles
//!    left unread.
//! 3. `echo_call`: `call` on `/svc/echo` returns the bytes.
//!
//!    3a. `app_allowance` (hardening spec §4.6: allowances are per app): `job_create` of
//!    `job` with `JOB_NEW_APP` is `AccessDenied` (this program's `job` has no `APP`). Then
//!    `opener` (`/boot/bin/opener`) is spawned twice, each into its own job made below `job`
//!    without the flag, so both are in this program's app, each with a view keeping
//!    `/svc/echo`. The first opens `/svc/echo` until refused (or 100 times) and keeps the
//!    connections: it gets 1 to 64 (this program closed its own echo connections first). The
//!    second, while the first holds them, gets at most what the first left of 64 (no more
//!    than 0 once `echo` has read this program's earlier closes, which may still be under
//!    way): the echo service's 64 are the app's, not each process's (counted per process,
//!    each would get 64). Once both have ended, the second runs again (a new `opener` in a new
//!    job of the app) and gets at least 1 (tried up to [`AGAIN_TRIES`] times, 100 ms apart,
//!    while the echo service reads the first one's closed connections).
//! 4. `crashy_backoff_and_give_up` (Review Focus 5): `/svc/crashy`, reopened after each
//!    `PEER_CLOSED`, answers with exactly 4 distinct pids; from the request that arms each
//!    instance's crash to the next instance's first answer is at least 150, 250 and 450 ms
//!    (the 50 ms crash delay plus the backoff; a lower bound only, see `CRASHY_GAPS_MS`);
//!    then opens answer `UNAVAILABLE` for 2 s. (xtask checks `init  gave up on crashy`, and
//!    that no `still holds` line appears.)
//! 5. `quota_keeper`: `/svc/keeper` keeps 10 000 bytes against a 4-page quota: its use is at
//!    least 3 pages, and back at 0 after closing the connection (polled every 10 ms for up to
//!    20 s, `ANSWER_NS`: a bound on the wait, not a latency check; ruling F37).
//! 6. `garbage_handles` (hardening spec §2): 4096 times, a header-only message with an
//!    ordinal no protocol has (`0xDEAD`) and 16 duplicates of `debug_log` goes to `nsd` on the
//!    namespace connection, and each reply is `UNSUPPORTED` (`nsd` closes the handles first).
//!    `nsd` closes 65 536 handles in all, sixteen times its whole table, and then still opens
//!    `/svc/echo`, which echoes.
//!
//! 7. `devices_list`: `/svc/devices` `List` shows `i8042` running (`isa i8042`) and
//!    `virtio-blk` running (`pci 00:03.0 1af4:1042`), each with 0 restarts.
//!
//!    7a. `devices_split` (hardening spec §5: `/svc/devices` only lists): on `/svc/devices`,
//!    `Restart { name: "i8042" }` and `Grant { name: "i8042", action: ACTION_RESTART }` are
//!    `ACCESS_DENIED`, and `List` still shows `i8042` running with its pid unchanged; the
//!    control node is not reachable through the listing mount (`/svc/devices/admin` is
//!    `NOT_FOUND`).
//! 8. `disk_info` (the disk is `/dev/blk0`, the 128 MiB Kura disk xtask writes): `GetInfo` is
//!    262144 sectors of 512 bytes, not read-only.
//!
//!    8a. `drivers_in_devd_app` (the task 6 ruling: `devd` starts its drivers without
//!    `JOB_NEW_APP`, since it holds no `APP`): the stamp on `/dev/blk0`'s `GetInfo` reply
//!    (the `virtio-blk` driver, the pid `List` shows) has the app of the stamp on
//!    `/svc/devices`' `List` reply (`devd`), from another pid; `/svc/echo`'s reply is
//!    from another app (each supervised service is an app of its own).
//! 9. `disk_read`: sector 1 reads `EFI PART` (the GPT header).
//! 10. `disk_write_flush`: a pattern written to sector 100, `Flush`, read back.
//!     `disk_write_needs_write_flag`: the same write on a connection opened without `WRITE` is
//!     `AccessDenied`, and a read on it is `OK`.
//! 11. `disk_rules`: a read at offset 100 is `Invalid`; 16 reads of 64 KiB in flight on one
//!     connection (more than the queue holds at once) all complete with the bytes a one-by-one
//!     read of the same sectors gave;
//!     with 8 connections open a ninth open is `BUSY`.
//! 12. `blk_driver_restart_mid_io` (Review Focus 3): 16 reads of 64 KiB sent without
//!     waiting on each of 8 connections, then `Restart { name: "virtio-blk" }` on
//!     `/admin/devices`; every reply that comes is a success with the disk's bytes, until its
//!     connection closes; `/dev/blk0` opens again (within 10 s) and sector 7 reads right;
//!     `List` shows it running with a new pid and exactly as many restarts as were asked. If
//!     every read finished before the kill, again, at most 3 times in all. No bound on how
//!     long anything takes (the Mac may be busy), only the deadlines that end a wait.
//! 13. `input` (driven by xtask through QEMU's monitor): opens `/dev/kbd0` and `/dev/mouse0`,
//!     logs `selftest  ready for input`, and within 30 s receives xtask's `sendkey a`,
//!     `sendkey shift-b`, `mouse_move 10 -5`, `mouse_button 1` and `mouse_button 0`: KEY 0x04
//!     down and up; KEY 0xE1 (left shift) down, 0x05 down, then 0x05 up and 0xE1 up in either
//!     order; REL x events summing to 10 and REL y to −5 (QEMU may split a move over several
//!     packets); BUTTON 1 down then up. Nothing else.
//! 14. `kbd_busy`: while `input`'s reader of `/dev/kbd0` is open, a second open is `BUSY`.
//! 15. `node_refused` (review fix round 1: a node connection is the supervisor's, asked for
//!     on `outgoing` only): a `NODE` open of `/dev/kbd0` or `/boot/etc` through the namespace
//!     is `ACCESS_DENIED` (`nsd` does not forward it), and so is one sent straight to a service
//!     on a connection it accepted: the reader of `/dev/kbd0` (the driver), `/svc/echo` and
//!     `/boot/etc` (`init`).
//! 16. `driver_restart` (carried item 1: a restart re-creates the interrupts, which may be
//!     `Busy` for a moment): `Restart { name: "i8042" }` on `/admin/devices`; `List` shows it
//!     running again (a new pid) with 1 restart within 10 s; `/dev/kbd0` opens again, and
//!     (fix round 1: the new interrupts deliver) after `selftest  ready for input after
//!     restart` xtask's `sendkey c` arrives as KEY 0x06 down and up within 30 s.
//! 17. `default_cap_and_frames_cap` (hardening spec §4.5: a child without caps of its own gets
//!     half of its supervisor's; final review I1: a job limit is a cap): this program's job
//!     (`job`, whose `job_info` gives its cap in force) has a `frames` cap of exactly half the
//!     `tests` job's (read from `/boot/etc/services.conf`), since its config gives none. It
//!     makes memory objects (4 MiB, then 64 KiB, then single pages) until `NoMemory`. What it
//!     got is at most that cap and at least that cap less [`OTHERS_MAX`]: its own cap, not a
//!     pool above it, ran out. With the job still full, a `/boot` file opens through `nsd` and
//!     `init` answers its `Stat`; after it lets go, `/svc/echo` opens through `nsd` and echoes.
//!     Every wait has a deadline; nothing is timed. Only this program's own job is filled
//!     (phase 6's `frames_cap` filled the whole `tests` cap, `echo`'s job included): that a
//!     full supervisor-level cap leaves the supervisor working is the `hogs` boot's check now
//!     (`hog` fills `hogs`; its supervisor still restarts `hogcrash`, gives up, stops `hog`
//!     and escalates, and `init` sees it end).
//! 18. `grant_once` (hardening spec §5.2: a grant restarts its driver once). On
//!     `/admin/devices`: `Grant` with action 2 is `UNSUPPORTED`, for a driver `nope`
//!     `NOT_FOUND`. Then grants at this app's connection cap (`devd` counts a grant for the
//!     app the `Grant` names, ruling K4, here this program's own, `Server::adopt`; and since
//!     plan 7d Task 1 the control connection counts for this app too, ruling K2): this program
//!     holds `/svc/devices` connections until the next open is refused (`NoMemory`; exactly
//!     63 held beside the control connection, opening on while `devd` reads closes of earlier
//!     ones); [`GRANT_REFUSALS`] grants are then each `NoMemory` with no handle, while a
//!     `Grant` naming another app is `OK` (it counts for that app). That grant is the room
//!     check: had the refusals kept their channels, `devd`'s handle table would be full from
//!     about the 2000th on, and its `channel_create` would fail (`NoMemory`; task 1 review
//!     minor 1). With [`ROOM_PROBES`] of the held connections closed (and a `List` behind the
//!     closes), as many more `/admin/devices` connections open; the closes free the slots
//!     those opens need, so they alone would not catch the leak. With the `/svc/devices`
//!     connections and the probes closed (and a `List` behind the closes, so `devd` has read
//!     them), 63 `Grant { "i8042", ACTION_RESTART, app }` in a row are each `OK` with one
//!     handle. Another grant and another `/svc/devices` open are refused `NoMemory`: grants
//!     count for the app they name. One grant is kept, the others and the admin connection
//!     closed (the grant outlives it). On the grant: `Restart { "virtio-blk" }`, `List` and
//!     `Grant` are `ACCESS_DENIED`; `Restart { "i8042" }` is `OK`, and `List` on a new admin
//!     connection shows `i8042` running with a new pid within 10 s; a second
//!     `Restart { "i8042" }` on the grant is `ACCESS_DENIED`. Last, with the grant and every
//!     connection closed, this app again gets exactly 64 `/svc/devices` connections: nothing
//!     stayed counted.
//!
//!     18a. `admin_devices_per_app` (plan 7d Task 1, ruling K3: node connections count for
//!     their opener's app). This program opens `/admin/devices` until it holds exactly 64
//!     control connections and the next open is refused `NoMemory`. Then `adminprobe`
//!     (`opener` in its `admin` mode, a service of `tests` and so an app of its own, whose
//!     view keeps `/admin/devices`) is asked on `/svc/adminprobe` to open one control
//!     connection, and answers `OK`. Before Task 1 every control connection, reaching `devd` as
//!     an open `nsd` forwarded on the control node connection, counted for `nsd`'s app, and
//!     `adminprobe` was refused `NoMemory`.
//! 19. `rtc_time` (plan 7c Task 1): `GetTime` on `/dev/rtc0` answers a `Time` whose year
//!     (from the seconds) is at least 2026 and whose nanoseconds are 0; a second `GetTime` is
//!     not earlier than the first; an `Echo` on the same connection is `UNSUPPORTED`. A
//!     second connection reads the clock too (any number of readers).
//! 20. `wall_clock` (phase 12 part A; run early, after `startup_message`, so that the two
//!     clocks have had little time to drift apart). `clockd` has set the kernel's clock within
//!     [`WALL_CLOCK_NS`]: the year is at least 2026 and the time is within
//!     [`WALL_CLOCK_APART_NS`] of what the driver says at `/dev/rtc0`, so what `clockd` read is
//!     what the kernel was given. This program, which is root, cannot set the clock with a
//!     handle that is not the clock authority (its `debug_log`: `WrongType`), and the time stays
//!     as it was. `startup_child`, with no `ns`, reads the same clock.
//!
//! Bootstrap: `debug_log`, `ns` (`/boot /svc /dev /admin/devices`), `job` (its own).
//!
//! It learns its own app from the stamp on a message it sends itself ([`own_stamp`]), for the
//! `Grant`s it asks for (ruling K4).
//!
//! Exit codes: 0 every check passed; 1 one failed; 2 a bootstrap handle is missing.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cell::Cell;

use sumi_abi::{MSG_MAX_BYTES, MSG_MAX_HANDLES};
use sumi_proto::block::{self, AttachVmo, Attached, Flush, GetInfo, Info, Io};
use sumi_proto::devices::{self, ACTION_RESTART, Grant, List, ListReply, Restart};
use sumi_proto::dir;
use sumi_proto::echo::Echo;
use sumi_proto::header::{HEADER_LEN, Header};
use sumi_proto::input::{self, DeviceMessage, InputEvent};
use sumi_proto::keeper::Keep;
use sumi_proto::rtc::{GetTime, Time};
use sumi_proto::startup::{FLAG_SECURE, Startup};
use sumi_proto::{
    BAD_PATH, BUSY, NOT_FOUND, OK, Status, UNAVAILABLE, UNSUPPORTED, from_error, kind,
};
use sumi_rt::serve::CONNECTIONS_PER_APP;
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Error, Handle, JOB_NEW_APP, JobLimits, MsgInfo, SIG_EXITED, SIG_PEER_CLOSED, SIG_READABLE,
    SIG_SIGNALED, STATUS_EXITED, STATUS_KILLED, Stamp, bootstrap, call, channel_create,
    channel_read, channel_write, clock_get, deadline_after, debug_format, debug_write, file,
    handle_close, handle_duplicate, job_create, job_info, job_kill, ns, port_create, port_wait,
    process_status, quota_create, quota_used, random_get, random_get_raw, rights, spawn,
    timer_create, timer_set, vmo_create, vmo_read, vmo_write, wait_async, wait_one, wall_clock_get,
    wall_clock_set, wall_clock_wait,
};

const MS: u64 = 1_000_000;
const SECOND: u64 = 1_000 * MS;
/// How long any one answer may take (TCG is slow, and the Mac may be busy).
const ANSWER_NS: u64 = 20 * SECOND;
const PAGE: usize = 4096;
/// How long `crashy_backoff_and_give_up` may take to see every instance.
const CRASHY_NS: u64 = 20 * SECOND;
/// `crashy`'s instances: the first start and three restarts.
const CRASHY_INSTANCES: usize = 4;
/// The least time from the request that arms an instance's crash to the next instance's first
/// answer: the crash delay (50 ms, counted from when `crashy` read the request) plus the
/// backoff (100, 200, 400 ms, counted by the supervisor from after the exit). Every part of it
/// happens in order after the request was sent, so this lower bound holds however the cores
/// are scheduled, with no slack. There is no upper bound: a busy host may delay anything, and
/// the exact backoff values are pinned by `sumi-supervise`'s host tests; the property checked
/// here is that restarts back off.
const CRASHY_GAPS_MS: [u64; 3] = [150, 250, 450];
/// How long opens must answer `UNAVAILABLE` once `crashy` is given up on.
const GIVEN_UP_NS: u64 = 2 * SECOND;
/// How often `app_allowance` starts the second `opener` again before giving up on room.
const AGAIN_TRIES: usize = 20;
/// The echo service's allowance per app (`sumi_ns::CONNECTIONS_PER_APP`).
const ECHO_PER_APP: u32 = 64;
/// The bytes the keeper keeps, and the quota they are kept against.
const KEEP_BYTES: usize = 10_000;
const KEEP_QUOTA_PAGES: u64 = 4;
/// How long `input` waits for xtask's keys and mouse events (and for the devices to open).
const INPUT_NS: u64 = 30 * SECOND;
/// How long `driver_restart` waits for the driver to run again.
const RESTART_NS: u64 = 10 * SECOND;
/// How many times `blk_driver_restart_mid_io` restarts the disk driver at most: until a kill
/// cuts off a read (under the driver's `max_restarts`, 5).
const RESTART_ATTEMPTS: usize = 3;
/// The virtio disk xtask writes: a Kura disk of 128 MiB, 262144 sectors.
const DISK_SECTORS: u64 = 262_144;
const SECTOR: usize = 512;
/// One 64 KiB read (the most one request moves), in sectors.
const IO_SECTORS: u32 = 128;
const IO_BYTES: usize = IO_SECTORS as usize * SECTOR;
/// How many 64 KiB reads `disk_rules` and `blk_driver_restart_mid_io` keep in flight (one
/// client's cap; more than the device's 64-entry queue holds at once).
const READS_IN_FLIGHT: usize = 16;
/// The most clients the disk serves at once.
const BLK_MAX_CLIENTS: usize = 8;
/// The sector `disk_write_flush` writes.
const WRITE_SECTOR: u64 = 100;
/// `txid`s of the requests the disk checks send themselves (`call` counts from 1 up).
const TXID_BASE: u32 = 0x8000_0000;
/// The sizes of the memory objects `default_cap_and_frames_cap` fills its job with, largest
/// first.
const FILL_SIZES: [u64; 3] = [4 << 20, 64 << 10, PAGE as u64];
/// The most memory objects `default_cap_and_frames_cap` makes (its cap, 128 MiB, is 32 of
/// 4 MiB and fewer than 64 of each smaller size).
const FILL_MAX: usize = 1024;
/// The most the rest of this program's job may hold while `default_cap_and_frames_cap` runs,
/// in frames: only this program itself shares it now (in its leaf job; the jobs it made for
/// earlier checks are gone).
const OTHERS_MAX: u64 = 1024;
/// Heap `default_cap_and_frames_cap` makes sure of before it fills the job: the heap cannot
/// grow while the job is full, and a heap that cannot grow ends the program.
const FILL_HEAP_ROOM: usize = 256 << 10;
/// How many grants `grant_once` asks for at its app's connection cap, each refused: as many
/// as `devd`'s whole handle table holds (`HANDLE_TABLE_MAX`).
const GRANT_REFUSALS: usize = 4096;
/// How many more control connections `grant_once` opens after the refusals, to see that
/// `devd` still has room in its handle table.
const ROOM_PROBES: usize = 32;
/// An app no program has, for `grant_once`'s grant counted for another app (ruling K4).
const OTHER_APP: u64 = u64::MAX;
/// How many messages `garbage_handles` sends, each with [`MSG_MAX_HANDLES`] handles.
const GARBAGE_ROUNDS: usize = 4096;
/// An ordinal no protocol has.
const GARBAGE_ORDINAL: u32 = 0xDEAD;
/// HID usages (page 7) `input` expects.
const USAGE_A: u16 = 0x04;
const USAGE_B: u16 = 0x05;
const USAGE_LEFT_SHIFT: u16 = 0xE1;
const USAGE_C: u16 = 0x06;
/// How long `wall_clock` waits for `clockd` to set the kernel's clock.
const WALL_CLOCK_NS: u64 = 10 * SECOND;
/// How far apart the kernel's clock and the driver's may be. The driver gives whole seconds and
/// `clockd` read one a moment before it set the kernel's, so up to a second each way is right.
const WALL_CLOCK_APART_NS: i64 = 2 * SECOND as i64;
/// How far ahead `wall_clock` asks for the time it may not set: far more than the check takes.
const WALL_CLOCK_AHEAD_NS: u64 = 86_400 * SECOND;

/// What a check needs.
struct Env {
    log: Handle,
    view: Handle,
    job: Handle,
    /// This program's app (the kernel's stamp, [`own_stamp`]).
    app: u64,
    /// `input`'s reader of `/dev/kbd0`, kept open for `kbd_busy` (which closes it).
    kbd: Cell<Option<Handle>>,
}

type Check = fn(&Env) -> Result<(), String>;

fn deadline() -> u64 {
    deadline_after(ANSWER_NS)
}

/// This process's stamp, which the kernel puts on a message it sends itself: its app and user.
fn own_stamp() -> Result<Stamp, Error> {
    let (a, b) = channel_create()?;
    let mut info = MsgInfo::default();
    let result =
        channel_write(a, b"a", &[]).and_then(|()| channel_read(b, &mut [0; 1], &mut [], &mut info));
    close(&[a, b]);
    result.map(|()| info.stamp)
}

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// Sleeps `ns` (bounded: at most a second more if the timer misbehaves).
fn sleep(ns: u64) {
    if let Ok(t) = timer_create() {
        if timer_set(t, deadline_after(ns)).is_ok() {
            let _ = wait_one(t, SIG_SIGNALED, deadline_after(ns + SECOND));
        }
        close(&[t]);
    }
}

/// A status, by name, for a reason.
fn st(status: Status) -> String {
    StatusName(status).to_string()
}

/// Fails with `why` unless `ok`.
fn ensure(ok: bool, why: impl FnOnce() -> String) -> Result<(), String> {
    if ok { Ok(()) } else { Err(why()) }
}

/// Opens `/dev/blk0` to read, retrying while it is not there yet, unavailable, or `BUSY`:
/// the driver admits no reader while a writer is open or still draining (KuraFS 6J-5), such as
/// this program's own write test's connection just closed, for up to [`BLK_BUSY_NS`].
fn open_blk0_reader(env: &Env) -> Result<Handle, String> {
    let busy_until = deadline_after(BLK_BUSY_NS);
    loop {
        match ns::open_wait(env.view, "/dev/blk0", 0, deadline()) {
            Ok((conn, _)) => return Ok(conn),
            Err(BUSY) if clock_get() < busy_until => sleep(10 * MS),
            Err(s) => return Err(format!("open /dev/blk0: {}", st(s))),
        }
    }
}

/// How long [`open_blk0_reader`] tries a `BUSY` open again.
const BLK_BUSY_NS: u64 = 5 * SECOND;

/// Opens `path`, retrying while it is not there yet or unavailable.
fn open(env: &Env, path: &str) -> Result<Handle, String> {
    ns::open_wait(env.view, path, 0, deadline())
        .map(|(conn, _)| conn)
        .map_err(|s| format!("open {path}: {}", st(s)))
}

/// A memory object holding the `/boot` file `path`, through `GetVmo` with a quota of
/// `pages` (none: sized to the file).
fn get_vmo(env: &Env, path: &str, pages: Option<u64>) -> Result<(Handle, u64), Status> {
    let (conn, _) = ns::open(env.view, path, 0, deadline())?;
    let result = (|| {
        let pages = match pages {
            Some(p) => p,
            None => file::stat(conn, deadline())?.div_ceil(PAGE as u64).max(1),
        };
        let quota = quota_create(pages).map_err(from_error)?;
        file::get_vmo(conn, quota, deadline())
    })();
    close(&[conn]);
    result
}

/// The `/boot` program `path` as a memory object to spawn: its `GetVmo` copy (frozen, phase
/// 7.8 Task 4) without `MAP` (`file::run_copied`), so the loader copies it into the child's
/// job, as every starter of a `/boot` program hands it over.
fn program(env: &Env, path: &str) -> Result<(Handle, u64), Status> {
    let (vmo, size) = get_vmo(env, path, None)?;
    Ok((file::run_copied(vmo).map_err(from_error)?, size))
}

fn boot_listing(env: &Env) -> Result<(), String> {
    let (dir, k) =
        ns::open(env.view, "/boot", 0, deadline()).map_err(|s| format!("open /boot: {}", st(s)))?;
    let entries = ns::read_dir(dir, deadline());
    close(&[dir]);
    ensure(k == kind::DIR, || format!("/boot is kind {k}"))?;
    let entries = entries.map_err(|s| format!("read_dir /boot: {}", st(s)))?;
    for want in ["bin", "etc"] {
        ensure(
            entries.iter().any(|(n, k)| n == want && *k == kind::DIR),
            || format!("/boot lacks {want}: {entries:?}"),
        )?;
    }
    let conf = open(env, "/boot/etc/services.conf")?;
    let text = file::read_all(conf, 64 << 10, deadline());
    close(&[conf]);
    let text = text.map_err(|s| format!("read services.conf: {}", st(s)))?;
    let (vmo, size) = get_vmo(env, "/boot/etc/services.conf", None)
        .map_err(|s| format!("GetVmo services.conf: {}", st(s)))?;
    let mut copy = vec![0u8; text.len()];
    let read = vmo_read(vmo, 0, &mut copy);
    close(&[vmo]);
    ensure(size == text.len() as u64, || {
        format!("GetVmo says {size} bytes, Read gave {}", text.len())
    })?;
    ensure(read.is_ok() && copy == text, || {
        "the GetVmo copy differs from Read".to_string()
    })?;
    let big = get_vmo(env, "/boot/bin/selftest", Some(1));
    if let Ok((vmo, _)) = big {
        close(&[vmo]);
    }
    ensure(big.err() == Some(from_error(Error::NoMemory)), || {
        format!(
            "GetVmo of bin/selftest with one page: {:?}",
            big.map(|(_, s)| s)
        )
    })
}

fn boot_copies_are_frozen(env: &Env) -> Result<(), String> {
    let (vmo, _) = get_vmo(env, "/boot/bin/nschild", None)
        .map_err(|s| format!("GetVmo nschild: {}", st(s)))?;
    let execute = handle_duplicate(vmo, rights::EXECUTE);
    let write = handle_duplicate(vmo, rights::WRITE);
    let written = vmo_write(vmo, 0, b"x");
    let mut magic = [0u8; 4];
    let read = vmo_read(vmo, 0, &mut magic);
    close(&[vmo]);
    for h in [&execute, &write].into_iter().flatten() {
        close(&[*h]);
    }
    ensure(execute.is_ok(), || {
        format!("the copy's handle has no EXECUTE: {execute:?}")
    })?;
    ensure(write == Err(Error::AccessDenied), || {
        format!("a duplicate with WRITE: {write:?}")
    })?;
    ensure(written == Err(Error::AccessDenied), || {
        format!("vmo_write to the copy: {written:?}")
    })?;
    ensure(read.is_ok() && magic == *b"\x7fELF", || {
        format!("the copy reads {read:?}, {magic:?}")
    })
}

fn narrowing(env: &Env) -> Result<(), String> {
    let quota = quota_create(16).map_err(|e| format!("quota: {e:?}"))?;
    let narrowed = ns::derive(env.view, &["/svc/echo"], &[], quota, deadline())
        .map_err(|s| format!("derive: {}", st(s)))?;
    let (elf, _) = match program(env, "/boot/bin/nschild") {
        Ok(e) => e,
        Err(s) => {
            close(&[narrowed]);
            return Err(format!("GetVmo nschild: {}", st(s)));
        }
    };
    let limits = JobLimits {
        processes: 1,
        ..JobLimits::UNLIMITED
    };
    let made = (
        job_create(env.job, &limits, 0),
        channel_create(),
        handle_duplicate(env.log, rights::WRITE | rights::TRANSFER),
    );
    let (Ok(job), Ok((ours, theirs)), Ok(log)) = made else {
        close(&[elf, narrowed]);
        return Err("no job, channel or log for nschild".to_string());
    };
    let spawned = spawn(
        job,
        elf,
        None,
        &[log, narrowed, theirs],
        b"debug_log\0ns\0report\0",
        "nschild",
        None,
        &[],
    );
    close(&[elf]);
    let process = match spawned {
        Ok((_, p)) => p,
        Err(e) => {
            close(&[log, narrowed, theirs, ours, job]);
            return Err(format!("spawn nschild: {e:?}"));
        }
    };
    let mut report = [0u8; 13];
    let mut info = MsgInfo::default();
    let got = wait_one(ours, SIG_READABLE | SIG_PEER_CLOSED, deadline())
        .and_then(|_| channel_read(ours, &mut report, &mut [], &mut info));
    let exited = wait_one(process, SIG_EXITED, deadline()).and_then(|_| process_status(process));
    let _ = job_kill(job);
    close(&[ours, process, job]);
    got.map_err(|e| format!("no report from nschild: {e:?}"))?;
    ensure(info.bytes == 13, || {
        format!("a report of {} bytes", info.bytes)
    })?;
    let status = |i: usize| {
        let mut b = [0u8; 4];
        b.copy_from_slice(&report[4 * i..4 * i + 4]);
        i32::from_le_bytes(b)
    };
    let want = [
        ("/boot", NOT_FOUND),
        ("/dev", NOT_FOUND),
        ("/svc/../boot", BAD_PATH),
    ];
    for (i, (path, expected)) in want.iter().enumerate() {
        ensure(status(i) == *expected, || {
            format!(
                "nschild: {path} gave {}, not {}",
                st(status(i)),
                st(*expected)
            )
        })?;
    }
    ensure(report[12] == 1, || {
        "nschild: no Echo round trip through /svc/echo".to_string()
    })?;
    ensure(
        exited.is_ok_and(|s| s.state == STATUS_EXITED && s.code == 0),
        || format!("nschild ended {exited:?}"),
    )
}

/// The names of `startup_child`'s bootstrap handles.
const STARTUP_NAMES: &[u8] = b"debug_log\0report\0";

/// `s` encoded.
fn encode_startup(s: &Startup<'_>) -> Result<Vec<u8>, String> {
    let mut bytes = vec![0u8; s.encoded_len()];
    let n = s
        .encode(&mut bytes)
        .map_err(|e| format!("encode a start-up message: {}", st(e)))?;
    bytes.truncate(n);
    Ok(bytes)
}

/// `s` with a variable `PAD` that makes its encoding and [`STARTUP_NAMES`] `total` bytes
/// together.
fn padded<'a>(s: &Startup<'a>, pad: &'a [u8], total: usize) -> Result<Vec<u8>, String> {
    // `PAD` and its value take 4 + 3 bytes besides the value.
    let room = total - STARTUP_NAMES.len() - s.encoded_len() - 7;
    let mut s = s.clone();
    s.env.push((b"PAD", &pad[..room]));
    let bytes = encode_startup(&s)?;
    ensure(STARTUP_NAMES.len() + bytes.len() == total, || {
        format!("padded to {} bytes", STARTUP_NAMES.len() + bytes.len())
    })?;
    Ok(bytes)
}

/// Spawns `startup_child` from `elf` in a new job below `env.job` with the start-up bytes
/// `startup`; returns what it sent back. With `over`, first spawns it with those start-up
/// bytes, which must be `Invalid` and leave the handles here: the spawn with `startup` passes
/// the same ones.
fn startup_round(
    env: &Env,
    elf: Handle,
    startup: &[u8],
    over: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    startup_round_named(env, elf, "startup_child", startup, over)
}

/// [`startup_round`] with the child's process name `name`.
fn startup_round_named(
    env: &Env,
    elf: Handle,
    name: &str,
    startup: &[u8],
    over: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    let limits = JobLimits {
        processes: 1,
        ..JobLimits::UNLIMITED
    };
    let made = (
        job_create(env.job, &limits, 0),
        channel_create(),
        handle_duplicate(env.log, rights::WRITE | rights::TRANSFER),
    );
    let (Ok(job), Ok((ours, theirs)), Ok(log)) = made else {
        return Err("no job, channel or log for startup_child".to_string());
    };
    let handles = [log, theirs];
    let spawn_with =
        |bytes: &[u8]| spawn(job, elf, None, &handles, STARTUP_NAMES, name, None, bytes);
    if let Some(over) = over {
        let refused = spawn_with(over);
        if refused.map(|_| ()) != Err(Error::Invalid) {
            let _ = job_kill(job);
            close(&[log, theirs, ours, job]);
            return Err(format!(
                "a spawn of {} bytes of names and start-up bytes gave {refused:?}",
                STARTUP_NAMES.len() + over.len()
            ));
        }
    }
    let process = match spawn_with(startup) {
        Ok((_, p)) => p,
        Err(e) => {
            close(&[log, theirs, ours, job]);
            return Err(format!("spawn startup_child: {e:?}"));
        }
    };
    let mut report = vec![0u8; MSG_MAX_BYTES];
    let mut info = MsgInfo::default();
    let got = wait_one(ours, SIG_READABLE | SIG_PEER_CLOSED, deadline())
        .and_then(|_| channel_read(ours, &mut report, &mut [], &mut info));
    let exited = wait_one(process, SIG_EXITED, deadline()).and_then(|_| process_status(process));
    let _ = job_kill(job);
    close(&[ours, process, job]);
    got.map_err(|e| format!("no report from startup_child: {e:?}"))?;
    ensure(
        exited.is_ok_and(|s| s.state == STATUS_EXITED && s.code == 0),
        || format!("startup_child ended {exited:?}"),
    )?;
    report.truncate(info.bytes as usize);
    Ok(report)
}

fn startup_message(env: &Env) -> Result<(), String> {
    let sent = Startup {
        args: vec![b"startup_child".as_slice(), b"one", b"two"],
        env: vec![(b"X".as_slice(), b"1".as_slice())],
        cwd: b"/boot",
        // Version 2's terminal marks travel with the rest (phase 7.5b Task 5), and version
        // 3's flags (phase 7.7 Task 8).
        terminal: 0b101,
        flags: FLAG_SECURE,
    };
    let bytes = encode_startup(&sent)?;
    let pad = vec![b'p'; MSG_MAX_BYTES];
    let over = padded(&sent, &pad, MSG_MAX_BYTES + 1)?;
    let full = padded(&sent, &pad, MSG_MAX_BYTES)?;
    let (elf, _) = program(env, "/boot/bin/startup_child")
        .map_err(|s| format!("GetVmo startup_child: {}", st(s)))?;
    let rounds = startup_round(env, elf, &bytes, Some(&over))
        .and_then(|first| Ok((first, startup_round(env, elf, &full, None)?)));
    close(&[elf]);
    let (first, second) = rounds?;
    let back = Startup::decode(&first).map_err(|s| format!("the report: {}", st(s)))?;
    ensure(back == sent, || format!("startup_child decoded {back:?}"))?;
    ensure(second == full, || {
        format!(
            "startup_child decoded {} bytes of a 64 KiB message differently",
            second.len()
        )
    })
}

fn std_without_startup(env: &Env) -> Result<(), String> {
    std_hello(env, "hellostd0", &[])
}

/// Spawns `hello-std` as `name` with only a `debug_log` and the start-up bytes `startup`; it
/// must exit 0.
fn std_hello(env: &Env, name: &str, startup: &[u8]) -> Result<(), String> {
    let (elf, _) =
        program(env, "/boot/bin/hello-std").map_err(|s| format!("GetVmo hello-std: {}", st(s)))?;
    let limits = JobLimits {
        processes: 1,
        ..JobLimits::UNLIMITED
    };
    let made = (
        job_create(env.job, &limits, 0),
        handle_duplicate(env.log, rights::WRITE | rights::TRANSFER),
    );
    let (Ok(job), Ok(log)) = made else {
        close(&[elf]);
        return Err("no job or log for hello-std".to_string());
    };
    let spawned = spawn(job, elf, None, &[log], b"debug_log\0", name, None, startup);
    close(&[elf]);
    let process = match spawned {
        Ok((_, p)) => p,
        Err(e) => {
            close(&[log, job]);
            return Err(format!("spawn hello-std: {e:?}"));
        }
    };
    let exited = wait_one(process, SIG_EXITED, deadline()).and_then(|_| process_status(process));
    let _ = job_kill(job);
    close(&[process, job]);
    ensure(
        exited.is_ok_and(|s| s.state == STATUS_EXITED && s.code == 0),
        || format!("hello-std ended {exited:?}"),
    )
}

/// Start-up bytes the spawner garbled (plan 7b Review Focus 2, Task 1 review): a valid message
/// short of its last byte, so it is refused whatever it holds.
fn garbled_startup() -> Result<Vec<u8>, String> {
    let mut bytes = encode_startup(&Startup {
        args: vec![b"garbled".as_slice(), b"one"],
        env: vec![(b"X".as_slice(), b"1".as_slice())],
        cwd: b"/boot",
        terminal: 0,
        flags: 0,
    })?;
    ensure(Startup::decode(&bytes).is_ok(), || {
        "the message to garble does not decode".to_string()
    })?;
    bytes.pop();
    ensure(Startup::decode(&bytes).is_err(), || {
        "the garbled message decodes".to_string()
    })?;
    Ok(bytes)
}

/// `startup_garbled`: a `no_std` child (`startup_child`, spawned as `startup_bad`) and a `std`
/// one (`hello-std`, as `hellostdbad`) started with garbled start-up bytes run with no
/// arguments, no environment and working directory `/` (`startup_child` reports what it
/// decoded; `hello-std` exits 0, and xtask checks its line), and each logs `startup message
/// refused: BAD_MESSAGE` at least once (once by construction; xtask checks the lines, which
/// carry the process names).
fn startup_garbled(env: &Env) -> Result<(), String> {
    let bad = garbled_startup()?;
    let (elf, _) = program(env, "/boot/bin/startup_child")
        .map_err(|s| format!("GetVmo startup_child: {}", st(s)))?;
    let round = startup_round_named(env, elf, "startup_bad", &bad, None);
    close(&[elf]);
    let report = round?;
    let back = Startup::decode(&report).map_err(|s| format!("the report: {}", st(s)))?;
    ensure(back == Startup::empty(), || {
        format!("startup_child with garbled bytes decoded {back:?}")
    })?;
    std_hello(env, "hellostdbad", &bad)
}

/// The exit code of a `std` program whose start had no memory (`std`'s PAL,
/// `EXIT_NO_MEMORY_AT_START`).
const STD_EXIT_NO_MEMORY_AT_START: i64 = 102;
/// The exit code of a `std` program that aborted: a panic, or an allocation that failed.
const STD_EXIT_ABORT: i64 = 101;
/// The `frames` cap at which `std_start_out_of_memory` gives up waiting for `hello-std` to run.
const STD_OOM_FRAMES_MAX: u64 = 1024;

fn std_start_out_of_memory(env: &Env) -> Result<(), String> {
    let pad = vec![b'p'; 60 * 1024];
    let startup = encode_startup(&Startup {
        args: vec![b"hello-std".as_slice(), &pad],
        env: Vec::new(),
        cwd: b"/",
        terminal: 0,
        flags: 0,
    })?;
    let (elf, _) =
        program(env, "/boot/bin/hello-std").map_err(|s| format!("GetVmo hello-std: {}", st(s)))?;
    let ramp = || {
        // Caps under which it exited with 102, and with 101.
        let (mut no_memory, mut aborted) = (0, 0);
        for frames in 1..=STD_OOM_FRAMES_MAX {
            let limits = JobLimits {
                processes: 1,
                frames,
                ..JobLimits::UNLIMITED
            };
            let job = job_create(env.job, &limits, 0)
                .map_err(|e| format!("job_create at {frames} frames: {e:?}"))?;
            let process = match spawn(job, elf, None, &[], b"", "hellostdoom", None, &startup) {
                Ok((_, p)) => p,
                Err(Error::NoMemory) => {
                    close(&[job]);
                    continue;
                }
                Err(e) => {
                    close(&[job]);
                    return Err(format!("spawn at {frames} frames: {e:?}"));
                }
            };
            let ended =
                wait_one(process, SIG_EXITED, deadline()).and_then(|_| process_status(process));
            let _ = job_kill(job);
            close(&[process, job]);
            match ended {
                Ok(s) if s.state == STATUS_KILLED => {}
                Ok(s) if s.state == STATUS_EXITED && s.code == STD_EXIT_NO_MEMORY_AT_START => {
                    no_memory += 1;
                }
                Ok(s) if s.state == STATUS_EXITED && s.code == STD_EXIT_ABORT => aborted += 1,
                Ok(s) if s.state == STATUS_EXITED && s.code == 0 => {
                    let pages = startup.len().div_ceil(PAGE) as u64;
                    return ensure(no_memory >= pages, || {
                        format!(
                            "hello-std ran at {frames} frames, exiting with 102 under {no_memory} \
                             caps below and with 101 under {aborted} (its message has {pages} \
                             pages)"
                        )
                    });
                }
                other => return Err(format!("at {frames} frames hello-std ended {other:?}")),
            }
        }
        Err(format!(
            "hello-std never ran with up to {STD_OOM_FRAMES_MAX} frames"
        ))
    };
    let result = ramp();
    close(&[elf]);
    result
}

fn random(_env: &Env) -> Result<(), String> {
    let mut buf = [0u8; 300];
    let ptr = buf.as_mut_ptr() as u64;
    let r = random_get_raw(ptr, 300);
    ensure(r == Error::Invalid as i64, || {
        format!("300 bytes in one call gave {r}")
    })?;
    ensure(buf.iter().all(|&b| b == 0), || {
        "the refused call wrote bytes".to_string()
    })?;
    let r = random_get_raw(ptr, 256);
    ensure(r == 256, || format!("256 bytes in one call gave {r}"))?;
    // All zero with odds of 2^-2048.
    ensure(buf[..256].iter().any(|&b| b != 0), || {
        "256 bytes came back all zero".to_string()
    })?;
    ensure(buf[256..].iter().all(|&b| b == 0), || {
        "the call wrote past 256 bytes".to_string()
    })?;
    let mut long = [0u8; 300];
    random_get(&mut long).map_err(|e| format!("random_get of 300 bytes: {e:?}"))?;
    // The second piece came too: 44 zero bytes have odds of 2^-352.
    ensure(long[256..].iter().any(|&b| b != 0), || {
        "the second piece was not filled".to_string()
    })?;
    let r = random_get_raw(0, 16);
    ensure(r == Error::Fault as i64, || {
        format!("a buffer at address 0 gave {r}")
    })
}

/// Sends an `Echo` of `bytes` on `conn` until `deadline_ns`; the bytes that came back.
fn echo(conn: Handle, bytes: &[u8], deadline_ns: u64) -> Result<Vec<u8>, Error> {
    let mut request = vec![0u8; HEADER_LEN + 4 + bytes.len()];
    let n = Echo { bytes }
        .encode(&mut request)
        .map_err(|_| Error::Invalid)?;
    let mut reply = vec![0u8; HEADER_LEN + 4 + 64.max(bytes.len())];
    let info = call(
        conn,
        &mut request[..n],
        &[],
        &mut reply,
        &mut [],
        deadline_ns,
    )?;
    let reply = &reply[..(info.bytes as usize).min(reply.len())];
    match Echo::decode(reply) {
        Ok(e) => Ok(e.bytes.to_vec()),
        Err(_) => Err(Error::Invalid),
    }
}

fn echo_call(env: &Env) -> Result<(), String> {
    let conn = open(env, "/svc/echo")?;
    let payload = b"selftest says hello";
    let back = echo(conn, payload, deadline());
    close(&[conn]);
    let back = back.map_err(|e| format!("Echo: {e:?}"))?;
    ensure(back == payload, || format!("Echo gave {back:?}"))
}

/// One `opener` (see `app_allowance`): its job, process and `report` channel.
struct Opener {
    job: Handle,
    process: Handle,
    report: Handle,
}

impl Opener {
    /// Starts `opener` from `elf` in a new job below `env.job` (in this program's app), with
    /// a view keeping `/svc/echo`.
    fn start(env: &Env, elf: Handle) -> Result<Opener, String> {
        let quota = quota_create(16).map_err(|e| format!("quota: {e:?}"))?;
        let view = ns::derive(env.view, &["/svc/echo"], &[], quota, deadline())
            .map_err(|s| format!("derive: {}", st(s)))?;
        let limits = JobLimits {
            processes: 1,
            ..JobLimits::UNLIMITED
        };
        let made = (
            job_create(env.job, &limits, 0),
            channel_create(),
            handle_duplicate(env.log, rights::WRITE | rights::TRANSFER),
        );
        let (Ok(job), Ok((ours, theirs)), Ok(log)) = made else {
            let (j, c, l) = made;
            for h in [j.ok(), l.ok()].into_iter().flatten() {
                close(&[h]);
            }
            if let Ok((a, b)) = c {
                close(&[a, b]);
            }
            close(&[view]);
            return Err("no job, channel or log for opener".to_string());
        };
        match spawn(
            job,
            elf,
            None,
            &[log, view, theirs],
            b"debug_log\0ns\0report\0",
            "opener",
            None,
            &[],
        ) {
            Ok((_, process)) => Ok(Opener {
                job,
                process,
                report: ours,
            }),
            Err(e) => {
                close(&[log, view, theirs, ours, job]);
                Err(format!("spawn opener: {e:?}"))
            }
        }
    }

    /// How many connections to `/svc/echo` it holds, as it reports.
    fn count(&self) -> Result<u32, String> {
        let mut report = [0u8; 4];
        let mut info = MsgInfo::default();
        wait_one(self.report, SIG_READABLE | SIG_PEER_CLOSED, deadline())
            .and_then(|_| channel_read(self.report, &mut report, &mut [], &mut info))
            .map_err(|e| format!("no report from opener: {e:?}"))?;
        ensure(info.bytes == 4, || {
            format!("a report of {} bytes", info.bytes)
        })?;
        Ok(u32::from_le_bytes(report))
    }

    /// Closes `report`, so it exits and lets go of its connections; waits for that.
    fn finish(self) -> Result<(), String> {
        close(&[self.report]);
        let exited = wait_one(self.process, SIG_EXITED, deadline())
            .and_then(|_| process_status(self.process));
        let _ = job_kill(self.job);
        close(&[self.process, self.job]);
        ensure(
            exited.is_ok_and(|s| s.state == STATUS_EXITED && s.code == 0),
            || format!("opener ended {exited:?}"),
        )
    }
}

fn app_allowance(env: &Env) -> Result<(), String> {
    let limits = JobLimits {
        processes: 1,
        ..JobLimits::UNLIMITED
    };
    let minted = job_create(env.job, &limits, JOB_NEW_APP);
    if let Ok(j) = minted {
        close(&[j]);
    }
    ensure(minted.err() == Some(Error::AccessDenied), || {
        format!("job_create with JOB_NEW_APP and no APP: {minted:?}")
    })?;
    let (elf, _) =
        program(env, "/boot/bin/opener").map_err(|s| format!("GetVmo opener: {}", st(s)))?;
    let result = (|| {
        let first = Opener::start(env, elf)?;
        let one = first.count();
        let second = match Opener::start(env, elf) {
            Ok(o) => o,
            Err(e) => {
                let _ = first.finish();
                return Err(e);
            }
        };
        let two = second.count();
        let (done_first, done_second) = (first.finish(), second.finish());
        let (one, two) = (one?, two?);
        done_first?;
        done_second?;
        ensure((1..=ECHO_PER_APP).contains(&one), || {
            format!("the first opener got {one} connections")
        })?;
        // Together within one allowance: counted per process they would get 64 each. Not
        // `two == 0`: `echo` may not yet have seen an earlier connection of this app close
        // when the first opener opens, and that one's slot comes free during the second.
        ensure(one + two <= ECHO_PER_APP, || {
            format!("the second opener got {two} beside the first's {one}: per process?")
        })?;
        // Room again once the first let go.
        for attempt in 1..=AGAIN_TRIES {
            let again = Opener::start(env, elf)?;
            let n = again.count();
            again.finish()?;
            let n = n?;
            if n >= 1 {
                let _ = debug_format(
                    env.log,
                    format_args!("app_allowance: {one}, then {two}, then {n} (try {attempt})"),
                );
                return Ok(());
            }
            sleep(100 * MS);
        }
        Err("no room for the app after the first opener ended".to_string())
    })();
    close(&[elf]);
    result
}

fn crashy_backoff_and_give_up(env: &Env) -> Result<(), String> {
    let end = deadline_after(CRASHY_NS);
    let mut pids: Vec<u64> = Vec::new();
    // When the request that armed the last instance's crash was sent, and whether the last
    // instance seen has crashed (set once its connection closes); the gaps from there to the
    // next instance's first answer.
    let mut armed_at: Option<u64> = None;
    let mut crashed = false;
    let mut gaps: Vec<u64> = Vec::new();
    // Each round opens one instance's connection (or finds the service gone); bounded by
    // `end`, which every wait below is.
    while pids.len() < CRASHY_INSTANCES || !crashed {
        if clock_get() >= end {
            return Err(format!("only {} instances in 20 s: {pids:?}", pids.len()));
        }
        let (conn, _) = ns::open_wait(env.view, "/svc/crashy", 0, end)
            .map_err(|s| format!("open /svc/crashy after {pids:?}: {}", st(s)))?;
        let sent = clock_get();
        match echo(conn, b"pid?", end) {
            Ok(bytes) => {
                let answered = clock_get();
                let pid = <[u8; 8]>::try_from(bytes.as_slice())
                    .map(u64::from_le_bytes)
                    .map_err(|_| format!("an answer of {} bytes", bytes.len()))?;
                if !pids.contains(&pid) {
                    // A new instance's first answer: it arms its crash, 50 ms after it
                    // read this request, so after `sent`.
                    pids.push(pid);
                    if let Some(armed) = armed_at.replace(sent) {
                        gaps.push(answered.saturating_sub(armed));
                    }
                }
                let waited = wait_one(conn, SIG_PEER_CLOSED, end);
                if waited.is_err() {
                    close(&[conn]);
                    return Err(format!("instance {pid} did not crash"));
                }
                crashed = true;
            }
            Err(Error::PeerClosed) => crashed = true,
            Err(e) => {
                close(&[conn]);
                return Err(format!("Echo after {pids:?}: {e:?}"));
            }
        }
        close(&[conn]);
    }
    ensure(pids.len() == CRASHY_INSTANCES, || {
        format!("{} distinct instances: {pids:?}", pids.len())
    })?;
    ensure(gaps.len() == CRASHY_GAPS_MS.len(), || {
        format!("gaps {gaps:?}")
    })?;
    for (i, (&gap, &least)) in gaps.iter().zip(&CRASHY_GAPS_MS).enumerate() {
        ensure(gap >= least * MS, || {
            format!(
                "restart {} answered {} ms after the request that armed the crash, before \
                 {least} ms",
                i + 1,
                gap / MS
            )
        })?;
    }
    let gaps_ms: Vec<u64> = gaps.iter().map(|g| g / MS).collect();
    let _ = debug_format(
        env.log,
        format_args!("crashy instances {pids:?}, restart gaps {gaps_ms:?} ms"),
    );
    // Given up on: no instance answers, the mount stays dead.
    let given_up = deadline_after(GIVEN_UP_NS);
    while clock_get() < given_up {
        match ns::open(env.view, "/svc/crashy", 0, deadline()) {
            Err(UNAVAILABLE) => {}
            Ok((conn, _)) => {
                close(&[conn]);
                return Err("a fifth instance answered".to_string());
            }
            Err(s) => return Err(format!("open after giving up: {}", st(s))),
        }
        sleep(100 * MS);
    }
    Ok(())
}

fn quota_keeper(env: &Env) -> Result<(), String> {
    let conn = open(env, "/svc/keeper")?;
    let (quota, used) = match quota_create(KEEP_QUOTA_PAGES)
        .and_then(|q| handle_duplicate(q, rights::READ).map(|r| (q, r)))
    {
        Ok(pair) => pair,
        Err(e) => {
            close(&[conn]);
            return Err(format!("quota: {e:?}"));
        }
    };
    let bytes = vec![0x5au8; KEEP_BYTES];
    let mut request = vec![0u8; HEADER_LEN + 4 + KEEP_BYTES];
    let mut reply = [0u8; HEADER_LEN];
    let kept = Keep { bytes: &bytes }
        .encode(&mut request)
        .map_err(|_| Error::Invalid)
        .and_then(|n| {
            call(
                conn,
                &mut request[..n],
                &[quota],
                &mut reply,
                &mut [],
                deadline(),
            )
        });
    let status = kept.map(|info| {
        Header::decode(&reply[..(info.bytes as usize).min(HEADER_LEN)]).map_or(-1, |h| h.status)
    });
    if status.is_err() {
        // Not sent, or sent and lost: closing what may no longer be ours is harmless.
        close(&[quota]);
    }
    let held = quota_used(used);
    close(&[conn]);
    let result = (|| {
        ensure(status == Ok(OK), || format!("Keep: {status:?}"))?;
        ensure(held.is_ok_and(|p| p >= 3), || {
            format!("quota_used {held:?} while kept")
        })?;
        // The keeper drops it when the connection closes: polled every 10 ms, for as long as
        // any answer may take. The property is that the use falls back, not how fast: the
        // keeper is another process, and the host may be busy.
        let until = deadline();
        loop {
            match quota_used(used) {
                Ok(0) => return Ok(()),
                Ok(n) if clock_get() >= until => {
                    return Err(format!("quota_used {n} 20 s after closing"));
                }
                Ok(_) => sleep(10 * MS),
                Err(e) => return Err(format!("quota_used: {e:?}")),
            }
        }
    })();
    close(&[used]);
    result
}

/// Sends `nsd` [`GARBAGE_ROUNDS`] messages it does not understand, each with 16 handles, then
/// shows it still opens connections. Before 64-bit handle values, a server's slots retired
/// after about 524 000 reuses each; this does not reach that, it shows that the server closes
/// what it gets and goes on.
fn garbage_handles(env: &Env) -> Result<(), String> {
    let mut request = [0u8; HEADER_LEN];
    let mut reply = [0u8; HEADER_LEN];
    for round in 0..GARBAGE_ROUNDS {
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        for (i, h) in handles.iter_mut().enumerate() {
            match handle_duplicate(env.log, rights::WRITE | rights::TRANSFER) {
                Ok(dup) => *h = dup,
                Err(e) => {
                    close(&handles[..i]);
                    return Err(format!("round {round}: handle_duplicate: {e:?}"));
                }
            }
        }
        Header::new(GARBAGE_ORDINAL)
            .encode(&mut request)
            .map_err(|s| format!("encode: {}", st(s)))?;
        let got = call(
            env.view,
            &mut request,
            &handles,
            &mut reply,
            &mut [],
            deadline(),
        );
        let status = match got {
            Ok(info) => {
                Header::decode(&reply[..(info.bytes as usize).min(HEADER_LEN)]).map(|h| h.status)
            }
            Err(e) => {
                // Not sent, or sent and lost: closing what may no longer be ours is harmless
                // (a stale value names nothing).
                close(&handles);
                return Err(format!("round {round}: call: {e:?}"));
            }
        };
        ensure(status == Ok(UNSUPPORTED), || match status {
            Ok(s) => format!("round {round}: the reply was {}", st(s)),
            Err(s) => format!("round {round}: a garbled reply: {}", st(s)),
        })?;
    }
    let conn = ns::open(env.view, "/svc/echo", 0, deadline())
        .map(|(conn, _)| conn)
        .map_err(|s| format!("open /svc/echo after the garbage: {}", st(s)))?;
    let back = echo(conn, b"after garbage", deadline());
    close(&[conn]);
    let back = back.map_err(|e| format!("Echo after the garbage: {e:?}"))?;
    ensure(back == b"after garbage", || format!("Echo gave {back:?}"))
}

/// One driver as `List` shows it: name, device, state, restarts, pid.
type Driver = (String, String, u32, u32, u64);

/// `List` on a connection to `/svc/devices` or `/admin/devices`.
fn list_drivers(conn: Handle) -> Result<Vec<Driver>, String> {
    let mut request = [0u8; HEADER_LEN];
    let n = List
        .encode(&mut request)
        .map_err(|s| format!("encode List: {}", st(s)))?;
    let mut reply = vec![0u8; sumi_abi::MSG_MAX_BYTES];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let info = call(
        conn,
        &mut request[..n],
        &[],
        &mut reply,
        &mut handles,
        deadline(),
    )
    .map_err(|e| format!("List: {e:?}"))?;
    close(&handles[..(info.handles as usize).min(MSG_MAX_HANDLES)]);
    let reply = &reply[..(info.bytes as usize).min(reply.len())];
    let header = Header::decode(reply).map_err(|s| format!("List reply: {}", st(s)))?;
    if header.status != OK {
        return Err(format!("List: {}", st(header.status)));
    }
    let list = ListReply::decode(reply).map_err(|s| format!("List reply: {}", st(s)))?;
    Ok(list
        .entries
        .iter()
        .map(|e| {
            (
                e.name.to_string(),
                e.device.to_string(),
                e.state,
                e.restarts,
                e.pid,
            )
        })
        .collect())
}

/// The driver `name` in `drivers`.
fn driver<'a>(drivers: &'a [Driver], name: &str) -> Result<&'a Driver, String> {
    drivers
        .iter()
        .find(|d| d.0 == name)
        .ok_or_else(|| format!("no {name} in {drivers:?}"))
}

const KEYBOARD_DRIVER: &str = if cfg!(target_arch = "aarch64") {
    "keyboard"
} else {
    "i8042"
};

fn devices_list(env: &Env) -> Result<(), String> {
    let conn = open(env, "/svc/devices")?;
    let drivers = list_drivers(conn);
    close(&[conn]);
    let drivers = drivers?;
    let d = driver(&drivers, KEYBOARD_DRIVER)?;
    ensure(
        d.1 == if cfg!(target_arch = "aarch64") {
            "pci 00:04.0 1af4:1052"
        } else {
            "isa i8042"
        },
        || format!("{KEYBOARD_DRIVER}'s device is {:?}", d.1),
    )?;
    ensure(d.2 == devices::RUNNING && d.3 == 0 && d.4 != 0, || {
        format!("{KEYBOARD_DRIVER} is not running with 0 restarts: {d:?}")
    })?;
    let d = driver(&drivers, "virtio-blk")?;
    ensure(
        d.1 == if cfg!(target_arch = "aarch64") {
            "pci 00:02.0 1af4:1042"
        } else {
            "pci 00:03.0 1af4:1042"
        },
        || format!("virtio-blk's device is {:?}", d.1),
    )?;
    ensure(d.2 == devices::RUNNING && d.3 == 0 && d.4 != 0, || {
        format!("virtio-blk is not running with 0 restarts: {d:?}")
    })
}

/// The status of the reply to the request `encode` writes (whole, with its header) on `conn`,
/// and the handles it brought.
fn status_of(
    conn: Handle,
    what: &str,
    encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
) -> Result<(Status, Vec<Handle>), String> {
    let mut request = vec![0u8; HEADER_LEN + 64];
    let n = encode(&mut request).map_err(|s| format!("encode {what}: {}", st(s)))?;
    let mut reply = vec![0u8; sumi_abi::MSG_MAX_BYTES];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let info = call(
        conn,
        &mut request[..n],
        &[],
        &mut reply,
        &mut handles,
        deadline(),
    )
    .map_err(|e| format!("{what}: {e:?}"))?;
    let handles = handles[..(info.handles as usize).min(MSG_MAX_HANDLES)].to_vec();
    match Header::decode(&reply[..(info.bytes as usize).min(reply.len())]) {
        Ok(header) => Ok((header.status, handles)),
        Err(s) => {
            close(&handles);
            Err(format!("{what} reply: {}", st(s)))
        }
    }
}

/// Fails unless the request `encode` writes on `conn` is answered `want` with no handle.
fn expect_status(
    conn: Handle,
    what: &str,
    want: Status,
    encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
) -> Result<(), String> {
    let (status, handles) = status_of(conn, what, encode)?;
    close(&handles);
    ensure(status == want && handles.is_empty(), || {
        format!(
            "{what}: {} with {} handles, not {}",
            st(status),
            handles.len(),
            st(want)
        )
    })
}

fn devices_split(env: &Env) -> Result<(), String> {
    let denied = from_error(Error::AccessDenied);
    let conn = open(env, "/svc/devices")?;
    let result = (|| {
        let before = driver(&list_drivers(conn)?, KEYBOARD_DRIVER)?.clone();
        expect_status(conn, "Restart on /svc/devices", denied, |b| {
            Restart {
                name: KEYBOARD_DRIVER,
            }
            .encode(b)
        })?;
        let grant = Grant {
            name: KEYBOARD_DRIVER,
            action: ACTION_RESTART,
            app: env.app,
        };
        expect_status(conn, "Grant on /svc/devices", denied, |b| grant.encode(b))?;
        let after = driver(&list_drivers(conn)?, KEYBOARD_DRIVER)?.clone();
        ensure(after == before && after.2 == devices::RUNNING, || {
            format!("{KEYBOARD_DRIVER} after the refused restart: {after:?} (before: {before:?})")
        })
    })();
    close(&[conn]);
    result?;
    match ns::open(env.view, "/svc/devices/admin", 0, deadline()) {
        Err(NOT_FOUND) => Ok(()),
        Ok((c, _)) => {
            close(&[c]);
            Err("/svc/devices/admin opened".to_string())
        }
        Err(s) => Err(format!("/svc/devices/admin: {}, not NOT_FOUND", st(s))),
    }
}

/// A connection to `/dev/blk0` with one attached memory object of `bytes` bytes (this
/// process keeps a handle to read and write it).
struct Blk {
    conn: Handle,
    vmo: Handle,
    id: u32,
}

impl Blk {
    /// Opens `/dev/blk0` (until `end`, while it is not there yet, or `BUSY` because the driver
    /// has not yet seen a connection this program just closed) and attaches a new object of
    /// `bytes` bytes.
    fn open(env: &Env, bytes: usize, end: u64) -> Result<Blk, String> {
        Blk::open_with(env, bytes, end, 0)
    }

    /// As [`Blk::open`], with the open's `flags` (`dir::WRITE` to write).
    fn open_with(env: &Env, bytes: usize, end: u64, flags: u32) -> Result<Blk, String> {
        let conn = loop {
            match ns::open_wait(env.view, "/dev/blk0", flags, end) {
                Ok((conn, _)) => break conn,
                Err(BUSY) if clock_get() < end => sleep(10 * MS),
                Err(s) => return Err(format!("open /dev/blk0: {}", st(s))),
            }
        };
        let attached = (|| {
            let vmo = vmo_create(bytes as u64).map_err(|e| format!("vmo: {e:?}"))?;
            let id = attach(conn, vmo);
            match id {
                Ok(id) => Ok((vmo, id)),
                Err(e) => {
                    close(&[vmo]);
                    Err(e)
                }
            }
        })();
        match attached {
            Ok((vmo, id)) => Ok(Blk { conn, vmo, id }),
            Err(e) => {
                close(&[conn]);
                Err(e)
            }
        }
    }

    /// A `Read` or `Write` of `count` sectors from `sector` at `offset` in the object: its
    /// status.
    fn io(&self, ordinal: u32, offset: u64, sector: u64, count: u32) -> Result<Status, String> {
        let io = Io {
            id: self.id,
            offset,
            sector,
            count,
        };
        let mut request = [0u8; 64];
        let n = io
            .encode(ordinal, &mut request)
            .map_err(|s| format!("encode Io: {}", st(s)))?;
        blk_status(self.conn, &mut request[..n])
    }

    /// The object's bytes at `offset`.
    fn bytes(&self, offset: u64, len: usize) -> Result<Vec<u8>, String> {
        let mut buf = vec![0u8; len];
        vmo_read(self.vmo, offset, &mut buf).map_err(|e| format!("vmo_read: {e:?}"))?;
        Ok(buf)
    }
}

impl Drop for Blk {
    fn drop(&mut self) {
        close(&[self.conn, self.vmo]);
    }
}

/// `call` of `request` (no handles) on the disk connection `conn`: the reply's status.
fn blk_status(conn: Handle, request: &mut [u8]) -> Result<Status, String> {
    let mut reply = [0u8; 64];
    let info = call(conn, request, &[], &mut reply, &mut [], deadline())
        .map_err(|e| format!("block request: {e:?}"))?;
    Header::decode(&reply[..(info.bytes as usize).min(reply.len())])
        .map(|h| h.status)
        .map_err(|s| format!("block reply: {}", st(s)))
}

/// Attaches (a duplicate of) `vmo` on the disk connection `conn`: its id.
fn attach(conn: Handle, vmo: Handle) -> Result<u32, String> {
    let dup = handle_duplicate(vmo, rights::READ | rights::WRITE | rights::TRANSFER)
        .map_err(|e| format!("duplicate: {e:?}"))?;
    let mut request = [0u8; HEADER_LEN];
    let n = AttachVmo
        .encode(&mut request)
        .map_err(|s| format!("encode AttachVmo: {}", st(s)))?;
    let mut reply = [0u8; 64];
    let info = call(
        conn,
        &mut request[..n],
        &[dup],
        &mut reply,
        &mut [],
        deadline(),
    );
    let info = match info {
        Ok(i) => i,
        Err(e) => {
            // Not sent: the duplicate is still ours.
            close(&[dup]);
            return Err(format!("AttachVmo: {e:?}"));
        }
    };
    let reply = &reply[..(info.bytes as usize).min(reply.len())];
    match Attached::decode(reply) {
        Ok(a) => Ok(a.id),
        Err(_) => Err(format!(
            "AttachVmo: {}",
            st(Header::decode(reply).map_or(BAD_PATH, |h| h.status))
        )),
    }
}

/// The disk's bytes from sector `first` on, `READS_IN_FLIGHT` times 64 KiB of them, read one
/// request at a time: what the reads in flight must also give (the disk is a Kura disk, whose
/// bytes the test does not know).
fn disk_reference(env: &Env, first: u64) -> Result<Vec<u8>, String> {
    let blk = Blk::open(env, IO_BYTES, deadline())?;
    let mut want = Vec::new();
    for i in 0..READS_IN_FLIGHT {
        let sector = first + (i * IO_SECTORS as usize) as u64;
        let status = blk.io(block::READ, 0, sector, IO_SECTORS)?;
        ensure(status == OK, || format!("read sector {sector}: {}", st(status)))?;
        want.extend(blk.bytes(0, IO_BYTES)?);
    }
    Ok(want)
}

fn disk_info(env: &Env) -> Result<(), String> {
    let conn = open_blk0_reader(env)?;
    let result = (|| {
        let mut request = [0u8; HEADER_LEN];
        let n = GetInfo
            .encode(&mut request)
            .map_err(|s| format!("encode GetInfo: {}", st(s)))?;
        let mut reply = [0u8; 64];
        let info = call(
            conn,
            &mut request[..n],
            &[],
            &mut reply,
            &mut [],
            deadline(),
        )
        .map_err(|e| format!("GetInfo: {e:?}"))?;
        let info = Info::decode(&reply[..(info.bytes as usize).min(reply.len())])
            .map_err(|s| format!("GetInfo reply: {}", st(s)))?;
        // The medium generation is the driver's clock at its start (invariant D17): any value.
        let want = Info {
            sectors: DISK_SECTORS,
            sector_size: SECTOR as u32,
            read_only: false,
            generation: info.generation,
        };
        ensure(info == want, || format!("GetInfo: {info:?}"))
    })();
    close(&[conn]);
    result
}

/// The stamp on the reply to `request` (whole, with its header) on `conn`.
fn reply_stamp(conn: Handle, request: &mut [u8], what: &str) -> Result<Stamp, String> {
    let mut reply = vec![0u8; sumi_abi::MSG_MAX_BYTES];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let info = call(conn, request, &[], &mut reply, &mut handles, deadline())
        .map_err(|e| format!("{what}: {e:?}"))?;
    close(&handles[..(info.handles as usize).min(MSG_MAX_HANDLES)]);
    Ok(info.stamp)
}

/// The stamp on a reply to the header-only request `encode` writes, on a connection to `path`.
fn stamp_from(
    env: &Env,
    path: &str,
    encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
) -> Result<Stamp, String> {
    let mut request = vec![0u8; HEADER_LEN + 64];
    let n = encode(&mut request).map_err(|s| format!("encode for {path}: {}", st(s)))?;
    let conn = if path == "/dev/blk0" {
        open_blk0_reader(env)?
    } else {
        open(env, path)?
    };
    let stamp = reply_stamp(conn, &mut request[..n], path);
    close(&[conn]);
    stamp
}

fn drivers_in_devd_app(env: &Env) -> Result<(), String> {
    let devd = stamp_from(env, "/svc/devices", |b| List.encode(b))?;
    let blk = stamp_from(env, "/dev/blk0", |b| GetInfo.encode(b))?;
    let echo = stamp_from(env, "/svc/echo", |b| Echo { bytes: b"app" }.encode(b))?;
    let conn = open(env, "/svc/devices")?;
    let drivers = list_drivers(conn);
    close(&[conn]);
    let drivers = drivers?;
    let d = driver(&drivers, "virtio-blk")?;
    ensure(d.4 == blk.pid && blk.pid != devd.pid, || {
        format!(
            "/dev/blk0 answered from pid {}, virtio-blk is {}, devd {}",
            blk.pid, d.4, devd.pid
        )
    })?;
    ensure(blk.app == devd.app && devd.app != 0, || {
        format!("virtio-blk is in app {}, devd in app {}", blk.app, devd.app)
    })?;
    ensure(echo.app != devd.app && echo.app != 0, || {
        format!("echo is in app {}, as devd", echo.app)
    })
}

fn disk_read(env: &Env) -> Result<(), String> {
    let blk = Blk::open(env, PAGE, deadline())?;
    let status = blk.io(block::READ, 0, 1, 1)?;
    ensure(status == OK, || format!("read sector 1: {}", st(status)))?;
    let bytes = blk.bytes(0, 8)?;
    ensure(bytes == *b"EFI PART", || format!("sector 1 reads {bytes:x?}"))
}

fn disk_write_flush(env: &Env) -> Result<(), String> {
    let blk = Blk::open_with(env, 2 * PAGE, deadline(), dir::WRITE)?;
    let pattern: Vec<u8> = (0..SECTOR).map(|i| (i * 13 + 5) as u8).collect();
    vmo_write(blk.vmo, 0, &pattern).map_err(|e| format!("vmo_write: {e:?}"))?;
    let status = blk.io(block::WRITE, 0, WRITE_SECTOR, 1)?;
    ensure(status == OK, || format!("write sector 100: {}", st(status)))?;
    let mut flush = [0u8; HEADER_LEN];
    let n = Flush
        .encode(&mut flush)
        .map_err(|s| format!("encode Flush: {}", st(s)))?;
    let status = blk_status(blk.conn, &mut flush[..n])?;
    ensure(status == OK, || format!("flush: {}", st(status)))?;
    // Into the object's second page, so the read is not the write's leftovers.
    let status = blk.io(block::READ, PAGE as u64, WRITE_SECTOR, 1)?;
    ensure(status == OK, || format!("read sector 100: {}", st(status)))?;
    let back = blk.bytes(PAGE as u64, SECTOR)?;
    ensure(back == pattern, || {
        format!("sector 100 reads back {:x?}", &back[..8])
    })
}

/// An open of `/dev/blk0` without `WRITE`: a write to sector 100 is `AccessDenied`, a read
/// still works.
fn disk_write_needs_write_flag(env: &Env) -> Result<(), String> {
    let blk = Blk::open(env, PAGE, deadline())?;
    let status = blk.io(block::WRITE, 0, WRITE_SECTOR, 1)?;
    let denied = from_error(Error::AccessDenied);
    ensure(status == denied, || {
        format!("write without WRITE: {}, not AccessDenied", st(status))
    })?;
    let status = blk.io(block::READ, 0, WRITE_SECTOR, 1)?;
    ensure(status == OK, || {
        format!("read without WRITE: {}", st(status))
    })
}

/// Sends `READS_IN_FLIGHT` reads of 64 KiB on `blk` without waiting: read `i` takes sectors
/// `first + 128 i` on into the object at `64 KiB × i`, with `txid` `TXID_BASE + i`.
fn send_reads(blk: &Blk, first: u64) -> Result<(), String> {
    for i in 0..READS_IN_FLIGHT {
        let io = Io {
            id: blk.id,
            offset: (i * IO_BYTES) as u64,
            sector: first + i as u64 * u64::from(IO_SECTORS),
            count: IO_SECTORS,
        };
        let mut request = [0u8; 64];
        let n = io
            .encode(block::READ, &mut request)
            .map_err(|s| format!("encode Io: {}", st(s)))?;
        sumi_proto::header::set_txid(&mut request, TXID_BASE + i as u32)
            .map_err(|s| format!("txid: {}", st(s)))?;
        channel_write(blk.conn, &request[..n], &[]).map_err(|e| format!("read {i}: {e:?}"))?;
    }
    Ok(())
}

/// The next reply on `conn` (waiting until `end`): its header, or `None` once the connection
/// is closed.
fn next_reply(conn: Handle, end: u64) -> Result<Option<Header>, String> {
    let mut buf = [0u8; 64];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let mut info = MsgInfo::default();
    loop {
        match channel_read(conn, &mut buf, &mut handles, &mut info) {
            Ok(()) => {
                close(&handles[..(info.handles as usize).min(MSG_MAX_HANDLES)]);
                let msg = &buf[..(info.bytes as usize).min(buf.len())];
                return Header::decode(msg)
                    .map(Some)
                    .map_err(|s| format!("a reply: {}", st(s)));
            }
            Err(Error::PeerClosed) => return Ok(None),
            Err(Error::ShouldWait) => {
                wait_one(conn, SIG_READABLE | SIG_PEER_CLOSED, end)
                    .map_err(|e| format!("{e:?} waiting for a reply"))?;
            }
            Err(e) => return Err(format!("read a reply: {e:?}")),
        }
    }
}

/// Whether read `i` of [`send_reads`] landed in `blk`'s object as `want` (the
/// [`disk_reference`] of its first sector) has it.
fn check_read(blk: &Blk, want: &[u8], i: usize) -> Result<(), String> {
    let bytes = blk.bytes((i * IO_BYTES) as u64, IO_BYTES)?;
    ensure(bytes == want[i * IO_BYTES..(i + 1) * IO_BYTES], || {
        format!("read {i} differs from the reference read")
    })
}

fn disk_rules(env: &Env) -> Result<(), String> {
    let blk = Blk::open(env, READS_IN_FLIGHT * IO_BYTES, deadline())?;
    // An offset that is not a multiple of 512.
    let status = blk.io(block::READ, 100, 7, 1)?;
    let invalid = from_error(Error::Invalid);
    ensure(status == invalid, || {
        format!("a read at offset 100: {}, not Invalid", st(status))
    })?;
    // 16 reads of 64 KiB in flight on one connection: more than the queue holds at once.
    let first = 1024;
    let want = disk_reference(env, first)?;
    send_reads(&blk, first)?;
    let mut seen = Vec::new();
    while seen.len() < READS_IN_FLIGHT {
        let header = next_reply(blk.conn, deadline())?.ok_or("the disk closed the connection")?;
        let i = header.txid.wrapping_sub(TXID_BASE) as usize;
        ensure(i < READS_IN_FLIGHT && !seen.contains(&i), || {
            format!("an unexpected reply {header:?}")
        })?;
        ensure(header.status == OK, || {
            format!("read {i}: {}", st(header.status))
        })?;
        seen.push(i);
    }
    for i in 0..READS_IN_FLIGHT {
        check_read(&blk, &want, i)?;
    }
    drop(blk);
    // With 8 connections open, a ninth is BUSY.
    let mut conns = Vec::new();
    let opened = (|| {
        for i in 0..BLK_MAX_CLIENTS {
            // The first waits out a writer still draining; once one reader is in, no writer
            // is, and the rest are admitted at once.
            let conn = if i == 0 {
                open_blk0_reader(env)?
            } else {
                ns::open(env.view, "/dev/blk0", 0, deadline())
                    .map_err(|s| format!("connection {i}: {}", st(s)))?
                    .0
            };
            conns.push(conn);
        }
        match ns::open(env.view, "/dev/blk0", 0, deadline()) {
            Err(BUSY) => Ok(()),
            Ok((conn, _)) => {
                close(&[conn]);
                Err("a ninth connection was let in".to_string())
            }
            Err(s) => Err(format!("a ninth connection: {}", st(s))),
        }
    })();
    close(&conns);
    opened
}

/// Restarts the disk driver with [`send_reads`]'s 16 reads in flight on each of the driver's 8
/// connections (128 reads of 64 KiB: most wait in its FIFO), so the kill lands in mid-I/O.
/// Should every read still finish first (a fast host), it tries again, at most
/// `RESTART_ATTEMPTS` times in all (under the driver's `max_restarts`, 5).
fn blk_driver_restart_mid_io(env: &Env) -> Result<(), String> {
    let ctl = open(env, "/admin/devices")?;
    let result = (|| {
        let mut before = driver(&list_drivers(ctl)?, "virtio-blk")?.clone();
        ensure(before.3 == 0, || {
            format!("virtio-blk restarted already: {before:?}")
        })?;
        for attempt in 1..=RESTART_ATTEMPTS {
            let cut = restart_mid_io(env, ctl)?;
            let after = driver(&list_drivers(ctl)?, "virtio-blk")?.clone();
            ensure(
                after.2 == devices::RUNNING && after.3 == attempt as u32 && after.4 != before.4,
                || format!("virtio-blk after restart {attempt}: {after:?} (before: {before:?})"),
            )?;
            let _ = debug_format(
                env.log,
                format_args!(
                    "virtio-blk restarted: pid {} -> {}, {cut} of {} reads cut off",
                    before.4,
                    after.4,
                    BLK_MAX_CLIENTS * READS_IN_FLIGHT
                ),
            );
            if cut > 0 {
                break;
            }
            before = after;
        }
        Ok(())
    })();
    close(&[ctl]);
    result
}

/// One restart of [`blk_driver_restart_mid_io`] through `ctl`: the number of reads the
/// connections' closing cut off. Each read either succeeds (with the right data) or its
/// connection closes first; the restarted driver then serves again.
fn restart_mid_io(env: &Env, ctl: Handle) -> Result<usize, String> {
    let first = 4096;
    let want = disk_reference(env, first)?;
    let sector7 = {
        let blk = Blk::open(env, PAGE, deadline())?;
        let status = blk.io(block::READ, 0, 7, 1)?;
        ensure(status == OK, || format!("read sector 7: {}", st(status)))?;
        blk.bytes(0, SECTOR)?
    };
    let mut blks = Vec::new();
    for _ in 0..BLK_MAX_CLIENTS {
        blks.push(Blk::open(env, READS_IN_FLIGHT * IO_BYTES, deadline())?);
    }
    for blk in &blks {
        send_reads(blk, first)?;
    }
    let mut request = vec![0u8; HEADER_LEN + 1 + 10];
    let n = Restart { name: "virtio-blk" }
        .encode(&mut request)
        .map_err(|s| format!("encode Restart: {}", st(s)))?;
    let mut reply = [0u8; HEADER_LEN];
    let info = call(ctl, &mut request[..n], &[], &mut reply, &mut [], deadline())
        .map_err(|e| format!("Restart: {e:?}"))?;
    let status = Header::decode(&reply[..(info.bytes as usize).min(HEADER_LEN)])
        .map_or(BAD_PATH, |h| h.status);
    ensure(status == OK, || format!("Restart: {}", st(status)))?;
    let mut done = 0;
    for (c, blk) in blks.iter().enumerate() {
        let mut seen = Vec::new();
        while let Some(header) = next_reply(blk.conn, deadline())? {
            let i = header.txid.wrapping_sub(TXID_BASE) as usize;
            ensure(i < READS_IN_FLIGHT && !seen.contains(&i), || {
                format!("connection {c}: an unexpected reply {header:?}")
            })?;
            ensure(header.status == OK, || {
                format!("connection {c}: read {i}: {}", st(header.status))
            })?;
            check_read(blk, &want, i).map_err(|e| format!("connection {c}: {e}"))?;
            seen.push(i);
        }
        done += seen.len();
    }
    drop(blks);
    let blk = Blk::open(env, PAGE, deadline_after(RESTART_NS))
        .map_err(|e| format!("after the restart: {e}"))?;
    let status = blk.io(block::READ, 0, 7, 1)?;
    ensure(status == OK, || {
        format!("read sector 7 after the restart: {}", st(status))
    })?;
    ensure(blk.bytes(0, SECTOR)? == sector7, || {
        "sector 7 reads differently after the restart".to_string()
    })?;
    Ok(BLK_MAX_CLIENTS * READS_IN_FLIGHT - done)
}

/// A loss invalidates the input trace being checked by the self-test.
fn read_events(conn: Handle, into: &mut Vec<InputEvent>) -> Result<(), String> {
    let mut buf = vec![0u8; HEADER_LEN + 1 + 16 * input::MAX_EVENTS];
    // Bounded: a reader that never runs dry is a driver gone wrong.
    for _ in 0..1024 {
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        let mut info = MsgInfo::default();
        match channel_read(conn, &mut buf, &mut handles, &mut info) {
            Ok(()) => {
                close(&handles[..(info.handles as usize).min(MSG_MAX_HANDLES)]);
                let msg = &buf[..(info.bytes as usize).min(buf.len())];
                if info.handles != 0 {
                    return Err("handles on input channel".to_string());
                }
                match DeviceMessage::decode(msg, &mut 0)
                    .map_err(|s| format!("bad input: {}", st(s)))?
                {
                    DeviceMessage::Events(events) => into.extend(events.events),
                    DeviceMessage::Reset(_) => {
                        return Err("input lost during self-test".to_string());
                    }
                }
            }
            Err(Error::ShouldWait) => return Ok(()),
            Err(e) => return Err(format!("read events: {e:?}")),
        }
    }
    Err("more than 1024 messages at once".to_string())
}

/// Whether the key events are xtask's `sendkey a` and `sendkey shift-b`: `Ok(false)` while
/// they may still come, `Err` once they cannot.
fn keys_done(keys: &[(u16, i32)]) -> Result<bool, String> {
    let first = [
        (USAGE_A, 1),
        (USAGE_A, 0),
        (USAGE_LEFT_SHIFT, 1),
        (USAGE_B, 1),
    ];
    let lasts = [
        [(USAGE_B, 0), (USAGE_LEFT_SHIFT, 0)],
        [(USAGE_LEFT_SHIFT, 0), (USAGE_B, 0)],
    ];
    let fits = keys.iter().enumerate().all(|(i, k)| match i {
        0..4 => *k == first[i],
        4 | 5 => lasts.iter().any(|l| l[..=i - 4] == keys[4..=i]),
        _ => false,
    });
    if !fits {
        return Err(format!("unexpected keys {keys:x?}"));
    }
    Ok(keys.len() == 6)
}

fn input(env: &Env) -> Result<(), String> {
    let end = deadline_after(INPUT_NS);
    let (kbd, _) = ns::open_wait(env.view, "/dev/kbd0", 0, end)
        .map_err(|s| format!("open /dev/kbd0: {}", st(s)))?;
    env.kbd.set(Some(kbd));
    let (mouse, _) = ns::open_wait(env.view, "/dev/mouse0", 0, end)
        .map_err(|s| format!("open /dev/mouse0: {}", st(s)))?;
    let port = match port_create() {
        Ok(p) => p,
        Err(e) => {
            close(&[mouse]);
            return Err(format!("port: {e:?}"));
        }
    };
    let result = input_events(env, kbd, mouse, port, end);
    close(&[mouse, port]);
    result
}

/// `input`'s events, read from `kbd` and `mouse` through `port` until `end`.
fn input_events(
    env: &Env,
    kbd: Handle,
    mouse: Handle,
    port: Handle,
    end: u64,
) -> Result<(), String> {
    let watch = |h: Handle, key: u64| {
        wait_async(h, SIG_READABLE | SIG_PEER_CLOSED, port, key)
            .map_err(|e| format!("watch: {e:?}"))
    };
    watch(kbd, 1)?;
    watch(mouse, 2)?;
    let _ = debug_write(env.log, "ready for input");
    let (mut keys, mut rel, mut buttons) = (Vec::new(), (0i32, 0i32), Vec::new());
    loop {
        let packet = port_wait(port, end).map_err(|e| {
            format!("{e:?} waiting for input: keys {keys:x?}, rel {rel:?}, buttons {buttons:?}")
        })?;
        let (conn, name) = if packet.key == 1 {
            (kbd, "kbd0")
        } else {
            (mouse, "mouse0")
        };
        let mut events = Vec::new();
        read_events(conn, &mut events).map_err(|e| format!("{name}: {e}"))?;
        if packet.data[1] & u64::from(SIG_PEER_CLOSED) != 0 && events.is_empty() {
            return Err(format!("{name} closed"));
        }
        for e in events {
            match (e.kind, e.code) {
                (input::KEY, code) if packet.key == 1 => keys.push((code, e.value)),
                (input::REL, 0) => rel.0 += e.value,
                (input::REL, 1) => rel.1 += e.value,
                (input::BUTTON, code) => buttons.push((code, e.value)),
                _ => return Err(format!("{name}: unexpected event {e:?}")),
            }
        }
        let keys_in = keys_done(&keys)?;
        ensure(
            buttons.iter().zip([(1, 1), (1, 0)]).all(|(b, w)| *b == w) && buttons.len() <= 2,
            || format!("unexpected buttons {buttons:?}"),
        )?;
        // The buttons come after the move, on the same connection: once both are in, so is
        // every motion event.
        if keys_in && buttons.len() == 2 {
            ensure(rel == (10, -5), || {
                format!("motion sums to {rel:?}, not (10, -5)")
            })?;
            let _ = debug_format(
                env.log,
                format_args!("input: keys {keys:x?}, motion {rel:?}, buttons {buttons:?}"),
            );
            return Ok(());
        }
        watch(conn, packet.key)?;
    }
}

fn kbd_busy(env: &Env) -> Result<(), String> {
    // `input`'s reader, or one of its own if `input` failed before opening it.
    let first = match env.kbd.take() {
        Some(conn) => conn,
        None => open(env, "/dev/kbd0")?,
    };
    let second = ns::open(env.view, "/dev/kbd0", 0, deadline());
    close(&[first]);
    match second {
        Err(BUSY) => Ok(()),
        Ok((conn, _)) => {
            close(&[conn]);
            Err("a second reader of /dev/kbd0 was let in".to_string())
        }
        Err(s) => Err(format!("a second open of /dev/kbd0: {}", st(s))),
    }
}

fn node_refused(env: &Env) -> Result<(), String> {
    let denied = from_error(Error::AccessDenied);
    let refused =
        |conn: Handle, path: &str, what: &str| match ns::open(conn, path, dir::NODE, deadline()) {
            Err(s) if s == denied => Ok(()),
            Err(s) => Err(format!("NODE open of {what}: {}, not ACCESS_DENIED", st(s))),
            Ok((conn, _)) => {
                close(&[conn]);
                Err(format!("NODE open of {what} was let in"))
            }
        };
    // Through the namespace: `nsd` refuses it for a mount.
    refused(env.view, "/dev/kbd0", "/dev/kbd0")?;
    refused(env.view, "/boot/etc", "/boot/etc")?;
    // Straight to the services, on connections they accepted.
    for (path, inner) in [
        ("/dev/kbd0", ""),
        ("/svc/echo", ""),
        ("/boot/etc", "services.conf"),
    ] {
        let conn = open(env, path)?;
        let result = refused(conn, inner, &format!("{inner:?} on {path}"));
        close(&[conn]);
        result?;
    }
    Ok(())
}

/// Reads `/dev/kbd0` (opened as `kbd`) until xtask's `sendkey c` (KEY 0x06 down, then up) or
/// `end`.
fn key_c(env: &Env, kbd: Handle, end: u64) -> Result<(), String> {
    let port = port_create().map_err(|e| format!("port: {e:?}"))?;
    let result = (|| {
        let _ = debug_write(env.log, "ready for input after restart");
        let mut keys = Vec::new();
        while keys.len() < 2 {
            wait_async(kbd, SIG_READABLE | SIG_PEER_CLOSED, port, 1)
                .map_err(|e| format!("watch: {e:?}"))?;
            let packet = port_wait(port, end)
                .map_err(|e| format!("{e:?} waiting for sendkey c: keys {keys:x?}"))?;
            let mut events = Vec::new();
            read_events(kbd, &mut events)?;
            if packet.data[1] & u64::from(SIG_PEER_CLOSED) != 0 && events.is_empty() {
                return Err("kbd0 closed".to_string());
            }
            keys.extend(events.iter().map(|e| (e.kind, e.code, e.value)));
        }
        let want = [(input::KEY, USAGE_C, 1), (input::KEY, USAGE_C, 0)];
        ensure(keys == want, || {
            format!("unexpected keys after the restart {keys:x?}")
        })
    })();
    close(&[port]);
    result
}

fn driver_restart(env: &Env) -> Result<(), String> {
    let conn = open(env, "/admin/devices")?;
    let result = (|| {
        let before = driver(&list_drivers(conn)?, KEYBOARD_DRIVER)?.clone();
        let mut request = vec![0u8; HEADER_LEN + 1 + KEYBOARD_DRIVER.len()];
        let n = Restart {
            name: KEYBOARD_DRIVER,
        }
        .encode(&mut request)
        .map_err(|s| format!("encode Restart: {}", st(s)))?;
        let mut reply = [0u8; HEADER_LEN];
        let info = call(
            conn,
            &mut request[..n],
            &[],
            &mut reply,
            &mut [],
            deadline(),
        )
        .map_err(|e| format!("Restart: {e:?}"))?;
        let status = Header::decode(&reply[..(info.bytes as usize).min(HEADER_LEN)])
            .map_or(BAD_PATH, |h| h.status);
        ensure(status == OK, || format!("Restart: {}", st(status)))?;
        // Polled every 50 ms until it runs again as a new instance.
        let end = deadline_after(RESTART_NS);
        let after = loop {
            let now = driver(&list_drivers(conn)?, KEYBOARD_DRIVER)?.clone();
            if now.2 == devices::RUNNING && now.4 != before.4 {
                break now;
            }
            if clock_get() >= end {
                return Err(format!(
                    "{KEYBOARD_DRIVER} not running again after 10 s: {now:?}"
                ));
            }
            sleep(50 * MS);
        };
        ensure(after.3 == 1, || {
            format!(
                "{KEYBOARD_DRIVER} restarted with {} restarts: {after:?}",
                after.3
            )
        })?;
        let (kbd, _) = ns::open_wait(env.view, "/dev/kbd0", 0, deadline_after(RESTART_NS))
            .map_err(|s| format!("open /dev/kbd0 after the restart: {}", st(s)))?;
        let _ = debug_format(
            env.log,
            format_args!(
                "{KEYBOARD_DRIVER} restarted: pid {} -> {}",
                before.4, after.4
            ),
        );
        let typed = key_c(env, kbd, deadline_after(INPUT_NS));
        close(&[kbd]);
        typed
    })();
    close(&[conn]);
    result
}

/// The `tests` job's exact `frames` cap, from the configuration in `/boot`.
fn tests_frames(env: &Env) -> Result<u64, String> {
    let conf = open(env, "/boot/etc/services.conf")?;
    let text = file::read_all(conf, 64 << 10, deadline());
    close(&[conf]);
    let text = text.map_err(|s| format!("read services.conf: {}", st(s)))?;
    let text = core::str::from_utf8(&text).map_err(|_| "services.conf: not UTF-8".to_string())?;
    let config = sumi_config::parse(text).map_err(|e| format!("services.conf:{e}"))?;
    config
        .nodes
        .iter()
        .find(|n| n.name == "tests")
        .and_then(|n| match n.limits.frames {
            Some(sumi_config::Amount::Exact(frames)) => Some(frames),
            _ => None,
        })
        .ok_or_else(|| "services.conf: `tests` has no exact frames limit".to_string())
}

/// Makes memory objects of [`FILL_SIZES`] until `NoMemory`, into `held`: the frames they
/// hold.
fn fill(held: &mut Vec<Handle>) -> Result<u64, String> {
    let mut frames = 0;
    for size in FILL_SIZES {
        loop {
            if held.len() == FILL_MAX {
                return Err(format!(
                    "{FILL_MAX} memory objects ({frames} frames), no NoMemory"
                ));
            }
            match vmo_create(size) {
                Ok(vmo) => {
                    held.push(vmo);
                    frames += size / PAGE as u64;
                }
                Err(Error::NoMemory) => break,
                Err(e) => return Err(format!("vmo_create after {frames} frames: {e:?}")),
            }
        }
    }
    Ok(frames)
}

fn default_cap_and_frames_cap(env: &Env) -> Result<(), String> {
    let tests_cap = tests_frames(env)?;
    let cap = job_info(env.job)
        .map_err(|e| format!("job_info: {e:?}"))?
        .frames;
    let _ = debug_format(
        env.log,
        format_args!("default_cap_and_frames_cap: cap {cap} frames, `tests` {tests_cap}"),
    );
    ensure(cap == tests_cap / 2, || {
        format!("a cap of {cap} frames, not half the `tests` cap of {tests_cap}")
    })?;
    // The heap's room first (it never shrinks: what is freed is reused), and `held`'s.
    drop(core::hint::black_box(Vec::<u8>::with_capacity(
        FILL_HEAP_ROOM,
    )));
    let mut held: Vec<Handle> = Vec::with_capacity(FILL_MAX);
    let full = fill(&mut held).and_then(|frames| {
        // The job is full: `nsd` still forwards an open, and `init` (in the root job) answers.
        let (conn, _) = ns::open(env.view, "/boot/etc/services.conf", 0, deadline())
            .map_err(|s| format!("open with {frames} frames held: {}", st(s)))?;
        let size = file::stat(conn, deadline());
        close(&[conn]);
        size.map_err(|s| format!("Stat with {frames} frames held: {}", st(s)))?;
        Ok(frames)
    });
    close(&held);
    let frames = full?;
    let _ = debug_format(
        env.log,
        format_args!("default_cap_and_frames_cap: NoMemory after {frames} frames"),
    );
    ensure(frames <= cap, || {
        format!("{frames} frames, more than the cap of {cap}")
    })?;
    ensure(frames + OTHERS_MAX >= cap, || {
        format!(
            "NoMemory after {frames} frames, short of the cap of {cap}: a pool above it ran out"
        )
    })?;
    // Let go: `nsd` and `echo` (only this program's job was full) still answer.
    let conn = open(env, "/svc/echo")?;
    let back = echo(conn, b"after the fill", deadline());
    close(&[conn]);
    let back = back.map_err(|e| format!("Echo after the fill: {e:?}"))?;
    ensure(back == b"after the fill", || format!("Echo gave {back:?}"))
}

/// Opens `path` (`/svc/devices` or `/admin/devices`) until this app holds exactly
/// [`CONNECTIONS_PER_APP`] connections to `devd`, `others` of them already open elsewhere,
/// and the next open is refused `NoMemory`, adding them to `held`. A refusal below the cap is
/// retried every 50 ms until the deadline (`devd` has not yet read the close of an earlier
/// connection); more than the cap fails.
fn fill_devd(env: &Env, path: &str, others: usize, held: &mut Vec<Handle>) -> Result<(), String> {
    let no_memory = from_error(Error::NoMemory);
    let want = CONNECTIONS_PER_APP - others;
    let end = deadline();
    loop {
        match ns::open(env.view, path, 0, deadline()) {
            Ok((conn, _)) => {
                held.push(conn);
                ensure(held.len() <= want, || {
                    format!(
                        "{} connections to {path} from one app beside {others}",
                        held.len()
                    )
                })?;
            }
            Err(s) if s == no_memory && held.len() == want => return Ok(()),
            Err(s) if s == no_memory && clock_get() < end => sleep(50 * MS),
            Err(s) => {
                return Err(format!(
                    "open {path} with {} held beside {others}: {}",
                    held.len(),
                    st(s)
                ));
            }
        }
    }
}

/// A grant for `i8042`'s restart counted for `app`, asked for on `admin`: `Ok` with its
/// channel, or the status it was refused with.
fn ask_grant(admin: Handle, app: u64) -> Result<Result<Handle, Status>, String> {
    let grant = Grant {
        name: KEYBOARD_DRIVER,
        action: ACTION_RESTART,
        app,
    };
    let (status, handles) = status_of(admin, "Grant", |b| grant.encode(b))?;
    match (status, handles.as_slice()) {
        (OK, &[granted]) => Ok(Ok(granted)),
        (status, []) if status != OK => Ok(Err(status)),
        _ => {
            close(&handles);
            Err(format!(
                "Grant: {} with {} handles",
                st(status),
                handles.len()
            ))
        }
    }
}

/// `grant_once`'s part at the cap, on the admin connection `admin` (which counts for this
/// app), with `held` filled to the cap beside it: [`GRANT_REFUSALS`] refusals, and a grant for
/// another app; then, with `held` closed, the app's whole allowance less the admin connection
/// in grants (into `grants`), and refusals past it.
fn grant_at_cap(
    env: &Env,
    admin: Handle,
    held: &mut Vec<Handle>,
    grants: &mut Vec<Handle>,
) -> Result<(), String> {
    let no_memory = from_error(Error::NoMemory);
    for i in 0..GRANT_REFUSALS {
        match ask_grant(admin, env.app)? {
            Err(s) if s == no_memory => {}
            Err(s) => return Err(format!("refusal {i}: {}", st(s))),
            Ok(granted) => {
                close(&[granted]);
                return Err(format!("refusal {i}: a grant beyond the cap"));
            }
        }
    }
    // A grant counts for the app it names (ruling K4), not for the asker's: one for an app no
    // program has is served while this one is at its cap. It is also the room check: had the
    // refusals kept their channels (two handles each), `devd`'s handle table would be full and
    // this grant's channel could not be made (task 1 review minor 1).
    match ask_grant(admin, OTHER_APP)? {
        Ok(granted) => close(&[granted]),
        Err(s) => return Err(format!("a grant for another app: {}", st(s))),
    }
    // More control connections open. The probes count for this app (ruling K2): room for them
    // first, and a `List` behind the closes. Those closes also free the `devd` slots the
    // probes need, so the grant above, not the probes, is what catches a leaking refusal path.
    let kept = held.len() - ROOM_PROBES;
    close(&held[kept..]);
    held.truncate(kept);
    list_drivers(admin)?;
    let mut probes = Vec::new();
    let probed = (0..ROOM_PROBES).try_for_each(|i| {
        let (conn, _) = ns::open(env.view, "/admin/devices", 0, deadline())
            .map_err(|s| format!("control connection {i} after the refusals: {}", st(s)))?;
        probes.push(conn);
        Ok::<(), String>(())
    });
    close(&probes);
    probed?;
    // `devd` reads the closes before the `List` that follows them on its port: then the
    // app has its whole allowance again, less the admin connection.
    close(held);
    held.clear();
    list_drivers(admin)?;
    for i in 0..CONNECTIONS_PER_APP - 1 {
        match ask_grant(admin, env.app)? {
            Ok(granted) => grants.push(granted),
            Err(s) => {
                return Err(format!(
                    "grant {i} with the app's allowance free: {}",
                    st(s)
                ));
            }
        }
    }
    // Past the allowance again, for grants and connections alike: grants count for the app.
    match ask_grant(admin, env.app)? {
        Err(s) if s == no_memory => {}
        Err(s) => return Err(format!("grant past the allowance: {}", st(s))),
        Ok(granted) => {
            close(&[granted]);
            return Err("a grant past the allowance".to_string());
        }
    }
    match ns::open(env.view, "/svc/devices", 0, deadline()) {
        Err(s) if s == no_memory => Ok(()),
        Ok((conn, _)) => {
            close(&[conn]);
            Err(format!(
                "a connection beside {} grants and the admin connection",
                CONNECTIONS_PER_APP - 1
            ))
        }
        Err(s) => Err(format!("open beside the grants: {}", st(s))),
    }
}

/// `grant_once`'s use of the grant `granted` (the admin connection it came from is closed).
fn use_grant(env: &Env, granted: Handle) -> Result<(), String> {
    let denied = from_error(Error::AccessDenied);
    let admin = open(env, "/admin/devices")?;
    let result = (|| {
        let before = driver(&list_drivers(admin)?, KEYBOARD_DRIVER)?.clone();
        expect_status(granted, "Restart virtio-blk on the grant", denied, |b| {
            Restart { name: "virtio-blk" }.encode(b)
        })?;
        expect_status(granted, "List on the grant", denied, |b| List.encode(b))?;
        let again = Grant {
            name: KEYBOARD_DRIVER,
            action: ACTION_RESTART,
            app: env.app,
        };
        expect_status(granted, "Grant on the grant", denied, |b| again.encode(b))?;
        let restart = Restart {
            name: KEYBOARD_DRIVER,
        };
        expect_status(granted, "Restart on the grant", OK, |b| restart.encode(b))?;
        // Polled every 50 ms until it runs again as a new instance.
        let end = deadline_after(RESTART_NS);
        let after = loop {
            let now = driver(&list_drivers(admin)?, KEYBOARD_DRIVER)?.clone();
            if now.2 == devices::RUNNING && now.4 != before.4 {
                break now;
            }
            if clock_get() >= end {
                return Err(format!(
                    "{KEYBOARD_DRIVER} not running again after 10 s: {now:?}"
                ));
            }
            sleep(50 * MS);
        };
        let _ = debug_format(
            env.log,
            format_args!(
                "grant_once: {KEYBOARD_DRIVER} restarted: pid {} -> {}",
                before.4, after.4
            ),
        );
        expect_status(granted, "a second Restart on the grant", denied, |b| {
            restart.encode(b)
        })
    })();
    close(&[admin]);
    result
}

fn grant_once(env: &Env) -> Result<(), String> {
    let admin = open(env, "/admin/devices")?;
    let mut held = Vec::new();
    let mut grants = Vec::new();
    let result = (|| {
        expect_status(admin, "Grant with action 2", UNSUPPORTED, |b| {
            Grant {
                name: KEYBOARD_DRIVER,
                action: 2,
                app: env.app,
            }
            .encode(b)
        })?;
        expect_status(admin, "Grant for nope", NOT_FOUND, |b| {
            Grant {
                name: "nope",
                action: ACTION_RESTART,
                app: env.app,
            }
            .encode(b)
        })?;
        // The control connection counts for this app (ruling K2).
        fill_devd(env, "/svc/devices", 1, &mut held)?;
        grant_at_cap(env, admin, &mut held, &mut grants)
    })();
    close(&held);
    held.clear();
    close(&[admin]);
    // One grant is used; the others go (all of them, if a step failed).
    let granted = if result.is_ok() { grants.pop() } else { None };
    close(&grants);
    result?;
    let granted = granted.ok_or_else(|| "no grant".to_string())?;
    let used = use_grant(env, granted);
    close(&[granted]);
    used?;
    // Nothing stayed counted: the app's whole allowance again.
    let filled = fill_devd(env, "/svc/devices", 0, &mut held);
    close(&held);
    filled
}

/// 18a (see the module docs): this app's 64 control connections leave another app's whole.
fn admin_devices_per_app(env: &Env) -> Result<(), String> {
    let mut held = Vec::new();
    let result = (|| {
        fill_devd(env, "/admin/devices", 0, &mut held)?;
        let probe = open(env, "/svc/adminprobe")?;
        let asked = status_of(probe, "the other app's open", |b| {
            Echo { bytes: b"open" }.encode(b)
        });
        close(&[probe]);
        let (status, handles) = asked?;
        close(&handles);
        ensure(status == OK, || {
            format!(
                "another app's /admin/devices open beside this app's {}: {}",
                held.len(),
                st(status)
            )
        })
    })();
    close(&held);
    result
}

/// The year of a Unix time in seconds (the days-to-civil algorithm, as `sumi-rtc` has it the
/// other way round).
fn year_of(unix: i64) -> i64 {
    let z = unix.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    yoe + era * 400 + i64::from(month <= 2)
}

/// One `GetTime` on `conn`.
fn get_time(conn: Handle) -> Result<Time, String> {
    let mut request = [0u8; HEADER_LEN];
    let n = GetTime
        .encode(&mut request)
        .map_err(|s| format!("encode GetTime: {}", st(s)))?;
    let mut reply = [0u8; 64];
    let info = call(
        conn,
        &mut request[..n],
        &[],
        &mut reply,
        &mut [],
        deadline(),
    )
    .map_err(|e| format!("GetTime: {e:?}"))?;
    Time::decode(&reply[..(info.bytes as usize).min(reply.len())])
        .map_err(|s| format!("GetTime reply: {}", st(s)))
}

fn rtc_time(env: &Env) -> Result<(), String> {
    let conn = open(env, "/dev/rtc0")?;
    let other = open(env, "/dev/rtc0");
    let result = (|| {
        let first = get_time(conn)?;
        let year = year_of(first.unix_seconds);
        ensure(year >= 2026, || {
            format!("the clock says year {year} ({first:?})")
        })?;
        ensure(first.nanos == 0, || format!("nanoseconds in {first:?}"))?;
        let second = get_time(conn)?;
        ensure(second.unix_seconds >= first.unix_seconds, || {
            format!("the clock went back: {first:?} then {second:?}")
        })?;
        let other = other.as_ref().map_err(String::clone)?;
        let third = get_time(*other)?;
        ensure(third.unix_seconds >= second.unix_seconds, || {
            format!("a second reader: {second:?} then {third:?}")
        })?;
        // A request the clock does not serve.
        let mut request = vec![0u8; HEADER_LEN + 8];
        let n = Echo { bytes: b"x" }
            .encode(&mut request)
            .map_err(|s| format!("encode Echo: {}", st(s)))?;
        let mut reply = [0u8; 64];
        let info = call(
            conn,
            &mut request[..n],
            &[],
            &mut reply,
            &mut [],
            deadline(),
        )
        .map_err(|e| format!("Echo: {e:?}"))?;
        let header = Header::decode(&reply[..(info.bytes as usize).min(reply.len())])
            .map_err(|s| format!("Echo reply: {}", st(s)))?;
        ensure(header.status == UNSUPPORTED, || {
            format!("an Echo on the clock gave {}", st(header.status))
        })
    })();
    close(&[conn]);
    if let Ok(other) = other {
        close(&[other]);
    }
    result
}

/// The kernel's wall time now, in nanoseconds since 1970, which somebody has set.
fn wall_now() -> Result<u64, String> {
    match wall_clock_get() {
        Ok(Some(ns)) => Ok(ns),
        Ok(None) => Err("the kernel has no date: clockd found none (its line says why)".into()),
        Err(Error::ShouldWait) => Err(format!(
            "nobody set the kernel's clock within {} s: clockd did not",
            WALL_CLOCK_NS / SECOND
        )),
        Err(e) => Err(format!("wall_clock_get: {e:?}")),
    }
}

/// What `startup_child` reads from the wall clock, started with no `ns`.
fn wall_clock_without_a_view(env: &Env) -> Result<u64, String> {
    let startup = encode_startup(&Startup {
        args: vec![b"startup_child".as_slice(), b"wall_clock"],
        ..Startup::empty()
    })?;
    let (elf, _) = program(env, "/boot/bin/startup_child")
        .map_err(|s| format!("GetVmo startup_child: {}", st(s)))?;
    let report = startup_round_named(env, elf, "clock_child", &startup, None);
    close(&[elf]);
    let report = report?;
    let read: [u8; 8] = report
        .as_slice()
        .try_into()
        .map_err(|_| format!("a child without ns reported {} bytes", report.len()))?;
    let read = i64::from_le_bytes(read);
    ensure(read > 0, || {
        format!("a child without ns got {read} from the wall clock (0: no date; below: an error)")
    })?;
    Ok(read as u64)
}

fn wall_clock(env: &Env) -> Result<(), String> {
    // Only waited here: `wall_now` says why there is no time, if there is none.
    let _ = wall_clock_wait(deadline_after(WALL_CLOCK_NS));
    let year = year_of((wall_now()? / SECOND) as i64);
    ensure(year >= 2026, || {
        format!("the kernel's clock says year {year}")
    })?;
    // The driver's answer lies between two readings of the kernel's clock, however long it took.
    let conn = open(env, "/dev/rtc0")?;
    let before = wall_now();
    let driver = get_time(conn);
    let after = wall_now();
    close(&[conn]);
    let (before, driver, after) = (before?, driver?, after?);
    let driver_ns = driver.unix_seconds.saturating_mul(SECOND as i64);
    let (low, high) = (
        before as i64 - WALL_CLOCK_APART_NS,
        (after as i64).saturating_add(WALL_CLOCK_APART_NS),
    );
    ensure((low..=high).contains(&driver_ns), || {
        format!(
            "the kernel's clock says {before} to {after} ns, the driver {driver:?}: more than \
             {WALL_CLOCK_APART_NS} ns apart"
        )
    })?;
    // Root, and still refused: the right is the clock authority's, not a user's (N10). Run as
    // anyone else, the refusal would show less than this check says.
    let stamp = own_stamp().map_err(|e| format!("own stamp: {e:?}"))?;
    ensure((stamp.uid, stamp.gid) == (0, 0), || {
        format!("run as uid {} gid {}, not as root", stamp.uid, stamp.gid)
    })?;
    let set = wall_clock_set(env.log, Some(after.saturating_add(WALL_CLOCK_AHEAD_NS)));
    ensure(set == Err(Error::WrongType), || {
        format!("root setting the clock with its debug_log gave {set:?}, not WrongType")
    })?;
    let first = wall_now()?;
    ensure(
        first >= after && first - after < WALL_CLOCK_AHEAD_NS,
        || format!("the refused setting moved the clock: {after} then {first} ns"),
    )?;
    let child = wall_clock_without_a_view(env)?;
    let last = wall_now()?;
    ensure((first..=last).contains(&child), || {
        format!("a child without ns read {child} ns, not between {first} and {last}")
    })
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return 2;
    };
    let (Some(view), Some(job)) = (boot.take("ns"), boot.take("job")) else {
        let _ = debug_write(log, "FAILED: missing ns or job");
        return 2;
    };
    let app = match own_stamp() {
        Ok(stamp) => stamp.app,
        Err(e) => {
            let _ = debug_format(log, format_args!("FAILED: own app: {e:?}"));
            return 1;
        }
    };
    let env = Env {
        log,
        view,
        job,
        app,
        kbd: Cell::new(None),
    };
    let checks: [(&str, Check); 31] = [
        ("boot_listing", boot_listing),
        ("boot_copies_are_frozen", boot_copies_are_frozen),
        ("narrowing", narrowing),
        ("startup_message", startup_message),
        ("wall_clock", wall_clock),
        ("random", random),
        ("std_without_startup", std_without_startup),
        ("startup_garbled", startup_garbled),
        ("std_start_out_of_memory", std_start_out_of_memory),
        ("echo_call", echo_call),
        ("app_allowance", app_allowance),
        ("crashy_backoff_and_give_up", crashy_backoff_and_give_up),
        ("quota_keeper", quota_keeper),
        ("garbage_handles", garbage_handles),
        ("devices_list", devices_list),
        ("devices_split", devices_split),
        ("disk_info", disk_info),
        ("drivers_in_devd_app", drivers_in_devd_app),
        ("disk_read", disk_read),
        ("disk_write_flush", disk_write_flush),
        ("disk_write_needs_write_flag", disk_write_needs_write_flag),
        ("disk_rules", disk_rules),
        ("blk_driver_restart_mid_io", blk_driver_restart_mid_io),
        ("input", input),
        ("kbd_busy", kbd_busy),
        ("node_refused", node_refused),
        ("driver_restart", driver_restart),
        ("default_cap_and_frames_cap", default_cap_and_frames_cap),
        ("grant_once", grant_once),
        ("admin_devices_per_app", admin_devices_per_app),
        ("rtc_time", rtc_time),
    ];
    let mut failed: Vec<&str> = Vec::new();
    for (name, check) in checks {
        match check(&env) {
            Ok(()) => {
                let _ = debug_format(log, format_args!("{name} passed"));
            }
            Err(why) => {
                let _ = debug_format(log, format_args!("{name} failed: {why}"));
                failed.push(name);
            }
        }
    }
    if failed.is_empty() {
        let _ = debug_write(log, "all checks passed");
        0
    } else {
        let _ = debug_format(log, format_args!("FAILED: {}", failed.join(" ")));
        1
    }
}
