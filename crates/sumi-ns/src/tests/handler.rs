//! Host tests of `nsd`'s request handler ([`State`]): one per rule of spec §11, hostile input
//! included (Review Focus 4). The fixture is shared with the other handler tests.

use std::collections::BTreeMap;
use std::format;
use std::string::String;
use std::vec;
use std::vec::Vec;

use sumi_abi::{Error, Handle, MAX_GROUPS, Stamp};
use sumi_proto::dir::{
    self, Bind, BindScope, Derive, Mkdir, NODE, OnOpen, Open, ReadDir, ReadDirReply, Unbind,
};
use sumi_proto::header::{HEADER_LEN, Header};
use sumi_proto::{BAD_MESSAGE, BAD_PATH, EXISTS, NOT_FOUND, OK, Status, UNAVAILABLE, UNSUPPORTED};
use sumi_proto::{PATH_MAX, from_error, kind};

use crate::server::{DepositId, Deposits, Effect, State};
use crate::{CLIENT_HANDLES, CONNECTIONS_PER_APP, ConnId, MountId};

use super::c;

pub(super) const NSD: u64 = 10;
pub(super) const CLIENT: u64 = 20;

/// The stamp of process `pid` alone in its app: the app id is the pid, so a test that counts
/// per app may name either.
pub(super) fn stamp(pid: u64) -> Stamp {
    stamp_in(pid, pid)
}

/// The stamp of process `pid` in app `app`.
pub(super) fn stamp_in(pid: u64, app: u64) -> Stamp {
    Stamp {
        pid,
        app,
        uid: 0,
        gid: 0,
        ngroups: 0,
        groups: [0; MAX_GROUPS],
    }
}

/// Deposits that succeed while `pages` are left, recording what was taken and freed.
pub(super) struct FakeDeposits {
    pub(super) pages: u64,
    next: u64,
    pub(super) taken: Vec<(DepositId, u64)>,
    pub(super) quotas: Vec<Handle>,
}

impl FakeDeposits {
    fn new(pages: u64) -> FakeDeposits {
        FakeDeposits {
            pages,
            next: 1,
            taken: Vec::new(),
            quotas: Vec::new(),
        }
    }
}

impl Deposits for FakeDeposits {
    fn take(&mut self, quota: Handle, pages: u64) -> Result<DepositId, Status> {
        self.quotas.push(quota);
        if pages > self.pages {
            return Err(from_error(Error::NoMemory));
        }
        self.pages -= pages;
        let id = DepositId::new(self.next);
        self.next += 1;
        self.taken.push((id, pages));
        Ok(id)
    }
}

/// Handles carried by test messages: fresh, distinct values.
pub(super) struct Handles(u64);

impl Handles {
    pub(super) fn take(&mut self, n: usize) -> Vec<Handle> {
        (0..n)
            .map(|_| {
                self.0 += 1;
                Handle(self.0)
            })
            .collect()
    }
}

/// A state with `/boot` mounted (mount from `boot`), the admin connection, and a plain
/// connection to the system root opened by `CLIENT`.
pub(super) struct Fixture {
    pub(super) st: State,
    pub(super) admin: ConnId,
    pub(super) plain: ConnId,
    pub(super) boot: MountId,
    pub(super) hs: Handles,
    pub(super) deposits: FakeDeposits,
    /// The app of each pid that is not alone in its own (see [`stamp`]).
    pub(super) apps: BTreeMap<u64, u64>,
}

pub(super) fn fixture() -> Fixture {
    let mut st = State::new(NSD);
    let admin = st.admin();
    let mut hs = Handles(1000);
    let boot_h = hs.take(1)[0];
    let effects = st.mount_boot(admin, boot_h);
    let boot = match effects.as_slice() {
        [Effect::Mount { mount, node }] if *node == boot_h => *mount,
        other => panic!("{other:?}"),
    };
    let mut f = Fixture {
        st,
        admin,
        plain: c(0),
        boot,
        hs,
        deposits: FakeDeposits::new(1 << 20),
        apps: BTreeMap::new(),
    };
    let (plain, _) = f.open_dir(admin, "", CLIENT);
    f.plain = plain;
    f
}

impl Fixture {
    pub(super) fn send(
        &mut self,
        conn: ConnId,
        msg: &[u8],
        pid: u64,
        handles: &[Handle],
    ) -> Vec<Effect> {
        let app = self.apps.get(&pid).copied().unwrap_or(pid);
        self.st
            .handle(conn, msg, &stamp_in(pid, app), handles, &mut self.deposits)
    }

    /// Opens `path` on `conn` as `pid`, expecting a directory of `nsd`: the new connection.
    pub(super) fn open_dir(&mut self, conn: ConnId, path: &str, pid: u64) -> (ConnId, Handle) {
        let end = self.hs.take(1)[0];
        let effects = self.send(conn, &open_msg(0, path, None), pid, &[end]);
        match effects.as_slice() {
            [
                Effect::Accept {
                    conn,
                    end: e,
                    kind: Some(k),
                },
            ] if *e == end && *k == kind::DIR => (*conn, end),
            other => panic!("open {path:?}: {other:?}"),
        }
    }

    /// A request with a status reply (txid 7): its status, and the other effects.
    pub(super) fn status_call(
        &mut self,
        conn: ConnId,
        msg: &[u8],
        pid: u64,
        handles: &[Handle],
    ) -> (Status, Vec<Effect>) {
        let mut msg = msg.to_vec();
        msg[..4].copy_from_slice(&7u32.to_le_bytes());
        let mut effects = self.send(conn, &msg, pid, handles);
        let i = effects
            .iter()
            .position(|e| matches!(e, Effect::Send { conn: to, .. } if *to == conn))
            .unwrap_or_else(|| panic!("no reply: {effects:?}"));
        let Effect::Send { bytes, .. } = effects.remove(i) else {
            unreachable!()
        };
        assert_eq!(bytes.len(), HEADER_LEN);
        let h = Header::decode(&bytes).unwrap();
        assert_eq!(h.txid, 7);
        assert_eq!(h.ordinal, Header::decode(&msg).unwrap().ordinal);
        (h.status, effects)
    }
}

pub(super) fn open_msg(flags: u32, path: &str, on_behalf_of: Option<Stamp>) -> Vec<u8> {
    open_msg_mode(flags, 0o644, path, on_behalf_of)
}

pub(super) fn open_msg_mode(
    flags: u32,
    mode: u16,
    path: &str,
    on_behalf_of: Option<Stamp>,
) -> Vec<u8> {
    let mut buf = vec![0u8; 2048];
    let n = Open {
        flags,
        mode,
        path,
        on_behalf_of,
    }
    .encode(&mut buf)
    .unwrap();
    buf.truncate(n);
    buf
}

pub(super) fn encode(f: impl FnOnce(&mut [u8]) -> Result<usize, Status>) -> Vec<u8> {
    let mut buf = vec![0u8; 1 << 17];
    let n = f(&mut buf).unwrap();
    buf.truncate(n);
    buf
}

pub(super) fn bind_msg(path: &str) -> Vec<u8> {
    encode(|b| Bind { path }.encode(b))
}

pub(super) fn unbind_msg(path: &str) -> Vec<u8> {
    encode(|b| Unbind { path }.encode(b))
}

pub(super) fn scope_msg(scope: &str) -> Vec<u8> {
    encode(|b| BindScope { scope }.encode(b))
}

pub(super) fn derive_msg(keep: &[&str], add: &[&str]) -> Vec<u8> {
    encode(|b| {
        Derive {
            keep: keep.to_vec(),
            add: add.to_vec(),
        }
        .encode(b)
    })
}

pub(super) fn read_dir_msg(cursor: u64) -> Vec<u8> {
    encode(|b| ReadDir { cursor }.encode(b))
}

#[test]
fn forward_keeps_the_mode() {
    let mut f = fixture();
    let end = f.hs.take(1)[0];
    let msg = open_msg_mode(dir::CREATE | dir::WRITE, 0o600, "/boot/new", Some(stamp(1)));
    let effects = f.send(f.plain, &msg, CLIENT, &[end]);
    let [Effect::Forward { bytes, .. }] = effects.as_slice() else {
        panic!("{effects:?}")
    };
    let fwd = Open::decode(bytes).unwrap();
    assert_eq!(fwd.mode, 0o600);
    assert_eq!(fwd.flags, dir::CREATE | dir::WRITE);
    assert_eq!(fwd.path, "new");
    assert_eq!(fwd.on_behalf_of.unwrap().pid, CLIENT);
}

#[test]
fn open_serves_a_directory_or_forwards_into_a_mount() {
    let mut f = fixture();
    let (svc, _) = f.open_dir(f.plain, "/svc", CLIENT);
    // Relative to a subdirectory there is no leading slash.
    let end = f.hs.take(1)[0];
    let effects = f.send(svc, &open_msg(0, "/x", None), CLIENT, &[end]);
    assert_eq!(
        effects,
        vec![Effect::OnOpen {
            end,
            status: BAD_PATH,
            kind: 0
        }]
    );
    // A forward carries the client's stamp and the rest of the path; whatever on_behalf_of
    // the client wrote is replaced.
    let end = f.hs.take(1)[0];
    let lie = Some(stamp(1));
    let effects = f.send(f.plain, &open_msg(0, "/boot/bin/x", lie), CLIENT, &[end]);
    let [
        Effect::Forward {
            mount,
            bytes,
            end: e,
        },
    ] = effects.as_slice()
    else {
        panic!("{effects:?}")
    };
    assert_eq!((*mount, *e), (f.boot, end));
    let fwd = Open::decode(bytes).unwrap();
    assert_eq!(fwd.path, "bin/x");
    assert_eq!(fwd.flags, 0);
    assert_eq!(fwd.on_behalf_of.unwrap().pid, CLIENT);
    // Missing: NOT_FOUND on the server end.
    let end = f.hs.take(1)[0];
    let effects = f.send(f.plain, &open_msg(0, "/svc/none", None), CLIENT, &[end]);
    assert_eq!(
        effects,
        vec![Effect::OnOpen {
            end,
            status: NOT_FOUND,
            kind: 0
        }]
    );
}

#[test]
fn a_node_open_into_a_mount_is_refused_not_forwarded() {
    const ACCESS_DENIED: Status = from_error(Error::AccessDenied);
    // Node connections are for binding (spec §10.4, §11): a supervisor opens them on the
    // `outgoing` it holds, before binding. A client asking `nsd` for one through a mount would
    // reach the service on `nsd`'s mount connection, its `outgoing`, where a NODE open is
    // trusted, so `nsd` refuses it rather than forward or quietly strip it.
    let mut f = fixture();
    let end = f.hs.take(1)[0];
    let effects = f.send(
        f.plain,
        &open_msg(NODE, "/boot/bin/x", None),
        CLIENT,
        &[end],
    );
    assert_eq!(
        effects,
        vec![Effect::OnOpen {
            end,
            status: ACCESS_DENIED,
            kind: 0
        }]
    );
    // Also of the mount's own root.
    let end = f.hs.take(1)[0];
    let effects = f.send(f.plain, &open_msg(NODE, "/boot", None), CLIENT, &[end]);
    assert_eq!(
        effects,
        vec![Effect::OnOpen {
            end,
            status: ACCESS_DENIED,
            kind: 0
        }]
    );
    // A synthetic directory of `nsd`'s own speaks only the directory protocol anyway: a NODE
    // open of one is the same directory connection.
    let end = f.hs.take(1)[0];
    let effects = f.send(f.plain, &open_msg(NODE, "/svc", None), CLIENT, &[end]);
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Accept {
                kind: Some(kind::DIR),
                ..
            }]
        ),
        "{effects:?}"
    );
}

/// Plan 7e Task 4: a view keeping a path inside a mount forwards each open to that mount's
/// server with the kept path in front, for the same client, and nothing beside it.
#[test]
fn a_keep_inside_a_mount_forwards_below_its_prefix() {
    let mut f = fixture();
    let [end, quota] = f.hs.take(2)[..] else {
        unreachable!()
    };
    let (status, effects) = f.status_call(
        f.plain,
        &derive_msg(&["/boot/bin"], &[]),
        CLIENT,
        &[end, quota],
    );
    assert_eq!(status, OK);
    let [Effect::Accept { conn: view, .. }] = effects.as_slice() else {
        panic!("{effects:?}")
    };
    let view = *view;
    let forwarded = |f: &mut Fixture, conn: ConnId, path: &str| {
        let end = f.hs.take(1)[0];
        let effects = f.send(conn, &open_msg(0, path, Some(stamp(1))), CLIENT, &[end]);
        match effects.as_slice() {
            [
                Effect::Forward {
                    mount,
                    bytes,
                    end: e,
                },
            ] if *e == end => {
                let fwd = Open::decode(bytes).unwrap();
                assert_eq!(fwd.on_behalf_of.unwrap().pid, CLIENT);
                Ok((*mount, String::from(fwd.path)))
            }
            [Effect::OnOpen { status, end: e, .. }] if *e == end => Err(*status),
            other => panic!("{path}: {other:?}"),
        }
    };
    let boot = f.boot;
    assert_eq!(
        forwarded(&mut f, view, "/boot/bin"),
        Ok((boot, "bin".into()))
    );
    assert_eq!(
        forwarded(&mut f, view, "/boot/bin/ls"),
        Ok((boot, "bin/ls".into()))
    );
    assert_eq!(forwarded(&mut f, view, "/boot/etc/passwd"), Err(NOT_FOUND));
    assert_eq!(forwarded(&mut f, view, "/boot/bin/../etc"), Err(BAD_PATH));
    // From the view's own `/boot` directory, relative paths are forwarded the same way.
    let (dir, _) = f.open_dir(view, "/boot", CLIENT);
    assert_eq!(
        forwarded(&mut f, dir, "bin/sh"),
        Ok((boot, "bin/sh".into()))
    );
    assert_eq!(forwarded(&mut f, dir, "etc"), Err(NOT_FOUND));
    // A node connection through it is refused, as through any mount.
    let end = f.hs.take(1)[0];
    let effects = f.send(view, &open_msg(NODE, "/boot/bin", None), CLIENT, &[end]);
    assert_eq!(
        effects,
        vec![Effect::OnOpen {
            end,
            status: from_error(Error::AccessDenied),
            kind: 0
        }]
    );
}

#[test]
fn a_forward_with_the_longest_path_and_a_full_stamp_fits() {
    let mut f = fixture();
    let mut client = stamp(CLIENT);
    client.ngroups = MAX_GROUPS as u32;
    // The longest path a client can send that resolves into /boot: "/boot/" and the rest.
    let rest = PATH_MAX - "/boot/".len();
    let long = format!("/boot/{}", "a/".repeat(rest / 2) + &"a".repeat(rest % 2));
    let long = long.trim_end_matches('/');
    let end = f.hs.take(1)[0];
    let effects = f.st.handle(
        f.plain,
        &open_msg(0, long, None),
        &client,
        &[end],
        &mut f.deposits,
    );
    let [Effect::Forward { bytes, .. }] = effects.as_slice() else {
        panic!("{effects:?}")
    };
    let fwd = Open::decode(bytes).unwrap();
    assert_eq!(fwd.path, &long["/boot/".len()..]);
    assert_eq!(fwd.on_behalf_of.unwrap().ngroups, MAX_GROUPS as u32);
}

#[test]
fn an_open_forwarded_to_nsd_itself_counts_for_its_on_behalf_of() {
    let mut f = fixture();
    // An open stamped with nsd's own pid came through a mount: its on_behalf_of is trusted,
    // and passed on.
    let end = f.hs.take(1)[0];
    let effects = f.send(
        f.plain,
        &open_msg(0, "/boot/a", Some(stamp(33))),
        NSD,
        &[end],
    );
    let [Effect::Forward { bytes, .. }] = effects.as_slice() else {
        panic!("{effects:?}")
    };
    assert_eq!(Open::decode(bytes).unwrap().on_behalf_of.unwrap().pid, 33);
    // And it is app 33's connection that counts (pid 33 is alone in app 33).
    for _ in 0..CONNECTIONS_PER_APP {
        f.open_dir(f.plain, "/svc", 33);
    }
    let end = f.hs.take(1)[0];
    let effects = f.send(f.plain, &open_msg(0, "/svc", Some(stamp(33))), NSD, &[end]);
    assert_eq!(
        effects,
        vec![Effect::OnOpen {
            end,
            status: from_error(Error::NoMemory),
            kind: 0
        }]
    );
    // Anyone else may still open.
    f.open_dir(f.plain, "/svc", 34);
}

#[test]
fn directory_connections_per_app_are_capped() {
    let mut f = fixture();
    // The fixture's plain connection is CLIENT's first.
    let mut conns = Vec::new();
    for _ in 1..CONNECTIONS_PER_APP {
        conns.push(f.open_dir(f.plain, "", CLIENT).0);
    }
    let end = f.hs.take(1)[0];
    let effects = f.send(f.plain, &open_msg(0, "", None), CLIENT, &[end]);
    assert_eq!(
        effects,
        vec![Effect::OnOpen {
            end,
            status: from_error(Error::NoMemory),
            kind: 0
        }]
    );
    // A bind scope connection counts too.
    let end = f.hs.take(1)[0];
    let (status, rest) = f.status_call(f.admin, &scope_msg("/svc"), CLIENT, &[end]);
    assert_eq!(status, from_error(Error::NoMemory));
    assert_eq!(rest, vec![Effect::Close(end)]);
    // Closing one makes room.
    assert!(f.st.conn_closed(conns[0]).is_empty());
    f.open_dir(f.plain, "", CLIENT);
}

#[test]
fn client_connections_are_capped_in_all() {
    let mut f = fixture();
    let mut pid = 1000;
    // The fixture's plain connection was opened through the admin connection: it is from the
    // scope holders' pool.
    let mut opened = 0;
    while opened < CLIENT_HANDLES {
        for _ in 0..CONNECTIONS_PER_APP.min(CLIENT_HANDLES - opened) {
            f.open_dir(f.plain, "", pid);
            opened += 1;
        }
        pid += 1;
    }
    let end = f.hs.take(1)[0];
    let effects = f.send(f.plain, &open_msg(0, "", None), pid + 1, &[end]);
    assert_eq!(
        effects,
        vec![Effect::OnOpen {
            end,
            status: from_error(Error::NoMemory),
            kind: 0
        }]
    );
}

/// Ruling T4-C1: making a directory whose name is already one of `nsd`'s (a folder, a mount
/// point, a kept path inside a mount) answers `EXISTS`, so `std`'s `create_dir_all` takes it as
/// there; any other name stays `UNSUPPORTED`. Nothing is forwarded or created.
#[test]
fn mkdir_of_a_name_nsd_holds_answers_exists() {
    let mut f = fixture();
    let mkdir = |path: &str| encode(|b| Mkdir { path, mode: 0o755 }.encode(b));
    let plain = f.plain;
    for (name, want) in [
        ("svc", EXISTS),
        ("boot", EXISTS),
        ("nosuch", UNSUPPORTED),
        ("svc/x", UNSUPPORTED),
        ("..", BAD_PATH),
        ("", BAD_PATH),
    ] {
        let (status, effects) = f.status_call(plain, &mkdir(name), CLIENT, &[]);
        assert_eq!(status, want, "{name:?}");
        assert!(effects.is_empty(), "{name:?}: {effects:?}");
    }
    // From a directory connection below the root, and a sub-mount's name in a derived view.
    let (dev, _) = f.open_dir(plain, "/dev", CLIENT);
    let (status, _) = f.status_call(dev, &mkdir("nosuch"), CLIENT, &[]);
    assert_eq!(status, UNSUPPORTED);
    let [end, quota] = f.hs.take(2)[..] else {
        unreachable!()
    };
    let (status, effects) = f.status_call(
        plain,
        &derive_msg(&["/boot/bin"], &[]),
        CLIENT,
        &[end, quota],
    );
    assert_eq!(status, OK);
    let [Effect::Accept { conn: view, .. }] = effects.as_slice() else {
        panic!("{effects:?}")
    };
    let view = *view;
    let (boot, _) = f.open_dir(view, "/boot", CLIENT);
    let (status, effects) = f.status_call(boot, &mkdir("bin"), CLIENT, &[]);
    assert_eq!(status, EXISTS);
    assert!(effects.is_empty(), "{effects:?}");
    let (status, _) = f.status_call(boot, &mkdir("etc"), CLIENT, &[]);
    assert_eq!(status, UNSUPPORTED);
    let (status, _) = f.status_call(view, &mkdir("boot"), CLIENT, &[]);
    assert_eq!(status, EXISTS);
    let (status, _) = f.status_call(view, &mkdir("svc"), CLIENT, &[]);
    assert_eq!(status, UNSUPPORTED);
    // A message with a handle is malformed, and the handle is closed.
    let h = f.hs.take(1);
    let (status, effects) = f.status_call(plain, &mkdir("svc"), CLIENT, &h);
    assert_eq!(status, BAD_MESSAGE);
    assert_eq!(effects, vec![Effect::Close(h[0])]);
}

#[test]
fn read_dir_replies_with_entries() {
    let mut f = fixture();
    let mut msg = read_dir_msg(0);
    msg[..4].copy_from_slice(&9u32.to_le_bytes());
    let effects = f.send(f.plain, &msg, CLIENT, &[]);
    let [Effect::Send { conn, bytes }] = effects.as_slice() else {
        panic!("{effects:?}")
    };
    assert_eq!(*conn, f.plain);
    let h = Header::decode(bytes).unwrap();
    assert_eq!((h.txid, h.ordinal, h.status), (9, dir::READ_DIR, OK));
    let reply = ReadDirReply::decode(bytes).unwrap();
    assert_eq!(reply.next_cursor, 0);
    let names: Vec<(&str, u32)> = reply.entries.iter().map(|e| (e.name, e.kind)).collect();
    assert_eq!(
        names,
        vec![
            ("boot", kind::REMOTE),
            ("dev", kind::DIR),
            ("svc", kind::DIR)
        ]
    );
}

#[test]
fn derive_takes_a_deposit_and_frees_it_with_the_view() {
    let mut f = fixture();
    let [end, quota, add] = f.hs.take(3)[..] else {
        unreachable!()
    };
    let (status, effects) = f.status_call(
        f.admin,
        &derive_msg(&["/svc"], &["/extra"]),
        CLIENT,
        &[end, quota, add],
    );
    assert_eq!(status, OK);
    assert_eq!(f.deposits.quotas, vec![quota]);
    assert_eq!(f.deposits.taken.len(), 1);
    assert_eq!(f.deposits.taken[0].1, 1);
    let deposit = f.deposits.taken[0].0;
    let [
        Effect::Mount { mount, node },
        Effect::Accept {
            conn: view,
            end: e,
            kind: None,
        },
    ] = effects.as_slice()
    else {
        panic!("{effects:?}")
    };
    assert_eq!((*node, *e), (add, end));
    let (view, add_mount) = (*view, *mount);
    // The view sees /svc and /extra, not /boot.
    let probe = f.hs.take(1)[0];
    let effects = f.send(view, &open_msg(0, "/boot", None), CLIENT, &[probe]);
    assert_eq!(
        effects,
        vec![Effect::OnOpen {
            end: probe,
            status: NOT_FOUND,
            kind: 0
        }]
    );
    let (sub, _) = f.open_dir(view, "/svc", CLIENT);
    // The view lives while any of its connections does.
    assert!(f.st.conn_closed(view).is_empty());
    let mut effects = f.st.conn_closed(sub);
    effects.sort_by_key(|e| format!("{e:?}"));
    assert_eq!(
        effects,
        vec![Effect::FreeDeposit(deposit), Effect::Unmount(add_mount)]
    );
}

#[test]
fn derive_pays_for_the_views_size() {
    let mut f = fixture();
    let deep: String = (0..200).map(|i| format!("/d{i}")).collect();
    let [end, quota, add] = f.hs.take(3)[..] else {
        unreachable!()
    };
    let (status, _) = f.status_call(
        f.admin,
        &derive_msg(&[], &[&deep]),
        CLIENT,
        &[end, quota, add],
    );
    assert_eq!(status, OK);
    assert!(f.deposits.taken[0].1 > 1, "{:?}", f.deposits.taken);
}

#[test]
fn a_failed_derive_closes_the_new_end_and_the_adds() {
    let mut f = fixture();
    f.deposits.pages = 0;
    let [end, quota, add] = f.hs.take(3)[..] else {
        unreachable!()
    };
    let (status, mut effects) = f.status_call(
        f.admin,
        &derive_msg(&["/svc"], &["/extra"]),
        CLIENT,
        &[end, quota, add],
    );
    assert_eq!(status, from_error(Error::NoMemory));
    effects.sort_by_key(|e| format!("{e:?}"));
    assert_eq!(effects, vec![Effect::Close(end), Effect::Close(add)]);
    assert_eq!(f.deposits.quotas, vec![quota]);
    // A derive that fails in the tree closes the quota as well.
    let [end, quota] = f.hs.take(2)[..] else {
        unreachable!()
    };
    let (status, mut effects) =
        f.status_call(f.admin, &derive_msg(&["/none"], &[]), CLIENT, &[end, quota]);
    assert_eq!(status, NOT_FOUND);
    effects.sort_by_key(|e| format!("{e:?}"));
    assert_eq!(effects, vec![Effect::Close(end), Effect::Close(quota)]);
    // Only on a view root.
    let (svc, _) = f.open_dir(f.admin, "/svc", CLIENT);
    let [end, quota] = f.hs.take(2)[..] else {
        unreachable!()
    };
    let (status, _) = f.status_call(svc, &derive_msg(&[], &[]), CLIENT, &[end, quota]);
    assert_eq!(status, UNSUPPORTED);
}

#[test]
fn views_per_app_are_capped() {
    let mut f = fixture();
    for _ in 0..CONNECTIONS_PER_APP {
        let h = f.hs.take(2);
        let (status, _) = f.status_call(f.admin, &derive_msg(&["/svc"], &[]), CLIENT, &h);
        assert_eq!(status, OK);
    }
    let h = f.hs.take(2);
    let (status, mut effects) = f.status_call(f.admin, &derive_msg(&["/svc"], &[]), CLIENT, &h);
    assert_eq!(status, from_error(Error::NoMemory));
    effects.sort_by_key(|e| format!("{e:?}"));
    assert_eq!(effects, vec![Effect::Close(h[0]), Effect::Close(h[1])]);
    assert_eq!(f.deposits.taken.len(), CONNECTIONS_PER_APP);
}

#[test]
fn bind_unbind_and_scopes() {
    let mut f = fixture();
    let node = f.hs.take(1)[0];
    let (status, effects) = f.status_call(f.admin, &bind_msg("/svc/x"), CLIENT, &[node]);
    assert_eq!(status, OK);
    let [
        Effect::Mount {
            mount: first,
            node: n,
        },
    ] = effects.as_slice()
    else {
        panic!("{effects:?}")
    };
    assert_eq!(*n, node);
    let first = *first;
    // A /svc scope connection, then a bind outside it.
    let end = f.hs.take(1)[0];
    let (status, effects) = f.status_call(f.admin, &scope_msg("/svc"), CLIENT, &[end]);
    assert_eq!(status, OK);
    let [
        Effect::Accept {
            conn: scoped,
            kind: None,
            ..
        },
    ] = effects.as_slice()
    else {
        panic!("{effects:?}")
    };
    let scoped = *scoped;
    let node = f.hs.take(1)[0];
    let (status, effects) = f.status_call(scoped, &bind_msg("/dev/y"), CLIENT, &[node]);
    assert_eq!(status, from_error(Error::AccessDenied));
    assert_eq!(effects, vec![Effect::Close(node)]);
    // /svc/x belongs to the admin connection.
    let node = f.hs.take(1)[0];
    let (status, _) = f.status_call(scoped, &bind_msg("/svc/x"), CLIENT, &[node]);
    assert_eq!(status, from_error(Error::AccessDenied));
    // A scope can only narrow.
    let end = f.hs.take(1)[0];
    let (status, effects) = f.status_call(scoped, &scope_msg("/dev"), CLIENT, &[end]);
    assert_eq!(status, from_error(Error::AccessDenied));
    assert_eq!(effects, vec![Effect::Close(end)]);
    let end = f.hs.take(1)[0];
    let (status, _) = f.status_call(scoped, &scope_msg("/svc/deeper"), CLIENT, &[end]);
    assert_eq!(status, OK);
    // The owner rebinds in place; unbinds.
    let node = f.hs.take(1)[0];
    let (status, effects) = f.status_call(f.admin, &bind_msg("/svc/x"), CLIENT, &[node]);
    assert_eq!(status, OK);
    let [Effect::Mount { mount: second, .. }, Effect::Unmount(old)] = effects.as_slice() else {
        panic!("{effects:?}")
    };
    assert_eq!(*old, first);
    let second = *second;
    let (status, effects) = f.status_call(f.admin, &unbind_msg("/svc/x"), CLIENT, &[]);
    assert_eq!(status, OK);
    assert_eq!(effects, vec![Effect::Unmount(second)]);
    // The scoped connection binds its own; when it closes, its mounts die.
    let node = f.hs.take(1)[0];
    let (status, effects) = f.status_call(scoped, &bind_msg("/svc/z"), CLIENT, &[node]);
    assert_eq!(status, OK);
    let [Effect::Mount { mount: z, .. }] = effects.as_slice() else {
        panic!("{effects:?}")
    };
    let z = *z;
    assert_eq!(f.st.conn_closed(scoped), vec![Effect::Unmount(z)]);
    let probe = f.hs.take(1)[0];
    let effects = f.send(f.plain, &open_msg(0, "/svc/z", None), CLIENT, &[probe]);
    assert_eq!(
        effects,
        vec![Effect::OnOpen {
            end: probe,
            status: UNAVAILABLE,
            kind: 0
        }]
    );
}

#[test]
fn a_mount_whose_server_closed_answers_unavailable() {
    let mut f = fixture();
    let effects = f.st.mount_closed(f.boot);
    assert_eq!(effects, vec![Effect::Unmount(f.boot)]);
    let end = f.hs.take(1)[0];
    let effects = f.send(f.plain, &open_msg(0, "/boot/hello", None), CLIENT, &[end]);
    assert_eq!(
        effects,
        vec![Effect::OnOpen {
            end,
            status: UNAVAILABLE,
            kind: 0
        }]
    );
    // A second report changes nothing.
    assert!(f.st.mount_closed(f.boot).is_empty());
}

// ---- Review Focus 4: hostile requests ----

/// Makes a well-formed message and the number of handles it should carry.
type Generator = fn(&mut Rng) -> (Vec<u8>, usize);

/// Hostile messages generated per seed.
const HOSTILE_INPUTS: usize = 10_000;

/// xorshift64*: deterministic, so a failure reproduces.
pub(super) struct Rng(pub(super) u64);

impl Rng {
    pub(super) fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub(super) fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.next() as u8).collect()
    }

    /// A valid path of a few components.
    pub(super) fn path(&mut self) -> String {
        let parts = ["svc", "dev", "boot", "x", "kbd0", "a", "b"];
        let n = 1 + self.below(4);
        (0..n)
            .map(|_| format!("/{}", parts[self.below(parts.len())]))
            .collect()
    }

    /// A path with at least one bad component.
    fn bad_path(&mut self) -> String {
        let bad = ["..", ".", "", "a\0b"];
        let mut p = self.path();
        match self.below(4) {
            0 => p.push('/'),
            1 => p = format!("//{p}"),
            2 => p.push_str(&format!("/{}", "n".repeat(256))),
            _ => p.push_str(&format!("/{}", bad[self.below(bad.len())])),
        }
        if self.below(2) == 0 {
            p.push_str(&self.path());
        }
        p
    }
}

/// Whether an effect does something on the client's behalf (rather than refuse).
fn succeeds(e: &Effect) -> bool {
    matches!(
        e,
        Effect::Accept { .. } | Effect::Forward { .. } | Effect::Mount { .. }
    )
}

/// The handles an effect disposes of.
fn disposed(e: &Effect) -> Option<Handle> {
    match e {
        Effect::Close(h) => Some(*h),
        Effect::OnOpen { end, .. } | Effect::Accept { end, .. } | Effect::Forward { end, .. } => {
            Some(*end)
        }
        Effect::Mount { node, .. } => Some(*node),
        _ => None,
    }
}

/// The status of an error effect: a reply on `conn` that is not OK, or an `OnOpen` refusal.
fn error_status(e: &Effect, conn: ConnId) -> Option<Status> {
    match e {
        Effect::Send { conn: to, bytes } if *to == conn => {
            let h = Header::decode(bytes).ok()?;
            (h.status != OK && bytes.len() == HEADER_LEN).then_some(h.status)
        }
        Effect::OnOpen { status, .. } if *status != OK => Some(*status),
        _ => None,
    }
}

/// Feeds `msg` with `handles` to `conn`. Checks: nothing succeeds, every handle is disposed
/// of exactly once (closed, or answered on and closed), and — unless it is an `Open` without
/// a server end, which spec §11.5 answers with nothing — there is exactly one error. Returns
/// the error.
fn hostile(f: &mut Fixture, conn: ConnId, msg: &[u8], handles: &[Handle]) -> Option<Status> {
    let before = f.st.usage();
    let effects = f.send(conn, msg, CLIENT, handles);
    let what = || format!("message {msg:02x?} with {handles:?}: {effects:?}");
    assert!(!effects.iter().any(succeeds), "{}", what());
    // A refused request holds nothing.
    assert_eq!(f.st.usage(), before, "{}", what());
    let mut gone: Vec<Handle> = effects.iter().filter_map(disposed).collect();
    gone.sort_by_key(|h| h.0);
    let mut want = handles.to_vec();
    want.sort_by_key(|h| h.0);
    assert_eq!(gone, want, "{}", what());
    let errors: Vec<Status> = effects
        .iter()
        .filter_map(|e| error_status(e, conn))
        .collect();
    let open_without_end =
        handles.is_empty() && Header::decode(msg).is_ok_and(|h| h.ordinal == dir::OPEN);
    if open_without_end {
        assert!(effects.is_empty(), "{}", what());
        return None;
    }
    assert_eq!(errors.len(), 1, "{}", what());
    // Nothing else is said: no reply on another connection, no stray effect.
    assert!(
        effects
            .iter()
            .all(|e| matches!(e, Effect::Close(_)) || error_status(e, conn).is_some()),
        "{}",
        what()
    );
    Some(errors[0])
}

/// A raw header with `ordinal` and `flags`, then `body`.
fn raw(ordinal: u32, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut m = Vec::new();
    m.extend_from_slice(&5u32.to_le_bytes());
    m.extend_from_slice(&ordinal.to_le_bytes());
    m.extend_from_slice(&0i32.to_le_bytes());
    m.extend_from_slice(&flags.to_le_bytes());
    m.extend_from_slice(body);
    m
}

/// After the abuse, the state still serves: an open of `/svc` works on the plain
/// connection, a forward into `/boot` works, and a read of the root lists it.
fn still_serves(f: &mut Fixture) {
    let (svc, _) = f.open_dir(f.plain, "/svc", CLIENT + 1);
    assert!(f.st.conn_closed(svc).is_empty());
    let end = f.hs.take(1)[0];
    let effects = f.send(f.plain, &open_msg(0, "/boot/hello", None), CLIENT, &[end]);
    assert!(matches!(effects.as_slice(), [Effect::Forward { mount, .. }] if *mount == f.boot));
    let effects = f.send(f.plain, &read_dir_msg(0), CLIENT, &[]);
    let [Effect::Send { bytes, .. }] = effects.as_slice() else {
        panic!("{effects:?}")
    };
    let reply = ReadDirReply::decode(bytes).unwrap();
    for name in ["boot", "dev", "svc"] {
        assert!(reply.entries.iter().any(|e| e.name == name), "{reply:?}");
    }
}

#[test]
fn ns_hostile_requests() {
    let mut f = fixture();
    let (plain, admin) = (f.plain, f.admin);
    let mut h = Handles(5000);

    // The fixed list.
    // A truncated header.
    assert_eq!(hostile(&mut f, plain, &[1, 0, 0], &[]), Some(BAD_MESSAGE));
    let one = h.take(1);
    assert_eq!(
        hostile(&mut f, plain, &[1, 0, 0, 0, 1], &one),
        Some(BAD_MESSAGE)
    );
    // An unknown ordinal.
    assert_eq!(
        hostile(&mut f, plain, &raw(9999, 0, &[1, 2, 3]), &[]),
        Some(UNSUPPORTED)
    );
    let two = h.take(2);
    assert_eq!(
        hostile(&mut f, admin, &raw(dir::ON_OPEN, 0, &[0; 4]), &two),
        Some(UNSUPPORTED)
    );
    // Flags in the header.
    assert_eq!(
        hostile(&mut f, plain, &raw(dir::READ_DIR, 1, &[0; 4]), &[]),
        Some(BAD_MESSAGE)
    );
    // A path length past the end of the buffer: Bind, Open.
    let mut body = Vec::new();
    body.extend_from_slice(&200u16.to_le_bytes());
    body.extend_from_slice(b"/svc/x");
    let one = h.take(1);
    assert_eq!(
        hostile(&mut f, admin, &raw(dir::BIND, 0, &body), &one),
        Some(BAD_MESSAGE)
    );
    let mut open = open_msg(0, "/svc", None);
    let len = open.len();
    open[len - 6..len - 4].copy_from_slice(&900u16.to_le_bytes());
    let one = h.take(1);
    assert_eq!(hostile(&mut f, plain, &open, &one), Some(BAD_MESSAGE));
    // `..` and other bad paths, in every request that takes a path.
    for (conn, msg, n) in [
        (plain, open_msg(0, "/svc/../boot", None), 1),
        (plain, open_msg(0, "/svc/./x", None), 1),
        (admin, bind_msg("/svc/../dev/x"), 1),
        (admin, unbind_msg("/svc/.."), 0),
        (admin, scope_msg("/svc/.."), 1),
        (admin, derive_msg(&["/svc/.."], &[]), 2),
        (admin, derive_msg(&["/svc"], &["/a//b"]), 3),
    ] {
        let hs = h.take(n);
        assert_eq!(
            hostile(&mut f, conn, &msg, &hs),
            Some(BAD_PATH),
            "{msg:02x?}"
        );
    }
    // An Open with no handle: nothing to answer on.
    assert_eq!(
        hostile(&mut f, plain, &open_msg(0, "/svc", None), &[]),
        None
    );
    // An Open with two handles: BAD_MESSAGE on its first, the other closed.
    let two = h.take(2);
    assert_eq!(
        hostile(&mut f, plain, &open_msg(0, "/svc", None), &two),
        Some(BAD_MESSAGE)
    );
    // An Open with an unknown flag.
    let mut open = open_msg(0, "/svc", None);
    open[16] = 0x80;
    let one = h.take(1);
    assert_eq!(hostile(&mut f, plain, &open, &one), Some(BAD_MESSAGE));
    // A Bind with two handles; with none.
    let two = h.take(2);
    assert_eq!(
        hostile(&mut f, admin, &bind_msg("/svc/q"), &two),
        Some(BAD_MESSAGE)
    );
    assert_eq!(
        hostile(&mut f, admin, &bind_msg("/svc/q"), &[]),
        Some(BAD_MESSAGE)
    );
    // A ReadDir or Unbind with a handle.
    let one = h.take(1);
    assert_eq!(
        hostile(&mut f, plain, &read_dir_msg(0), &one),
        Some(BAD_MESSAGE)
    );
    let one = h.take(1);
    assert_eq!(
        hostile(&mut f, admin, &unbind_msg("/svc/q"), &one),
        Some(BAD_MESSAGE)
    );
    // A Derive with 70 paths (the encoder refuses it: built by hand), and with too few
    // handles.
    let mut body = vec![70u8, 0];
    for _ in 0..70 {
        body.extend_from_slice(&4u16.to_le_bytes());
        body.extend_from_slice(b"/svc");
    }
    let two = h.take(2);
    assert_eq!(
        hostile(&mut f, admin, &raw(dir::DERIVE, 0, &body), &two),
        Some(BAD_MESSAGE)
    );
    let one = h.take(1);
    assert_eq!(
        hostile(&mut f, admin, &derive_msg(&["/svc"], &["/a"]), &one),
        Some(BAD_MESSAGE)
    );
    // Bind, Unbind and BindScope on a connection without a scope.
    let one = h.take(1);
    assert_eq!(
        hostile(&mut f, plain, &bind_msg("/svc/q"), &one),
        Some(from_error(Error::AccessDenied))
    );
    assert_eq!(
        hostile(&mut f, plain, &unbind_msg("/svc/q"), &[]),
        Some(from_error(Error::AccessDenied))
    );
    let one = h.take(1);
    assert_eq!(
        hostile(&mut f, plain, &scope_msg("/svc"), &one),
        Some(from_error(Error::AccessDenied))
    );
    // Trailing bytes.
    let mut msg = read_dir_msg(0);
    msg.push(0);
    assert_eq!(hostile(&mut f, plain, &msg, &[]), Some(BAD_MESSAGE));
    // A message from a connection the state does not know is dropped, handles closed.
    let one = h.take(1);
    let effects = f.send(c(999_999), &read_dir_msg(0), CLIENT, &one);
    assert_eq!(effects, vec![Effect::Close(one[0])]);
    still_serves(&mut f);

    // Seeded hostile messages, each malformed by construction.
    let mut rng = Rng(0x5EED_00A1);
    let goods: [Generator; 6] = [
        |r| (open_msg(r.below(2) as u32, &r.path(), None), 1),
        |r| (read_dir_msg(r.next() as u64), 0),
        |r| (bind_msg(&r.path()), 1),
        |r| (unbind_msg(&r.path()), 0),
        |r| (scope_msg(&r.path()), 1),
        |r| {
            let keep = r.path();
            (derive_msg(&[&keep], &[]), 2)
        },
    ];
    for i in 0..HOSTILE_INPUTS {
        let conn = if rng.below(2) == 0 { plain } else { admin };
        let (msg, handles): (Vec<u8>, Vec<Handle>) = match rng.below(7) {
            // Shorter than a header.
            0 => {
                let n = rng.below(HEADER_LEN);
                (rng.bytes(n), h.take(rng.below(3)))
            }
            // An unknown ordinal.
            1 => {
                let mut ordinal = rng.next() as u32;
                if (1..=6).contains(&ordinal) || ordinal == dir::OPEN {
                    ordinal = 9999;
                }
                let n = rng.below(64);
                (raw(ordinal, 0, &rng.bytes(n)), h.take(rng.below(3)))
            }
            // Flags set.
            2 => {
                let (msg, n) = goods[rng.below(goods.len())](&mut rng);
                let mut msg = msg;
                let flags = (rng.next() as u32) | 1;
                msg[12..16].copy_from_slice(&flags.to_le_bytes());
                (msg, h.take(n))
            }
            // Cut short, or a byte too long.
            3 => {
                let (mut msg, n) = goods[rng.below(goods.len())](&mut rng);
                if rng.below(2) == 0 {
                    let cut = HEADER_LEN + rng.below(msg.len() - HEADER_LEN);
                    msg.truncate(cut);
                } else {
                    msg.push(rng.next() as u8);
                }
                (msg, h.take(n))
            }
            // The wrong number of handles.
            4 => {
                let (msg, n) = goods[rng.below(goods.len())](&mut rng);
                let mut wrong = rng.below(4);
                if wrong == n {
                    wrong = n + 1;
                }
                (msg, h.take(wrong))
            }
            // A bad path.
            5 => {
                let p = rng.bad_path();
                match rng.below(5) {
                    0 => (open_msg(0, &p, None), h.take(1)),
                    1 => (bind_msg(&p), h.take(1)),
                    2 => (unbind_msg(&p), h.take(0)),
                    3 => (scope_msg(&p), h.take(1)),
                    _ => (derive_msg(&["/svc"], &[&p]), h.take(3)),
                }
            }
            // A scope request on a connection without one.
            _ => {
                let p = rng.path();
                let (msg, n) = match rng.below(3) {
                    0 => (bind_msg(&p), 1),
                    1 => (unbind_msg(&p), 0),
                    _ => (scope_msg(&p), 1),
                };
                let hs = h.take(n);
                let status = hostile(&mut f, plain, &msg, &hs);
                assert_eq!(status, Some(from_error(Error::AccessDenied)), "input {i}");
                continue;
            }
        };
        let status = hostile(&mut f, conn, &msg, &handles);
        assert!(
            status.is_some() || handles.is_empty(),
            "input {i}: {msg:02x?}"
        );
    }
    still_serves(&mut f);

    // Pure random bytes: whatever they decode to, nothing panics and every handle is
    // disposed of exactly once.
    let mut rng = Rng(0x5EED_00A2);
    for _ in 0..HOSTILE_INPUTS {
        let n = rng.below(96);
        let mut msg = rng.bytes(n);
        if msg.len() >= 8 && rng.below(2) == 0 {
            let ordinal = 1 + rng.below(6) as u32;
            msg[4..8].copy_from_slice(&ordinal.to_le_bytes());
            if msg.len() >= 16 {
                msg[12..16].fill(0);
            }
        }
        let handles = h.take(rng.below(4));
        let conn = if rng.below(2) == 0 { plain } else { admin };
        let effects = f.send(conn, &msg, CLIENT, &handles);
        let mut gone: Vec<Handle> = effects.iter().filter_map(disposed).collect();
        gone.sort_by_key(|h| h.0);
        assert_eq!(gone, handles, "{msg:02x?}: {effects:?}");
        // Whatever succeeded by chance is undone, so the caps never fill.
        for e in effects {
            match e {
                Effect::Accept { conn, .. } => {
                    f.st.conn_closed(conn);
                }
                Effect::Mount { mount, .. } => {
                    f.st.mount_closed(mount);
                }
                _ => {}
            }
        }
    }
    still_serves(&mut f);
}

#[test]
fn on_open_and_header_helpers_round_trip() {
    // The handler's replies decode as the protocol says (a sanity check of the test helpers).
    let mut buf = [0u8; 32];
    let n = OnOpen {
        status: NOT_FOUND,
        kind: 0,
    }
    .encode(&mut buf)
    .unwrap();
    assert_eq!(OnOpen::decode(&buf[..n]).unwrap().status, NOT_FOUND);
}
