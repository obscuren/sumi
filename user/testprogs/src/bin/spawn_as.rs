//! Spawns children as another identity through the identity authority (ruling R20), and
//! checks the stamp on what they send.
//!
//! Its bootstrap passes `debug_log`, `job` (with `SPAWN`), `self_elf` (a memory object holding
//! this program's image) and `identity_authority` (with `SPAWN_AS`). Each child is a copy of
//! this program started with only `peer`, a channel end: it writes `hello` there and exits.
//!
//! Exits with 0 if every check held, otherwise with the number of the first that failed (for a
//! child's check, 100 times its number plus the code [`hello_from`] returned). Logs
//! `stamp uid 1000 gid 1000 groups [100]` once the first child's stamp has been checked.
#![no_std]
#![no_main]

use sumi_rt::{
    Error, Handle, MAX_GROUPS, MsgInfo, SIG_EXITED, STATUS_EXITED, SpawnIdentity, WAIT_FOREVER,
    bootstrap, channel_create, channel_read_blocking, channel_write, debug_write, handle_duplicate,
    process_status, rights, spawn, wait_one,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

/// Returns `100 * $n` plus the code of a failed [`hello_from`].
macro_rules! check_hello {
    ($n:expr, $hello:expr) => {
        match $hello {
            0 => {}
            code => return 100 * $n + code,
        }
    };
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        // A child: say hello to whoever started it.
        let Some(peer) = boot.take("peer") else {
            return 200;
        };
        return match channel_write(peer, b"hello", &[]) {
            Ok(()) => 0,
            Err(_) => 201,
        };
    };
    let (Some(job), Some(elf), Some(authority)) = (
        boot.take("job"),
        boot.take("self_elf"),
        boot.take("identity_authority"),
    ) else {
        return 99;
    };

    let mut identity = SpawnIdentity {
        authority: authority.0,
        uid: 1000,
        gid: 1000,
        ngroups: 1,
        ..SpawnIdentity::default()
    };
    identity.groups[0] = 100;
    let mut groups = [0u32; MAX_GROUPS];
    groups[0] = 100;
    // As uid 1000, gid 1000, groups [100]: its message carries exactly that.
    check_hello!(
        1,
        hello_from(job, elf, Some(&identity), 1000, 1000, &groups)
    );
    let _ = debug_write(log, "stamp uid 1000 gid 1000 groups [100]");
    // Without an identity, a child acts as its spawner: root, no groups.
    check_hello!(2, hello_from(job, elf, None, 0, 0, &[0; MAX_GROUPS]));

    // More groups than an identity holds: Invalid.
    identity.ngroups = MAX_GROUPS as u32 + 1;
    check!(
        3,
        spawn(job, elf, None, &[], &[], "x", Some(&identity), &[]).map(|_| ())
            == Err(Error::Invalid)
    );
    // MAX_GROUPS groups is fine.
    identity.ngroups = MAX_GROUPS as u32;
    let all: [u32; MAX_GROUPS] = core::array::from_fn(|i| 100 + i as u32);
    identity.groups = all;
    check_hello!(4, hello_from(job, elf, Some(&identity), 1000, 1000, &all));
    // The authority without SPAWN_AS allows nothing.
    let Ok(weak) = handle_duplicate(authority, rights::DUPLICATE | rights::TRANSFER) else {
        return 5;
    };
    identity.authority = weak.0;
    check!(
        5,
        spawn(job, elf, None, &[], &[], "x", Some(&identity), &[]).map(|_| ())
            == Err(Error::AccessDenied)
    );
    0
}

/// Spawns a child as `identity` and reads its `hello`. Returns 0 if the stamp names the child
/// with `uid`, `gid` and `groups` (exactly; entries past the count are zero), and the child
/// exited with 0; otherwise the number (10 to 17) of the first check that failed.
fn hello_from(
    job: Handle,
    elf: Handle,
    identity: Option<&SpawnIdentity>,
    uid: u32,
    gid: u32,
    groups: &[u32; MAX_GROUPS],
) -> i64 {
    let Ok((ours, theirs)) = channel_create() else {
        return 10;
    };
    let Ok((pid, child)) = spawn(
        job,
        elf,
        None,
        &[theirs],
        b"peer\0",
        "spawn_as_child",
        identity,
        &[],
    ) else {
        return 11;
    };
    let mut buf = [0u8; 8];
    let mut info = MsgInfo::default();
    check!(
        12,
        channel_read_blocking(ours, &mut buf, &mut [], &mut info) == Ok(())
    );
    check!(13, &buf[..info.bytes as usize] == b"hello");
    let ngroups = groups.iter().take_while(|&&g| g != 0).count() as u32;
    let stamp = info.stamp;
    check!(
        14,
        (stamp.pid, stamp.uid, stamp.gid, stamp.ngroups) == (pid, uid, gid, ngroups)
    );
    check!(15, stamp.groups == *groups);
    check!(
        16,
        wait_one(child, SIG_EXITED, WAIT_FOREVER).is_ok_and(|s| s & SIG_EXITED != 0)
    );
    check!(
        17,
        process_status(child).is_ok_and(|s| (s.state, s.code) == (STATUS_EXITED, 0))
    );
    0
}
