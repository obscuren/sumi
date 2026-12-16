//! The fude-start boot's stack checks (phase 7.5b Task 3; spec §3, §6):
//!
//! - `stacktest deep <MiB>`: recurses through that much of its main stack (8 MiB, fill-on-touch:
//!   invariant M10) and prints `deep <MiB> ok`.
//! - `stacktest thread <MiB> [deep]`: starts a thread with a stack of that size and, with
//!   `deep`, recurses through all of it but the last [`THREAD_MARGIN`] (the thread's own start
//!   lies there); prints `thread <MiB> ok`. A size over the most (256 MiB) is refused by
//!   `std` with `a thread's stack may be at most 256 MiB`, said on stderr (exit 1). Deeper than
//!   the job's budget, the touch that has no room kills the program (invariant M8).
//! - `stacktest usage`: touches one page of its stack, then prints `usage <n> KiB`, the memory
//!   its pipeline's job (its start-up `job`) is charged: what it touched, not its 8 MiB stack.
//! - `stacktest giveback <MiB>` (phase 7.5b Task 9): recurses through that much of its main
//!   stack, hands the stack below it back to the system (`sumi_rt::stack::give_back_below`,
//!   the `vm_give_back` system call) and checks that its job is charged that much less; then
//!   the same on a thread of `std`'s. Prints `giveback <MiB> ok`. Both stacks are found
//!   through `std` (`std::os::sumi::thread::stack_bounds`).
//!
//! - `stacktest relro` (phase 7.7 Task 2; invariant M6): writes, through a raw pointer, to a
//!   `static` table of function pointers. Such a constant lies in the run the linker marks
//!   read-only after relocation, which `std`'s start makes read-only before `main`: the
//!   write is a page fault and the kernel kills the program. It prints `relro: the write
//!   went through` and exits with 1 only if nothing stopped it.
//!
//! The fude-libs boot's marked starts (phase 7.7 Task 8; invariant A8). Each starts the C
//! program `/bin/cgreet` (or `sudo`) itself, catches what it writes and writes it to a file
//! in `/tmp` (its standard output, then its standard error, then `exit <code>` if the code is
//! not 0), which `checker` logs:
//!
//! - `stacktest secure`: with `LD_PRELOAD` and `LD_LIBRARY_PATH` both set, `cgreet` started
//!   marked (`CommandExt::secure`) with this program's own `/sys` as the handle `sys`
//!   (`s3.out`: neither variable is honoured), and the same start without the mark
//!   (`s4.out`: the preloaded library speaks; the handle `sys` changes nothing). Then in a
//!   *view of its own making*, as an asker who is no friend would make it: `/sys/lib` there
//!   is the image's `lib/second` (another `libgreet.so` under the same name), and `/alt` is
//!   the image's real `lib`. Unmarked, `cgreet` loads what the view shows (`s6.out`:
//!   `second`); marked, with the real `/sys` as `sys`, it loads the image's own (`s7.out`:
//!   `first`). And `cgreet load /alt/libshout.so /sys/lib/libshout.so` (`dlopen` by path):
//!   unmarked, the first loads (the view's server hands out the image's pages) and the
//!   second is not there (`s8.out`); marked, the first is refused, since it was not opened
//!   through `sys`, and the second loads, through `sys` (`s9.out`).
//! - `stacktest secure-nosys`: `cgreet` marked and given no `sys`: it can load no library,
//!   and musl's linker ends it (`s5.out`).
//! - `stacktest secure-sudo`: `sudo cgreet` started in that view of its own making, so
//!   `privd` starts `cgreet` as root with that view as its `ns` (`s10.out`: the image's own
//!   library all the same, as uid 0: `privd` marked the start and gave its own `/sys`).
//!
//! The fude-libs boot's `sudo` view (phase 7.6 Task 1; spec §5.1, invariant A8). Each makes
//! what its step needs itself (pre-flight A9: no setup typed), then runs `sudo` in a view of
//! its own making, binding a *folder* there, and writes what the root program said to a file
//! in `/tmp`, as above:
//!
//! - `stacktest sudo-view-id`: makes `/tmp/p/id`, a copy of `/bin/cfake` (it prints `fake:
//!   <its name>`) with its execute bit, and `/tmp/h/.config/fude/init`, which writes
//!   `/tmp/s14f.out` (both for the boot's later steps too: `PATH=/tmp/p:/bin sudo fude -c
//!   id`, `HOME=/tmp/h sudo fude`). Then `sudo fude -c id` in a view whose `/bin` is
//!   `/tmp/p` (`s11.out`; a shell, since only a shell started as root gets a `job` to start
//!   programs in): `privd` gives the root shell the system's view, so it finds the image's
//!   `id` (`uid=0(root) …`), never `fake: id`.
//! - `stacktest sudo-hold` (final fix wave, ruling 76-final-A; the login-sudo boot's `v9`):
//!   while it runs (so its job, which it hands each `sudo`, lives), `sudo fude -c 'sleep 600 &'`
//!   eight times: each root Fude ends at once and leaves its `sleep` holding the view `privd`
//!   made for it. Then it runs `sudo id`, and writes to `/tmp/v9.out` `held <n>` (how many of
//!   the eight ended well) and what the ninth said, as above (`sudo: id: BUSY`, `exit 3`:
//!   eight live views are the most one app holds, refused before any box). Its end ends its
//!   job, and the eight `sleep`s with it.
//! - `stacktest sudo-view-file`: writes `real` to `/tmp/x` and `made` to `/tmp/m/x`, then
//!   `sudo cat /tmp/x` in a view whose `/tmp` is `/tmp/m` (`s12.out`): `real`, never `made`.
//!   Only the child's view is made: this program writes `s12.out` in the real `/tmp`.
//!
//! Exit codes: 0 done, 1 refused (the reason on stderr), 2 bad arguments.

#![feature(sumi_ext)]

use std::hint::black_box;
use std::os::sumi::handle::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::sumi::process::CommandExt;
use std::process::{Command, ExitCode, Stdio};

use sumi_proto::dir::DIRECTORY;
use sumi_proto::kind;
use sumi_rt::supervise::StatusName;
use sumi_sys::JOB_RIGHTS;

const MIB: usize = 1 << 20;

/// What `thread <MiB> deep` leaves untouched at the bottom of the thread's stack: room for the
/// frames `std` and the closure take before the recursion starts, and for the deepest frame.
const THREAD_MARGIN: usize = 64 << 10;

/// Recurses until the frames below `top` (an address in the caller's frame) take `bytes`;
/// returns how deep it went. Each level writes its own 1 KiB, so every page on the way is
/// touched (and filled) in order.
#[inline(never)]
fn recurse(top: usize, bytes: usize) -> usize {
    let mut frame = [0u8; 1024];
    black_box(&mut frame);
    let here = frame.as_ptr() as usize;
    if top.saturating_sub(here) >= bytes {
        return 1;
    }
    1 + black_box(recurse(top, bytes))
}

/// An address in the caller's frame: where a recursion counts from.
#[inline(always)]
fn here() -> usize {
    let mark = 0u8;
    black_box(&mark) as *const u8 as usize
}

fn deep(mib: usize) -> ExitCode {
    let top = here();
    black_box(recurse(top, mib * MIB));
    println!("deep {mib} ok");
    ExitCode::SUCCESS
}

fn thread(mib: usize, deep: bool) -> ExitCode {
    let Some(size) = mib.checked_mul(MIB) else {
        eprintln!("stacktest: {mib} MiB is no size");
        return ExitCode::from(2);
    };
    let spawned = std::thread::Builder::new().stack_size(size).spawn(move || {
        if deep {
            let top = here();
            black_box(recurse(top, size.saturating_sub(THREAD_MARGIN)));
        }
    });
    let joined = match spawned {
        Ok(thread) => thread.join(),
        Err(e) => {
            eprintln!("stacktest: {e}");
            return ExitCode::from(1);
        }
    };
    if joined.is_err() {
        eprintln!("stacktest: the thread panicked");
        return ExitCode::from(1);
    }
    println!("thread {mib} ok");
    ExitCode::SUCCESS
}

fn usage() -> ExitCode {
    sumi_rt::touch_stack(4096);
    let Some(job) = std::os::sumi::startup::take("job") else {
        eprintln!("stacktest: no job to measure");
        return ExitCode::from(1);
    };
    match sumi_sys::job_usage(sumi_sys::Handle(job.as_raw_handle())) {
        Ok(used) => {
            println!("usage {} KiB", used.frames * 4);
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("stacktest: job_usage: {e:?}");
            ExitCode::from(1)
        }
    }
}

/// What `giveback` keeps below the stack pointer, and the slack of its check: the frames of
/// the calls between the recursion's start and the hand-back.
const GIVE_BACK_MARGIN: usize = 64 << 10;

/// Recurses through `bytes` of the calling thread's stack and hands them back: the frames
/// `job` is charged before the recursion, at its end and after the hand-back.
fn recurse_and_give_back(job: sumi_sys::Handle, bytes: usize) -> Result<[u64; 3], String> {
    let used = || {
        sumi_sys::job_usage(job)
            .map(|used| used.frames)
            .map_err(|e| format!("job_usage: {e:?}"))
    };
    let before = used()?;
    let top = here();
    black_box(recurse(top, bytes));
    let deep = used()?;
    sumi_rt::stack::give_back_below(GIVE_BACK_MARGIN)
        .map_err(|e| format!("give_back_below: {e:?}"))?;
    Ok([before, deep, used()?])
}

/// Whether a recursion through `bytes` was charged and then given back, all but the margin
/// (twice: the rounding, and the frames above the recursion's start).
fn given_back(bytes: usize, [before, deep, after]: [u64; 3]) -> bool {
    let pages = (bytes.saturating_sub(2 * GIVE_BACK_MARGIN) / 4096) as u64;
    deep.saturating_sub(before) >= pages && deep.saturating_sub(after) >= pages
}

fn giveback(mib: usize) -> ExitCode {
    let Some(job) = std::os::sumi::startup::take("job") else {
        eprintln!("stacktest: no job to measure");
        return ExitCode::from(1);
    };
    let job = sumi_sys::Handle(job.as_raw_handle());
    let bytes = mib * MIB;
    let main = recurse_and_give_back(job, bytes);
    let thread = std::thread::Builder::new()
        .stack_size(bytes + MIB)
        .spawn(move || recurse_and_give_back(job, bytes))
        .map_err(|e| e.to_string())
        .and_then(|thread| {
            thread
                .join()
                .unwrap_or_else(|_| Err("the thread panicked".into()))
        });
    for (name, counts) in [("the main stack", main), ("a thread's stack", thread)] {
        match counts {
            Ok(counts) if given_back(bytes, counts) => {}
            Ok([before, deep, after]) => {
                eprintln!(
                    "stacktest: {name}: {before} frames, {deep} at the deepest, {after} after \
                     handing back"
                );
                return ExitCode::from(1);
            }
            Err(e) => {
                eprintln!("stacktest: {name}: {e}");
                return ExitCode::from(1);
            }
        }
    }
    println!("giveback {mib} ok");
    ExitCode::SUCCESS
}

fn first() -> u32 {
    1
}

fn second() -> u32 {
    2
}

/// A constant table of function pointers: each entry is relocated at start, so the linker
/// puts the table in the run it marks read-only after relocation (`.data.rel.ro`).
static HANDLERS: [fn() -> u32; 2] = [first, second];

fn relro() -> ExitCode {
    let handlers = black_box(&HANDLERS);
    if handlers[0]() != 1 || handlers[1]() != 2 {
        eprintln!("stacktest: the table does not hold its functions");
        return ExitCode::from(2);
    }
    let slot = (&raw const HANDLERS).addr();
    let value = second as fn() -> u32 as usize;
    // The store, in assembly: the table is a constant to the compiler, which may assume
    // nothing writes it.
    // SAFETY: none is needed for memory safety: the store faults, or this check fails.
    unsafe {
        #[cfg(target_arch = "aarch64")]
        std::arch::asm!("str {value}, [{slot}]", slot = in(reg) slot, value = in(reg) value, options(nostack));
        #[cfg(target_arch = "x86_64")]
        std::arch::asm!("mov qword ptr [{slot}], {value}", slot = in(reg) slot, value = in(reg) value, options(nostack));
    }
    // Only reached if the store did not fault.
    println!("relro: the write went through");
    ExitCode::from(1)
}

/// How long a request to the namespace service may take.
const NS_NS: u64 = 10_000_000_000;
/// The C program the marked starts run, and the libraries of the image they are tried with.
const CGREET: &str = "/bin/cgreet";
const SHOUT: &str = "/sys/lib/libshout.so";
const SECOND: &str = "/sys/lib/second";
/// Where the view of this program's making shows the image's real `lib`.
const ALT: &str = "/alt";

/// `h`, owned.
fn owned(h: sumi_rt::Handle) -> OwnedHandle {
    // SAFETY: `h` is a handle of this process that nothing else uses or closes.
    unsafe { OwnedHandle::from_raw_handle(h.0) }
}

/// A connection to the folder `path` in this program's own view.
fn folder(path: &str) -> Result<sumi_rt::Handle, String> {
    let root = sumi_rt::ns::root().ok_or("no namespace")?;
    let opened = sumi_rt::ns::open(root, path, DIRECTORY, sumi_rt::deadline_after(NS_NS));
    let _ = sumi_rt::handle_close(root);
    match opened {
        Ok((conn, kind::DIR)) => Ok(conn),
        Ok((other, _)) => {
            let _ = sumi_rt::handle_close(other);
            Err(format!("{path}: not a folder"))
        }
        Err(status) => Err(format!("{path}: {}", StatusName(status))),
    }
}

/// A view of this program's own making, as an asker who is no friend of a root program's
/// would make it: this program's `/svc`, `/tmp` and `/sys/etc` (where musl's linker reads
/// its search path), with the image's `lib/second` at `/sys/lib` (another `libgreet.so`
/// under the same name) and the image's real `lib` at [`ALT`]. A connection to its root, to
/// give a child as `ns`.
fn hostile_view() -> Result<OwnedHandle, String> {
    let second = folder(SECOND)?;
    let real = folder("/sys/lib").inspect_err(|_| {
        let _ = sumi_rt::handle_close(second);
    })?;
    let made = sumi_rt::ns::root()
        .ok_or_else(|| "no namespace".to_string())
        .and_then(|root| {
            let quota = sumi_rt::quota_create(16).map_err(|e| format!("a quota: {e:?}"));
            quota.map(|quota| (root, quota)).inspect_err(|_| {
                let _ = sumi_rt::handle_close(root);
            })
        });
    let (root, quota) = made.inspect_err(|_| {
        let _ = sumi_rt::handle_close(second);
        let _ = sumi_rt::handle_close(real);
    })?;
    // The quota and both folders are given away whatever happens.
    let view = sumi_rt::ns::derive(
        root,
        &["/svc", "/tmp", "/sys/etc"],
        &[("/sys/lib", second), (ALT, real)],
        quota,
        sumi_rt::deadline_after(NS_NS),
    );
    let _ = sumi_rt::handle_close(root);
    view.map(owned)
        .map_err(|status| format!("the view: {}", StatusName(status)))
}

/// Runs `command` to its end with its output caught and writes `/tmp/<name>`: what it wrote
/// to its standard output, then to its standard error, then `exit <code>` if the code is
/// not 0 (`killed` if it has none), or `not started: <why>`. Whether the file was written.
fn report(name: &str, command: &mut Command) -> bool {
    write_out(name, &caught(command))
}

/// What `command` wrote, its standard output then its standard error, and `exit <code>` if
/// the code is not 0 (`killed` if it has none, `not started: …` if it did not start).
fn caught(command: &mut Command) -> String {
    match command.output() {
        Ok(out) => {
            let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&out.stderr));
            match out.status.code() {
                Some(0) => {}
                Some(code) => text.push_str(&format!("exit {code}\n")),
                None => text.push_str("killed\n"),
            }
            text
        }
        Err(e) => format!("not started: {e}\n"),
    }
}

/// Writes `text` to `/tmp/<name>`; says so on stderr if it cannot.
fn write_out(name: &str, text: &str) -> bool {
    match std::fs::write(format!("/tmp/{name}"), text) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("stacktest: /tmp/{name}: {e}");
            false
        }
    }
}

/// `cgreet` with `args`, no standard input, and what a start needs said of it: `sys` (this
/// program's own `/sys` as the handle `sys`), `view` (the view of this program's making as
/// its `ns`) and `mark` (the start is marked).
fn cgreet(args: &[&str], mark: bool, sys: bool, view: bool) -> Result<Command, String> {
    let mut command = Command::new(CGREET);
    command.args(args).stdin(Stdio::null());
    if sys {
        command.handle("sys", owned(folder("/sys")?));
    }
    if view {
        command.handle("ns", hostile_view()?);
    }
    if mark {
        command.secure();
    }
    Ok(command)
}

/// Says why a start could not be made.
fn refused(why: String) -> ExitCode {
    eprintln!("stacktest: {why}");
    ExitCode::from(1)
}

fn secure() -> ExitCode {
    let both = |command: &mut Command| {
        command
            .env("LD_PRELOAD", SHOUT)
            .env("LD_LIBRARY_PATH", SECOND);
    };
    let load = ["load", "/alt/libshout.so", SHOUT];
    // (the file, the arguments, both variables set, marked, `sys` given, in the made view)
    let starts: [(&str, &[&str], bool, bool, bool, bool); 6] = [
        ("s3.out", &[], true, true, true, false),
        ("s4.out", &[], true, false, true, false),
        ("s6.out", &[], false, false, false, true),
        ("s7.out", &[], false, true, true, true),
        ("s8.out", &load, false, false, false, true),
        ("s9.out", &load, false, true, true, true),
    ];
    for (name, args, variables, mark, sys, view) in starts {
        let mut command = match cgreet(args, mark, sys, view) {
            Ok(command) => command,
            Err(why) => return refused(why),
        };
        if variables {
            both(&mut command);
        }
        if !report(name, &mut command) {
            return ExitCode::from(1);
        }
    }
    ExitCode::SUCCESS
}

fn secure_nosys() -> ExitCode {
    let mut command = match cgreet(&[], true, false, false) {
        Ok(command) => command,
        Err(why) => return refused(why),
    };
    command
        .env("LD_PRELOAD", SHOUT)
        .env("LD_LIBRARY_PATH", SECOND);
    if report("s5.out", &mut command) {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn secure_sudo() -> ExitCode {
    // `sudo` hands `privd` its own `job` and `ns`: this program's job, and the made view.
    let Some(job) = std::os::sumi::startup::take("job") else {
        return refused("no job to give sudo".into());
    };
    let view = match hostile_view() {
        Ok(view) => view,
        Err(why) => return refused(why),
    };
    // Its standard input is this program's own (the console's), so it has the three
    // streams and the `tty` it hands on.
    let mut command = Command::new("/bin/sudo");
    command
        .arg("cgreet")
        .stdin(Stdio::inherit())
        .handle("job", job)
        .handle("ns", view);
    if report("s10.out", &mut command) {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

/// The folder whose `id` is a copy of `cfake`: a made view's `/bin` (`s11.out`), and the first
/// folder of the asker's `PATH` (the boot's `s13`).
const FAKE_BIN: &str = "/tmp/p";
/// The program that is not what its copy's name says.
const CFAKE: &str = "/bin/cfake";
/// The home whose Fude init file a root Fude must not read (the boot's `s14`).
const FAKE_INIT_DIR: &str = "/tmp/h/.config/fude";
/// What that init file does if it is run: a file `checker` shows, holding `fake`.
const FAKE_INIT: &str = "echo fake > /tmp/s14f.out\n";
/// The folder a made view shows as `/tmp` (`s12.out`).
const MADE_TMP: &str = "/tmp/m";

/// Makes the files the `sudo` view steps use ([`FAKE_BIN`]'s `id`, [`FAKE_INIT_DIR`]'s
/// `init`): the setup is not typed (pre-flight A9).
fn prepare_fakes() -> Result<(), String> {
    fn at(path: &str) -> impl Fn(std::io::Error) -> String + '_ {
        move |e| format!("{path}: {e}")
    }
    let id = format!("{FAKE_BIN}/id");
    std::fs::create_dir_all(FAKE_BIN).map_err(at(FAKE_BIN))?;
    std::fs::copy(CFAKE, &id).map_err(at(&id))?;
    std::fs::set_permissions(
        &id,
        <std::fs::Permissions as std::os::sumi::fs::PermissionsExt>::from_mode(0o755),
    )
    .map_err(at(&id))?;
    std::fs::create_dir_all(FAKE_INIT_DIR).map_err(at(FAKE_INIT_DIR))?;
    let init = format!("{FAKE_INIT_DIR}/init");
    std::fs::write(&init, FAKE_INIT).map_err(at(&init))
}

/// A view of this program's own making that keeps `keep` of its own and shows the folder
/// `folder_path` of its own at `at`: a connection to its root, to give a child as `ns`.
fn view_with_folder(keep: &[&str], at: &str, folder_path: &str) -> Result<OwnedHandle, String> {
    let shown = folder(folder_path)?;
    let made = sumi_rt::ns::root()
        .ok_or_else(|| "no namespace".to_string())
        .and_then(|root| {
            let quota = sumi_rt::quota_create(16).map_err(|e| format!("a quota: {e:?}"));
            quota.map(|quota| (root, quota)).inspect_err(|_| {
                let _ = sumi_rt::handle_close(root);
            })
        });
    let (root, quota) = made.inspect_err(|_| {
        let _ = sumi_rt::handle_close(shown);
    })?;
    // The quota and the folder are given away whatever happens.
    let view = sumi_rt::ns::derive(
        root,
        keep,
        &[(at, shown)],
        quota,
        sumi_rt::deadline_after(NS_NS),
    );
    let _ = sumi_rt::handle_close(root);
    view.map(owned)
        .map_err(|status| format!("the view: {}", StatusName(status)))
}

/// `sudo` with `args`, given `view` as its `ns` and this program's `job` (so `privd` starts
/// the program in it), its output caught into `/tmp/<name>` ([`report`]).
fn sudo_in(view: OwnedHandle, args: &[&str], name: &str) -> ExitCode {
    let Some(job) = std::os::sumi::startup::take("job") else {
        return refused("no job to give sudo".into());
    };
    // Its standard input is this program's own (the console's), so it has the three
    // streams and the `tty` it hands on.
    let mut command = Command::new("/bin/sudo");
    command
        .args(args)
        .stdin(Stdio::inherit())
        .handle("job", job)
        .handle("ns", view);
    if report(name, &mut command) {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

/// `sudo` with `args`, given a duplicate of `job` (this program's own) as its `job`.
fn sudo_with_job(job: &OwnedHandle, args: &[&str]) -> Result<Command, String> {
    let dup = sumi_sys::handle_duplicate(sumi_sys::Handle(job.as_raw_handle()), JOB_RIGHTS)
        .map_err(|e| format!("the job: {e:?}"))?;
    let mut command = Command::new("/bin/sudo");
    command
        .args(args)
        .stdin(Stdio::inherit())
        .handle("job", owned(dup));
    Ok(command)
}

fn sudo_hold() -> ExitCode {
    // Held until this program ends: the root programs' children live in it till then.
    let Some(job) = std::os::sumi::startup::take("job") else {
        return refused("no job to give sudo".into());
    };
    let mut ended_well = 0;
    for _ in 0..8 {
        match sudo_with_job(&job, &["fude", "-c", "sleep 600 &"]).map(|mut c| c.status()) {
            Ok(Ok(status)) if status.success() => ended_well += 1,
            Ok(Ok(_)) => {}
            Ok(Err(e)) => eprintln!("stacktest: sudo: {e}"),
            Err(why) => eprintln!("stacktest: {why}"),
        }
    }
    // One file, so `checker` logs its lines in this order.
    let ninth = match sudo_with_job(&job, &["id"]) {
        Ok(mut command) => caught(&mut command),
        Err(why) => format!("not started: {why}\n"),
    };
    if write_out("v9.out", &format!("held {ended_well}\n{ninth}")) {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn sudo_view_id() -> ExitCode {
    if let Err(why) = prepare_fakes() {
        return refused(why);
    }
    match view_with_folder(&["/svc", "/sys", "/tmp"], "/bin", FAKE_BIN) {
        Ok(view) => sudo_in(view, &["fude", "-c", "id"], "s11.out"),
        Err(why) => refused(why),
    }
}

fn sudo_view_file() -> ExitCode {
    let made = format!("{MADE_TMP}/x");
    let written = std::fs::write("/tmp/x", "real\n")
        .and_then(|()| std::fs::create_dir_all(MADE_TMP))
        .and_then(|()| std::fs::write(&made, "made\n"));
    if let Err(e) = written {
        return refused(format!("the files: {e}"));
    }
    match view_with_folder(&["/svc", "/sys", "/bin"], "/tmp", MADE_TMP) {
        Ok(view) => sudo_in(view, &["cat", "/tmp/x"], "s12.out"),
        Err(why) => refused(why),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mib = |s: &str| s.parse::<usize>().ok();
    match args.as_slice() {
        ["deep", n] if mib(n).is_some_and(|n| n <= 7) => deep(mib(n).unwrap_or(0)),
        ["thread", n] => mib(n).map_or(ExitCode::from(2), |n| thread(n, false)),
        ["thread", n, "deep"] => mib(n).map_or(ExitCode::from(2), |n| thread(n, true)),
        ["usage"] => usage(),
        ["giveback", n] if mib(n).is_some_and(|n| (1..=7).contains(&n)) => {
            giveback(mib(n).unwrap_or(1))
        }
        ["relro"] => relro(),
        ["secure"] => secure(),
        ["secure-nosys"] => secure_nosys(),
        ["secure-sudo"] => secure_sudo(),
        ["sudo-view-id"] => sudo_view_id(),
        ["sudo-view-file"] => sudo_view_file(),
        ["sudo-hold"] => sudo_hold(),
        _ => {
            eprintln!(
                "usage: stacktest deep <MiB, at most 7> | thread <MiB> [deep] | usage | \
                 giveback <MiB, 1 to 7> | relro | secure | secure-nosys | secure-sudo | \
                 sudo-view-id | sudo-view-file | sudo-hold"
            );
            ExitCode::from(2)
        }
    }
}
