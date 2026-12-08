//! The login boot's stand-in for `logind` (plan 7d Task 2, ruling K8; Task 4 removes it). Its
//! view keeps `/boot`, `/svc/accounts`, `/admin/accounts/verify`, `/tmp` and `/home`; it holds
//! `job` and the identity authority.
//!
//! 1. On `/admin/accounts/verify`: `VERIFY` of `test` with its password (the test fixture's,
//!    `user/testconf/accounts`) is `OK` with uid 1000 and groups `[1000, 10]` (its own and
//!    `admin`): it logs `verify ok uid 1000`. With a wrong password it is `AccessDenied`: it
//!    logs `verify denied`.
//! 2. The hash file is nowhere under `/boot` (invariant A1): opening
//!    `/boot/private/accountd/hashes` and `/boot/private` are both `NOT_FOUND`; it logs
//!    `hashes hidden`.
//! 3. It starts a copy of itself as `guest` (uid and gid 1001, through the identity authority),
//!    named `verifyguest`, with a channel end named `guest`. The copy opens `/svc/accounts`,
//!    checks that `ME` names it `guest` (the kernel's stamp), and asks `CHANGE_OWN` with a wrong old password: `AccessDenied` (the old password is checked
//!    against the stamp's uid's hash, through the rate limit: ruling K13). It logs
//!    `change_own denied` and writes the status on its channel; the first copy checks it and
//!    logs `guest checked`.
//!
//! 4. Files (plan 7d Task 3): it starts `stdfs` as `test` (uid 1000, gid 1000, groups
//!    `[1000, 10]`), then `filler` as `guest` (uid and gid 1001), then `stdfs after` as
//!    `test` (Review Focus 5 `ramfs_user_limit`), each in its job with its view (which keeps
//!    `/tmp` and `/home`), one after the other; each must exit with 0 (they log their own
//!    lines). It logs `files checked`.
//!
//! Any failure is logged as `FAILED: …` (a fail-on line of the login boot).

use std::process::ExitCode;

use sumi_proto::accounts::{ChangeOwn, Me, UserReply, Verify, VerifyReply};
use sumi_proto::header::Header;
use sumi_proto::startup::Startup;
use sumi_proto::{NOT_FOUND, OK, Status, from_error};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Bootstrap, Error, Handle, MsgInfo, SIG_EXITED, SIG_PEER_CLOSED, SIG_READABLE, STATUS_EXITED,
    SpawnIdentity, bootstrap, call, channel_create, channel_read, channel_write, deadline_after,
    debug_format, debug_write, handle_close, ns, process_status, quota_create, spawn, wait_one,
};

const SECOND: u64 = 1_000_000_000;
/// How long an open or a request may take (a check may wait for the rate limit, and Argon2
/// under emulation takes most of a second).
const ANSWER_NS: u64 = 30 * SECOND;
/// The test fixture's password (`user/testconf/accounts`; a test value, not a secret).
const TEST_PASSWORD: &[u8] = b"sumi-test-password";
const VERIFY_PATH: &str = "/admin/accounts/verify";
const ACCOUNTS_PATH: &str = "/svc/accounts";
const SELF_PATH: &str = "/boot/bin/verifytest";
const PAGE: u64 = 4096;
const GUEST_UID: u32 = 1001;
const TEST_UID: u32 = 1000;
/// `test`'s groups: its own and `admin` (`user/testconf/accounts`).
const TEST_GROUPS: &[u32] = &[1000, 10];
/// How long each file program may run (`filler` writes 64 MiB, under emulation).
const PROGRAM_NS: u64 = 120 * SECOND;

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

fn status_of(reply: &[u8]) -> Status {
    Header::decode(reply).map_or_else(|s| s, |h| h.status)
}

/// Sends `request` on `conn` and returns the reply's bytes.
fn ask(conn: Handle, request: &mut [u8]) -> Result<Vec<u8>, String> {
    let mut reply = vec![0u8; 4096];
    let info = call(
        conn,
        request,
        &[],
        &mut reply,
        &mut [],
        deadline_after(ANSWER_NS),
    )
    .map_err(|e| format!("call: {e:?}"))?;
    reply.truncate(info.bytes as usize);
    Ok(reply)
}

fn encode(encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>) -> Result<Vec<u8>, String> {
    let mut buf = vec![0u8; 1024];
    let n = encode(&mut buf).map_err(|s| format!("encode: {}", StatusName(s)))?;
    buf.truncate(n);
    Ok(buf)
}

fn open(view: Handle, path: &str) -> Result<Handle, String> {
    ns::open_wait(view, path, 0, deadline_after(ANSWER_NS))
        .map(|(conn, _)| conn)
        .map_err(|s| format!("cannot open {path}: {}", StatusName(s)))
}

/// The program at `path` as a memory object to spawn.
fn elf_of(view: Handle, path: &str) -> Result<Handle, String> {
    let conn = open(view, path)?;
    let got = sumi_rt::file::stat(conn, deadline_after(ANSWER_NS))
        .map_err(|s| format!("stat {path}: {}", StatusName(s)))
        .and_then(|size| {
            let quota =
                quota_create(size.div_ceil(PAGE).max(1)).map_err(|e| format!("quota: {e:?}"))?;
            sumi_rt::file::get_vmo(conn, quota, deadline_after(ANSWER_NS))
                .map(|(vmo, _)| vmo)
                .map_err(|s| format!("get_vmo {path}: {}", StatusName(s)))
        });
    close(&[conn]);
    got
}

/// Starts `/boot/bin/<name>` with `args` as `uid`/`gid`/`groups` (named `name`, with a
/// `debug_log` and a fresh root of this view), and waits for it to exit with 0.
fn run_as(
    boot: &mut Bootstrap,
    job: Handle,
    authority: Handle,
    name: &str,
    args: &[&[u8]],
    (uid, gid, groups): (u32, u32, &[u32]),
) -> Result<(), String> {
    let view = ns::root().ok_or("no root")?;
    let elf = elf_of(view, &format!("/boot/bin/{name}"));
    close(&[view]);
    let elf = elf?;
    let mut identity = SpawnIdentity {
        authority: authority.0,
        uid,
        gid,
        ngroups: groups.len() as u32,
        ..SpawnIdentity::default()
    };
    identity.groups[..groups.len()].copy_from_slice(groups);
    let startup = Startup {
        args: args.to_vec(),
        env: Vec::new(),
        cwd: b"/",
    };
    let mut bytes = vec![0u8; startup.encoded_len()];
    let n = startup
        .encode(&mut bytes)
        .map_err(|s| format!("start-up bytes: {}", StatusName(s)))?;
    let (Some(log), Some(child_ns)) = (boot.take("debug_log"), ns::root()) else {
        close(&[elf]);
        return Err(format!("no handles for {name}"));
    };
    let spawned = spawn(
        job,
        elf,
        &[log, child_ns],
        b"debug_log\0ns\0",
        name,
        Some(&identity),
        &bytes[..n],
    );
    close(&[elf]);
    let (_, child) = spawned.map_err(|e| format!("spawn {name}: {e:?}"))?;
    let waited = wait_one(child, SIG_EXITED, deadline_after(PROGRAM_NS))
        .map_err(|e| format!("{name} did not end: {e:?}"))
        .and_then(|_| process_status(child).map_err(|e| format!("{name}'s status: {e:?}")));
    close(&[child]);
    match waited? {
        st if st.state == STATUS_EXITED && st.code == 0 => Ok(()),
        st => {
            let line: Vec<String> = args
                .iter()
                .map(|a| String::from_utf8_lossy(a).into_owned())
                .collect();
            Err(format!(
                "`{}`: state {} code {} vector {}",
                line.join(" "),
                st.state,
                st.code,
                st.vector
            ))
        }
    }
}

/// The file programs (plan 7d Task 3): `stdfs` as `test`, `filler` as `guest`, `stdfs after`
/// as `test`.
fn files(log: Handle, boot: &mut Bootstrap, job: Handle, authority: Handle) -> Result<(), String> {
    let test = (TEST_UID, TEST_UID, TEST_GROUPS);
    let guest = (GUEST_UID, GUEST_UID, &[][..]);
    run_as(boot, job, authority, "stdfs", &[b"stdfs"], test)?;
    run_as(boot, job, authority, "filler", &[b"filler"], guest)?;
    run_as(boot, job, authority, "stdfs", &[b"stdfs", b"after"], test)?;
    let _ = debug_write(log, "files checked");
    Ok(())
}

/// The checks; `child_log` is the copy's `debug_log`.
fn checks(
    log: Handle,
    child_log: Handle,
    view: Handle,
    job: Handle,
    authority: Handle,
) -> Result<(), String> {
    let say = |args: std::fmt::Arguments| {
        let _ = debug_format(log, args);
    };
    // 1. VERIFY.
    let verify = open(view, VERIFY_PATH)?;
    let mut request = encode(|b| {
        Verify {
            name: "test",
            password: TEST_PASSWORD,
        }
        .encode(b)
    })?;
    let reply = ask(verify, &mut request)?;
    let ok = VerifyReply::decode(&reply)
        .map_err(|_| format!("verify test: {}", StatusName(status_of(&reply))))?;
    if (ok.user.name, ok.user.uid, ok.groups.as_slice()) != ("test", 1000, &[1000, 10][..]) {
        return Err(format!(
            "verify test: {} uid {} groups {:?}",
            ok.user.name, ok.user.uid, ok.groups
        ));
    }
    say(format_args!(
        "verify ok uid {} groups {:?}",
        ok.user.uid, ok.groups
    ));
    let mut request = encode(|b| {
        Verify {
            name: "test",
            password: b"not-the-password",
        }
        .encode(b)
    })?;
    let reply = ask(verify, &mut request)?;
    match status_of(&reply) {
        s if s == from_error(Error::AccessDenied) => say(format_args!("verify denied")),
        s => return Err(format!("wrong password: {}", StatusName(s))),
    }
    close(&[verify]);

    // 2. The hash file is not served.
    for path in ["/boot/private/accountd/hashes", "/boot/private"] {
        match ns::open(view, path, 0, deadline_after(ANSWER_NS)) {
            Err(s) if s == NOT_FOUND => {}
            Err(s) => return Err(format!("{path}: {}", StatusName(s))),
            Ok((conn, _)) => {
                close(&[conn]);
                return Err(format!("{path} opened"));
            }
        }
    }
    say(format_args!("hashes hidden"));

    // 3. CHANGE_OWN as guest, in a copy of this program.
    let elf = elf_of(view, SELF_PATH)?;
    let (ours, theirs) = channel_create().map_err(|e| format!("channel: {e:?}"))?;
    let child_ns = ns::root().ok_or("no root for the copy")?;
    let identity = SpawnIdentity {
        authority: authority.0,
        uid: GUEST_UID,
        gid: GUEST_UID,
        ngroups: 0,
        ..SpawnIdentity::default()
    };
    let spawned = spawn(
        job,
        elf,
        &[child_log, child_ns, theirs],
        b"debug_log\0ns\0guest\0",
        "verifyguest",
        Some(&identity),
        &[],
    );
    close(&[elf]);
    let (_, child) = spawned.map_err(|e| format!("spawn as guest: {e:?}"))?;
    // A copy that failed before it answered closes its end as it exits.
    wait_one(
        ours,
        SIG_READABLE | SIG_PEER_CLOSED,
        deadline_after(4 * ANSWER_NS),
    )
    .map_err(|e| format!("the guest's answer: {e:?}"))?;
    let mut buf = [0u8; 4];
    let mut info = MsgInfo::default();
    channel_read(ours, &mut buf, &mut [], &mut info).map_err(|e| format!("read: {e:?}"))?;
    close(&[ours, child]);
    match Status::from_le_bytes(buf) {
        s if s == from_error(Error::AccessDenied) => {
            say(format_args!("guest checked"));
            Ok(())
        }
        s => Err(format!("guest's change_own: {}", StatusName(s))),
    }
}

/// The copy started as `guest`: `CHANGE_OWN` with a wrong old password.
fn guest(log: Handle, peer: Handle) -> Result<(), String> {
    let view = ns::root().ok_or("no namespace")?;
    let accounts = open(view, ACCOUNTS_PATH)?;
    // The stamp names it: `ME` is guest.
    let mut request = encode(|b| Me.encode(b))?;
    let reply = ask(accounts, &mut request)?;
    match UserReply::decode(&reply) {
        Ok(me) if (me.user.name, me.user.uid) == ("guest", GUEST_UID) => {}
        Ok(me) => return Err(format!("me: {} uid {}", me.user.name, me.user.uid)),
        Err(_) => return Err(format!("me: {}", StatusName(status_of(&reply)))),
    }
    let mut request = encode(|b| {
        ChangeOwn {
            old: b"not-the-password",
            new: b"another-password",
        }
        .encode(b)
    })?;
    let reply = ask(accounts, &mut request)?;
    let status = status_of(&reply);
    let _ = channel_write(peer, &status.to_le_bytes(), &[]);
    if status == from_error(Error::AccessDenied) {
        let _ = debug_write(log, "change_own denied");
        Ok(())
    } else if status == OK {
        Err("change_own with a wrong password: OK".into())
    } else {
        Err(format!("change_own: {}", StatusName(status)))
    }
}

fn main() -> ExitCode {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return ExitCode::from(1);
    };
    let result = match boot.take("guest") {
        Some(peer) => guest(log, peer),
        None => match (
            boot.take("debug_log"),
            boot.take("ns"),
            boot.take("job"),
            boot.take("identity_authority"),
        ) {
            (Some(child_log), Some(view), Some(job), Some(authority)) => {
                checks(log, child_log, view, job, authority)
                    .and_then(|()| files(log, &mut boot, job, authority))
            }
            _ => Err("a bootstrap handle is missing".into()),
        },
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            let _ = debug_format(log, format_args!("FAILED: {why}"));
            ExitCode::from(2)
        }
    }
}
