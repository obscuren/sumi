//! Host tests of what `nsd` may be made to hold (review fix round 1): every handle it keeps for
//! a client counts against the caps, the scope holders' handles come from a pool of their own,
//! a view's size and all views' bytes are bounded, and a failed system call sheds a
//! connection only when its client is really gone.

use std::collections::BTreeSet;
use std::format;
use std::string::String;
use std::vec::Vec;

use sumi_abi::{Error, Handle};
use sumi_proto::{OK, Status, from_error, kind};

use crate::server::{Effect, Next, Op, State, Usage, mount_failure};
use crate::{
    ADMIN_HANDLES, Account, Budget, CLIENT_HANDLES, CLIENT_HANDLES_PER_APP, CLIENT_NODE_BYTES,
    CLIENT_NODE_BYTES_PER_APP, CONNECTIONS_PER_APP, ConnId, HANDLE_TABLE, MAX_ADD, MountId,
    Namespace, NsError, SCOPE_HANDLES, SCOPE_HANDLES_PER_APP, VIEW_SIZE_MAX,
};

use super::handler::{
    CLIENT, Fixture, NSD, Rng, bind_msg, derive_msg, fixture, open_msg, scope_msg, stamp,
    unbind_msg,
};
use super::{c, m};

/// Init's pid (`NSD` is `nsd`'s own).
const INIT: u64 = NSD + 1;

fn no_memory() -> Status {
    from_error(Error::NoMemory)
}

/// `n` distinct add paths below `/a{i}`.
fn adds(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("/a{i}")).collect()
}

/// A derive on `conn` as `pid` with `add` paths: its status, and the view's connection if it
/// was made. A refusal must close every handle the derive brought.
fn derive(
    f: &mut Fixture,
    conn: ConnId,
    pid: u64,
    keep: &[&str],
    add: &[&str],
) -> (Status, Option<ConnId>) {
    let handles = f.hs.take(2 + add.len());
    let (status, effects) = f.status_call(conn, &derive_msg(keep, add), pid, &handles);
    if status != OK {
        let mut closed: Vec<Handle> = effects
            .iter()
            .map(|e| match e {
                Effect::Close(h) => *h,
                other => panic!("a refused derive did {other:?}"),
            })
            .collect();
        closed.sort_by_key(|h| h.0);
        // The quota is the deposit's to close if the deposit was tried.
        let mut want = handles.clone();
        if f.deposits.quotas.last() == Some(&handles[1]) {
            want.remove(1);
        }
        assert_eq!(closed, want);
        return (status, None);
    }
    let view = effects.iter().find_map(|e| match e {
        Effect::Accept {
            conn, kind: None, ..
        } => Some(*conn),
        _ => None,
    });
    (status, view)
}

#[test]
fn the_pools_leave_nsd_room_in_its_handle_table() {
    // `nsd`'s own handles (debug_log, admin, port, the /boot mount, a message's 16 in flight,
    // a deposit's quota and memory object, own_pid's channel pair) fit in what is left.
    let own = 4 + 16 + 2 + 2;
    assert!(CLIENT_HANDLES + ADMIN_HANDLES + SCOPE_HANDLES + own < HANDLE_TABLE);
    assert_eq!(CLIENT_HANDLES, 3072);
    assert_eq!(HANDLE_TABLE, 4096);
}

#[test]
fn derive_adds_count_against_the_handle_caps() {
    let mut f = fixture();
    let (plain, admin) = (f.plain, f.admin);
    let add_paths = adds(MAX_ADD);
    let add: Vec<&str> = add_paths.iter().map(String::as_str).collect();
    let per_view = 1 + MAX_ADD;
    let mut views = Vec::new();
    let mut refused = 0;
    // Eight apps (each pid alone in its own), each trying 64 views of 14 adds: 15 handles a
    // view.
    for pid in 100..108 {
        let mut made = 0;
        for _ in 0..CONNECTIONS_PER_APP {
            let (status, view) = derive(&mut f, plain, pid, &["/svc"], &add);
            match view {
                Some(view) => {
                    views.push(view);
                    made += 1;
                }
                None => {
                    assert_eq!(status, no_memory(), "pid {pid}");
                    refused += 1;
                }
            }
            let usage = f.st.usage();
            assert!(usage.client_handles <= CLIENT_HANDLES, "{usage:?}");
        }
        assert!(
            made * per_view <= CLIENT_HANDLES_PER_APP,
            "pid {pid}: {made} views"
        );
    }
    assert!(refused > 0);
    let usage = f.st.usage();
    assert_eq!(usage.client_handles, views.len() * per_view);
    assert!(usage.client_handles + usage.admin_handles + usage.scope_handles + 24 < HANDLE_TABLE);
    // The client pool is (nearly) full: one more such derive, from anyone, is refused.
    let (status, _) = derive(&mut f, plain, 999, &["/svc"], &add);
    assert_eq!(status, no_memory());

    // Init's admin connection still binds and opens.
    let node = f.hs.take(1);
    let (status, _) = f.status_call(f.admin, &bind_msg("/svc/late"), INIT, &node);
    assert_eq!(status, OK);
    f.open_dir(f.admin, "/svc", INIT);
    let end = f.hs.take(1)[0];
    let effects = f.send(f.admin, &open_msg(0, "/boot/hello", None), INIT, &[end]);
    assert!(
        matches!(effects.as_slice(), [Effect::Forward { mount, .. }] if *mount == f.boot),
        "{effects:?}"
    );
    // And a derive through it (a spawner's) still works.
    let (status, _) = derive(&mut f, admin, INIT, &["/svc"], &["/x"]);
    assert_eq!(status, OK);

    // Closing the views gives everything back: their connections and their adds.
    for view in views {
        let effects = f.st.conn_closed(view);
        let unmounts = effects
            .iter()
            .filter(|e| matches!(e, Effect::Unmount(_)))
            .count();
        assert_eq!(unmounts, MAX_ADD);
    }
    assert_eq!(f.st.usage().client_handles, 0);
}

/// Hardening §4.6: two processes of one app share its allowances. Alternating, they make the
/// app's 64 views and no more; with 14 adds a view, they share its 512 client handles; another
/// app is not affected.
#[test]
fn views_and_handles_are_counted_per_app() {
    const APP: u64 = 7;
    let (a, b) = (100, 101);
    let mut f = fixture();
    f.apps.insert(a, APP);
    f.apps.insert(b, APP);
    let plain = f.plain;
    // Views: 64 for the app, whichever process asks.
    let mut views = Vec::new();
    for i in 0..CONNECTIONS_PER_APP {
        let pid = if i % 2 == 0 { a } else { b };
        let (status, view) = derive(&mut f, plain, pid, &["/svc"], &[]);
        assert_eq!(status, OK, "view {i}");
        views.push(view.expect("a view"));
    }
    for pid in [a, b] {
        assert_eq!(derive(&mut f, plain, pid, &["/svc"], &[]).0, no_memory());
    }
    assert_eq!(derive(&mut f, plain, 102, &["/svc"], &[]).0, OK);
    for view in views.drain(..) {
        f.st.conn_closed(view);
    }
    // Handles: 15 a view, so 34 views (510 handles) and then no room for a 35th.
    let add_paths = adds(MAX_ADD);
    let add: Vec<&str> = add_paths.iter().map(String::as_str).collect();
    let per_view = 1 + MAX_ADD;
    let fit = CLIENT_HANDLES_PER_APP / per_view;
    for i in 0..fit {
        let pid = if i % 2 == 0 { a } else { b };
        let (status, view) = derive(&mut f, plain, pid, &["/svc"], &add);
        assert_eq!(status, OK, "view {i}");
        views.push(view.expect("a view"));
    }
    for pid in [a, b] {
        assert_eq!(derive(&mut f, plain, pid, &["/svc"], &add).0, no_memory());
    }
    assert_eq!(derive(&mut f, plain, 102, &["/svc"], &add).0, OK);
    // Closing one view of either process makes room for the other's.
    f.st.conn_closed(views[0]);
    assert_eq!(derive(&mut f, plain, b, &["/svc"], &add).0, OK);
}

#[test]
fn an_add_mount_that_dies_gives_its_handle_back() {
    let mut f = fixture();
    let handles = f.hs.take(3);
    let (status, effects) = f.status_call(f.plain, &derive_msg(&[], &["/x"]), CLIENT, &handles);
    assert_eq!(status, OK);
    let [
        Effect::Mount { mount, .. },
        Effect::Accept { conn: view, .. },
    ] = effects.as_slice()
    else {
        panic!("{effects:?}")
    };
    let (mount, view) = (*mount, *view);
    assert_eq!(f.st.usage().client_handles, 2);
    assert_eq!(f.st.mount_closed(mount), [Effect::Unmount(mount)]);
    assert_eq!(f.st.usage().client_handles, 1);
    // The view goes without that mount (it is dead), and nothing is given back twice.
    let effects = f.st.conn_closed(view);
    assert!(!effects.contains(&Effect::Unmount(mount)), "{effects:?}");
    assert_eq!(f.st.usage().client_handles, 0);
}

#[test]
fn scope_holders_have_a_pool_of_their_own() {
    let mut f = fixture();
    // Clients fill the client pool with directory connections.
    let mut pid = 1000;
    let mut opened = 0;
    while opened < CLIENT_HANDLES {
        for _ in 0..CONNECTIONS_PER_APP.min(CLIENT_HANDLES - opened) {
            f.open_dir(f.plain, "", pid);
            opened += 1;
        }
        pid += 1;
    }
    assert_eq!(f.st.usage().client_handles, CLIENT_HANDLES);
    let end = f.hs.take(1)[0];
    let effects = f.send(f.plain, &open_msg(0, "", None), pid, &[end]);
    assert_eq!(
        effects,
        [Effect::OnOpen {
            end,
            status: no_memory(),
            kind: 0
        }]
    );
    // A scope holder still gets a scope connection, binds through it, and opens.
    let end = f.hs.take(1);
    let (status, effects) = f.status_call(f.admin, &scope_msg("/svc"), INIT, &end);
    assert_eq!(status, OK);
    let [Effect::Accept { conn: scope, .. }] = effects.as_slice() else {
        panic!("{effects:?}")
    };
    let scope = *scope;
    assert!(f.st.privileged(scope));
    let node = f.hs.take(1);
    let (status, _) = f.status_call(scope, &bind_msg("/svc/s"), INIT, &node);
    assert_eq!(status, OK);
    f.open_dir(scope, "/svc", INIT);

    // Init's own pool (what it asks for on the admin connection) is bounded too: binds fill
    // it, an unbind makes room.
    let used = f.st.usage().admin_handles;
    let mut bound = 0;
    loop {
        let node = f.hs.take(1);
        let path = format!("/svc/b{bound}");
        let (status, effects) = f.status_call(f.admin, &bind_msg(&path), INIT, &node);
        if status != OK {
            assert_eq!(status, no_memory());
            assert_eq!(effects, [Effect::Close(node[0])]);
            break;
        }
        bound += 1;
        assert!(bound <= ADMIN_HANDLES);
    }
    assert_eq!(used + bound, ADMIN_HANDLES);
    let (status, _) = f.status_call(f.admin, &unbind_msg("/svc/b0"), INIT, &[]);
    assert_eq!(status, OK);
    let node = f.hs.take(1);
    let (status, _) = f.status_call(f.admin, &bind_msg("/svc/b0"), INIT, &node);
    assert_eq!(status, OK);
    // The pool is full, but a rebind in place (a restarted service) trades one handle for
    // another.
    let node = f.hs.take(1);
    let (status, effects) = f.status_call(f.admin, &bind_msg("/svc/b0"), INIT, &node);
    assert_eq!(status, OK, "{effects:?}");
    assert!(matches!(
        effects.as_slice(),
        [Effect::Mount { .. }, Effect::Unmount(_)]
    ));
    assert_eq!(f.st.usage().admin_handles, ADMIN_HANDLES);
    let node = f.hs.take(1);
    let (status, _) = f.status_call(f.admin, &bind_msg("/svc/new"), INIT, &node);
    assert_eq!(status, no_memory());
}

#[test]
fn an_open_forwarded_through_a_scope_connection_is_the_clients() {
    let mut f = fixture();
    let before = f.st.usage();
    // Stamped with nsd's own pid: forwarded through a mount, for pid 33. Its connection is
    // app 33's, from the client pool, even on a connection with a scope.
    let end = f.hs.take(1)[0];
    let effects = f.send(f.admin, &open_msg(0, "/svc", Some(stamp(33))), NSD, &[end]);
    assert!(
        matches!(effects.as_slice(), [Effect::Accept { kind: Some(k), .. }] if *k == kind::DIR),
        "{effects:?}"
    );
    let after = f.st.usage();
    assert_eq!(after.client_handles, before.client_handles + 1);
    assert_eq!(after.scope_handles, before.scope_handles);
    assert_eq!(after.admin_handles, before.admin_handles);
}

/// A path of `n` components `a` below `/{top}`.
fn deep(top: &str, n: usize) -> String {
    let mut p = format!("/{top}");
    for _ in 1..n {
        p.push_str("/a");
    }
    p
}

#[test]
fn a_views_size_is_capped() {
    let (mut ns, sys) = Namespace::new();
    // 14 adds 40 components deep: about 90 KiB of nodes.
    let paths: Vec<String> = (0..MAX_ADD).map(|i| deep(&format!("b{i}"), 40)).collect();
    let add: Vec<(&str, _)> = paths
        .iter()
        .enumerate()
        .map(|(i, p)| (p.as_str(), m(i as u64 + 1)))
        .collect();
    let nodes = ns.node_count();
    assert_eq!(ns.derive(sys, &[], &add), Err(NsError::NoMemory));
    assert_eq!(ns.node_count(), nodes, "a refused derive creates nothing");
    assert_eq!(NsError::NoMemory.status(), no_memory());
    // A view just under the cap is made, and its size is what the cap measured.
    let p = deep("a", 400);
    let view = ns.derive(sys, &[], &[(&p, m(99))]).unwrap();
    assert!(ns.view_size(view) <= VIEW_SIZE_MAX);
    assert!(ns.view_size(view) > VIEW_SIZE_MAX - 1024);
    let p = deep("a", 410);
    assert_eq!(ns.derive(sys, &[], &[(&p, m(98))]), Err(NsError::NoMemory));

    // Through `nsd`: refused with NoMemory, every handle closed, no deposit tried.
    let mut f = fixture();
    let plain = f.plain;
    let add: Vec<&str> = paths.iter().map(String::as_str).collect();
    let (status, view) = derive(&mut f, plain, CLIENT, &[], &add);
    assert_eq!((status, view), (no_memory(), None));
    assert!(f.deposits.quotas.is_empty());
    assert_eq!(f.st.usage().client_handles, 0);
    // An ordinary derive passes.
    let (status, _) = derive(&mut f, plain, CLIENT, &["/svc"], &["/x", "/y/z"]);
    assert_eq!(status, OK);
}

#[test]
fn derived_view_bytes_are_budgeted() {
    let mut f = fixture();
    let (plain, admin) = (f.plain, f.admin);
    let p = deep("a", 400);
    let mut views = Vec::new();
    let mut pid = 200;
    loop {
        let (status, view) = derive(&mut f, plain, pid, &[], &[&p]);
        let Some(view) = view else {
            assert_eq!(status, no_memory());
            break;
        };
        views.push(view);
        // 16 views of about 63 KiB: within an app's 2 MiB.
        if views.len() % 16 == 0 {
            pid += 1;
        }
        assert!(f.st.usage().client_bytes <= CLIENT_NODE_BYTES);
    }
    let usage = f.st.usage();
    let size = usage.client_bytes / views.len();
    assert!(usage.client_bytes + size > CLIENT_NODE_BYTES, "{usage:?}");
    // A spawner's derive through its scope connection still works.
    let (status, _) = derive(&mut f, admin, INIT, &[], &[&p]);
    assert_eq!(status, OK);
    // A view going gives its bytes back.
    let gone = views.pop().unwrap();
    let _ = f.st.conn_closed(gone);
    assert_eq!(f.st.usage().client_bytes, usage.client_bytes - size);
    let (status, _) = derive(&mut f, plain, pid + 1, &[], &[&p]);
    assert_eq!(status, OK);
    for view in views {
        let _ = f.st.conn_closed(view);
    }
    assert_eq!(f.st.usage().client_bytes, size);
}

#[test]
fn a_failed_call_sheds_only_a_client_that_is_gone() {
    let mut f = fixture();
    let end = f.hs.take(1);
    let (status, effects) = f.status_call(f.admin, &scope_msg("/svc"), INIT, &end);
    assert_eq!(status, OK);
    let [Effect::Accept { conn: scope, .. }] = effects.as_slice() else {
        panic!("{effects:?}")
    };
    let scope = *scope;
    let st: &State = &f.st;
    assert!(st.privileged(f.admin) && st.privileged(scope));
    assert!(!st.privileged(f.plain) && !st.privileged(ConnId::new(9999)));

    let gone = Error::PeerClosed;
    let full = Error::ShouldWait;
    let broke = Error::NoMemory;
    for conn in [f.admin, scope, f.plain] {
        // Gone is gone; a failed read or watch is `nsd`'s own trouble (a full handle table, its
        // job out of memory): the message stays queued and the connection is tried again.
        assert_eq!(st.on_failure(conn, Op::Read, gone), Next::Shed);
        assert_eq!(st.on_failure(conn, Op::Write, gone), Next::Shed);
        assert_eq!(st.on_failure(conn, Op::Watch, gone), Next::Shed);
        assert_eq!(st.on_failure(conn, Op::Read, full), Next::Carry);
        assert_eq!(st.on_failure(conn, Op::Read, broke), Next::Stall);
        assert_eq!(st.on_failure(conn, Op::Watch, broke), Next::Stall);
    }
    // A reply that cannot be written sheds a client (spec §7.4), never init's connection or
    // a scope holder's: the reply is lost and the connection kept.
    for e in [full, broke, Error::BadHandle] {
        assert_eq!(st.on_failure(f.plain, Op::Write, e), Next::Shed);
        assert_eq!(st.on_failure(f.admin, Op::Write, e), Next::Carry);
        assert_eq!(st.on_failure(scope, Op::Write, e), Next::Carry);
    }
    // A mount is dead only when its server is gone.
    assert_eq!(mount_failure(Op::Read, gone), Next::Shed);
    assert_eq!(mount_failure(Op::Watch, gone), Next::Shed);
    assert_eq!(mount_failure(Op::Read, full), Next::Carry);
    assert_eq!(mount_failure(Op::Read, broke), Next::Stall);
    assert_eq!(mount_failure(Op::Watch, broke), Next::Stall);
}

fn not_nsd(pid: u64) -> u64 {
    if pid == NSD { CLIENT } else { pid }
}

/// Seeded random requests that succeed and fail: after each, what the pools count is exactly
/// the connections and mounts `nsd` holds (all but the admin connection and the first `/boot`
/// mount); once everything is closed, nothing.
#[test]
fn the_pools_count_exactly_what_nsd_holds() {
    let mut f = fixture();
    let mut rng = Rng(0x5eed_ca95);
    let mut conns: Vec<ConnId> = std::vec![f.plain];
    let mut mounts: BTreeSet<MountId> = BTreeSet::new();
    let pids = [CLIENT, INIT, 30, 31, NSD];
    for step in 0..20_000 {
        let pid = pids[rng.below(pids.len())];
        let on = if rng.below(4) == 0 {
            f.admin
        } else {
            conns[rng.below(conns.len())]
        };
        let path = rng.path();
        let effects = match rng.below(9) {
            0 | 1 => {
                let obo = (pid == NSD).then(|| stamp(33));
                let end = f.hs.take(1);
                f.send(on, &open_msg(0, &path, obo), pid, &end)
            }
            2 => {
                let pid = not_nsd(pid);
                let n = rng.below(4);
                let add: Vec<String> = (0..n).map(|i| format!("/n{i}{}", rng.path())).collect();
                let add: Vec<&str> = add.iter().map(String::as_str).collect();
                let keep: Vec<&str> = if rng.below(2) == 0 {
                    std::vec!["/svc"]
                } else {
                    Vec::new()
                };
                let h = f.hs.take(2 + n);
                f.send(on, &derive_msg(&keep, &add), pid, &h)
            }
            // Only an `Open` is ever stamped with `nsd`'s own pid (forwarded through a mount).
            3 => {
                let h = f.hs.take(1);
                f.send(on, &bind_msg(&format!("/svc{path}")), not_nsd(pid), &h)
            }
            4 => f.send(on, &unbind_msg(&format!("/svc{path}")), not_nsd(pid), &[]),
            5 => {
                let h = f.hs.take(1);
                f.send(on, &scope_msg("/svc"), not_nsd(pid), &h)
            }
            6 | 7 if conns.len() > 1 => {
                let conn = conns.swap_remove(rng.below(conns.len()));
                f.st.conn_closed(conn)
            }
            _ => match mounts.iter().nth(rng.below(mounts.len().max(1))) {
                Some(&mount) => f.st.mount_closed(mount),
                None => Vec::new(),
            },
        };
        for e in &effects {
            match e {
                Effect::Accept { conn, .. } => conns.push(*conn),
                Effect::Mount { mount, .. } => assert!(mounts.insert(*mount)),
                Effect::Unmount(mount) => {
                    mounts.remove(mount);
                }
                _ => {}
            }
        }
        assert_eq!(
            f.st.namespace().audit_bytes(),
            f.st.namespace().all_bytes(),
            "step {step}"
        );
        let usage = f.st.usage();
        assert_eq!(
            usage.client_handles + usage.admin_handles + usage.scope_handles,
            conns.len() + mounts.len(),
            "step {step}: {effects:?}"
        );
    }
    for conn in conns {
        for e in f.st.conn_closed(conn) {
            if let Effect::Unmount(mount) = e {
                mounts.remove(&mount);
            }
        }
    }
    for mount in mounts {
        let _ = f.st.mount_closed(mount);
    }
    // Only the system view's nodes outlive it all (binds leave dead nodes behind).
    let usage = f.st.usage();
    assert_eq!(
        Usage {
            admin_bytes: 0,
            scope_bytes: 0,
            ..usage
        },
        Usage::default()
    );
}

/// The clients' account, as `nsd` uses it.
const CLIENTS: Account = Account::CLIENT;

/// The reviewer's pinning chain: derive a view from the last one, keeping everything it holds
/// and adding a deep path, then release the last one; `(keep, add)` for step `(k, m)`.
fn chain_step(k: usize, m: usize) -> (Vec<String>, String) {
    let mut keep: Vec<String> = (0..k).map(|j| format!("/c{j}")).collect();
    keep.extend((0..m).map(|i| format!("/c{k}/i{i}")));
    let mut add = format!("/c{k}/i{m}");
    for _ in 0..340 {
        add.push_str("/a");
    }
    (keep, add)
}

#[test]
fn a_chain_of_derives_cannot_pin_bytes_past_the_budget() {
    let (mut ns, sys) = Namespace::new();
    let (nodes, base) = (ns.node_count(), ns.bytes(CLIENTS));
    let mut prev = sys;
    let mut steps = 0;
    let mut refused = false;
    'chain: for k in 0..10 {
        for m_ in 0..50 {
            let (keep, add) = chain_step(k, m_);
            let keep: Vec<&str> = keep.iter().map(String::as_str).collect();
            let add = [(add.as_str(), m(steps as u64 + 1))];
            let budget = Budget {
                account: CLIENTS,
                app: 1,
                limit: CLIENT_NODE_BYTES,
                per_app: CLIENT_NODE_BYTES,
            };
            match ns.derive_for(prev, &keep, &add, budget) {
                Ok(view) => {
                    assert!(ns.bytes(CLIENTS) <= CLIENT_NODE_BYTES);
                    if prev != sys {
                        // Nothing is freed: the new view links all of it.
                        let _ = ns.release_view(prev);
                    }
                    prev = view;
                    steps += 1;
                }
                Err(e) => {
                    assert_eq!(e, NsError::NoMemory);
                    refused = true;
                    break 'chain;
                }
            }
        }
    }
    assert!(refused, "the chain ran {steps} steps unrefused");
    // The budget is (nearly) full of bytes that one live view pins.
    assert!(ns.bytes(CLIENTS) + VIEW_SIZE_MAX > CLIENT_NODE_BYTES);
    assert_eq!(ns.audit_bytes(), ns.all_bytes());
    // Released, it all comes back.
    let _ = ns.release_view(prev);
    assert_eq!((ns.node_count(), ns.bytes(CLIENTS)), (nodes, base));
    assert_eq!(ns.audit_bytes(), ns.all_bytes());
}

#[test]
fn a_chain_of_derives_through_nsd_is_refused_at_the_budget() {
    let mut f = fixture();
    let plain = f.plain;
    let mut prev = plain;
    let mut steps = 0;
    let mut refused = false;
    'chain: for k in 0..10 {
        for m_ in 0..50 {
            let (keep, add) = chain_step(k, m_);
            let keep: Vec<&str> = keep.iter().map(String::as_str).collect();
            let (status, view) = derive(&mut f, prev, CLIENT, &keep, &[&add]);
            let Some(view) = view else {
                assert_eq!(status, no_memory());
                refused = true;
                break 'chain;
            };
            if prev != plain {
                let _ = f.st.conn_closed(prev);
            }
            prev = view;
            steps += 1;
            assert!(f.st.usage().client_bytes <= CLIENT_NODE_BYTES_PER_APP);
        }
    }
    assert!(refused, "the chain ran {steps} steps unrefused");
    // One app: refused at its own share of the budget.
    assert!(f.st.usage().client_bytes + VIEW_SIZE_MAX > CLIENT_NODE_BYTES_PER_APP);
    // Closing the last view frees every node, mount and byte of the chain.
    let effects = f.st.conn_closed(prev);
    let unmounts = effects
        .iter()
        .filter(|e| matches!(e, Effect::Unmount(_)))
        .count();
    assert_eq!(unmounts, steps);
    let usage = f.st.usage();
    assert_eq!((usage.client_bytes, usage.client_handles), (0, 0));
}

#[test]
fn binds_are_charged_and_refused_at_their_budget() {
    let (mut ns, sys) = Namespace::new();
    let account = Account::SCOPE;
    let limit = 64 << 10;
    let budget = Budget {
        account,
        app: 1,
        limit,
        per_app: limit,
    };
    let nodes = ns.node_count();
    let mut bound = 0;
    loop {
        let path = deep(&format!("svc/b{bound}"), 40);
        let before = ns.node_count();
        match ns.bind_for(sys, "/", c(1), &path, m(bound + 1), budget) {
            Ok(None) => bound += 1,
            other => {
                assert_eq!(other, Err(NsError::NoMemory));
                // A refused bind made nothing.
                assert_eq!(ns.node_count(), before);
                break;
            }
        }
        assert!(ns.bytes(account) <= limit);
    }
    assert!(bound > 0);
    assert!(nodes < ns.node_count());
    let held = ns.node_count();
    // A rebind in place makes nothing, so it works at the budget.
    let path = deep("svc/b0", 40);
    assert_eq!(
        ns.bind_for(sys, "/", c(1), &path, m(999), budget),
        Ok(Some(m(1)))
    );
    assert_eq!(ns.node_count(), held);
    assert_eq!(ns.audit_bytes(), ns.all_bytes());
}

#[test]
fn a_scope_holder_is_capped_and_init_keeps_room() {
    let mut f = fixture();
    // Init gives four holders /svc scopes.
    let mut scopes = Vec::new();
    for _ in 0..4 {
        let end = f.hs.take(1);
        let (status, effects) = f.status_call(f.admin, &scope_msg("/svc"), INIT, &end);
        assert_eq!(status, OK);
        let [Effect::Accept { conn, .. }] = effects.as_slice() else {
            panic!("{effects:?}")
        };
        scopes.push(*conn);
    }
    // Each holder binds until refused: at its own cap, or once the pool is full.
    let mut made = Vec::new();
    for (i, &scope) in scopes.iter().enumerate() {
        let pid = 50 + i as u64;
        let mut bound = 0;
        loop {
            let node = f.hs.take(1);
            let path = format!("/svc/h{i}/b{bound}");
            let (status, effects) = f.status_call(scope, &bind_msg(&path), pid, &node);
            if status != OK {
                assert_eq!(status, no_memory());
                assert_eq!(effects, [Effect::Close(node[0])]);
                break;
            }
            bound += 1;
        }
        made.push(bound);
    }
    assert_eq!(made[0], SCOPE_HANDLES_PER_APP, "{made:?}");
    assert_eq!(f.st.usage().scope_handles, SCOPE_HANDLES);
    assert!(made[3] < SCOPE_HANDLES_PER_APP, "{made:?}");
    // Init still binds, gives out scopes, opens and derives on the admin connection.
    let node = f.hs.take(1);
    let (status, _) = f.status_call(f.admin, &bind_msg("/svc/init"), INIT, &node);
    assert_eq!(status, OK);
    let end = f.hs.take(1);
    let (status, _) = f.status_call(f.admin, &scope_msg("/dev"), INIT, &end);
    assert_eq!(status, OK);
    f.open_dir(f.admin, "/svc", INIT);
    let admin = f.admin;
    let (status, _) = derive(&mut f, admin, INIT, &["/svc"], &["/x"]);
    assert_eq!(status, OK);
}

/// The re-review's cross-process rebind: init gives a `/svc/x` scope that two pids share. X
/// binds fresh paths, paid by X; Y, at its own cap, rebinds them in place. Y is refused and
/// the old mounts stay X's, so every mount `nsd` holds but `/boot` is paid for.
#[test]
fn a_rebind_by_another_app_at_its_cap_is_refused() {
    let mut f = fixture();
    let (x, y) = (50, 51);
    let end = f.hs.take(1);
    let (status, effects) = f.status_call(f.admin, &scope_msg("/svc/x"), INIT, &end);
    assert_eq!(status, OK);
    let [Effect::Accept { conn: scope, .. }] = effects.as_slice() else {
        panic!("{effects:?}")
    };
    let scope = *scope;
    let mut mounts = BTreeSet::new();
    let mut bind = |f: &mut Fixture, path: &str, pid: u64| {
        let node = f.hs.take(1);
        let (status, effects) = f.status_call(scope, &bind_msg(path), pid, &node);
        for e in &effects {
            match e {
                Effect::Mount { mount, .. } => assert!(mounts.insert(*mount)),
                Effect::Unmount(mount) => assert!(mounts.remove(mount)),
                Effect::Close(h) => assert_eq!(*h, node[0], "{effects:?}"),
                other => panic!("{other:?}"),
            }
        }
        (status, mounts.len())
    };
    // Y fills its cap.
    let mut n = 0;
    while bind(&mut f, &format!("/svc/x/y{n}"), y).0 == OK {
        n += 1;
    }
    assert_eq!(n, SCOPE_HANDLES_PER_APP);
    let mut fresh = 0;
    for _ in 0..200 {
        let mut bound = Vec::new();
        let mut held;
        loop {
            let path = format!("/svc/x/p{fresh}");
            let (status, count) = bind(&mut f, &path, x);
            held = count;
            if status != OK {
                break;
            }
            fresh += 1;
            bound.push(path);
        }
        for path in &bound {
            let (status, count) = bind(&mut f, path, y);
            assert_eq!(status, no_memory());
            held = count;
        }
        // Paid: the plain and scope connections, and every mount but `/boot`.
        let usage = f.st.usage();
        let paid = usage.client_handles + usage.admin_handles + usage.scope_handles;
        assert_eq!(paid, 2 + held);
        assert_eq!(f.st.namespace().mount_count(), held + 1);
        if bound.is_empty() {
            break;
        }
    }
    assert_eq!(fresh, SCOPE_HANDLES_PER_APP, "X's own cap");
    // X, at its cap, may still rebind its own mount in place: one handle for another.
    let (status, _) = bind(&mut f, "/svc/x/p0", x);
    assert_eq!(status, OK);
}

#[test]
fn one_client_app_is_capped_at_its_share_of_the_bytes() {
    let mut f = fixture();
    let plain = f.plain;
    let p = deep("a", 400);
    let mut views = 0;
    loop {
        let (status, view) = derive(&mut f, plain, CLIENT, &[], &[&p]);
        if view.is_none() {
            assert_eq!(status, no_memory());
            break;
        }
        views += 1;
        assert!(
            views < CONNECTIONS_PER_APP,
            "refused by its byte share, not its view cap"
        );
    }
    let usage = f.st.usage();
    assert!(usage.client_bytes <= CLIENT_NODE_BYTES_PER_APP);
    assert!(usage.client_bytes + VIEW_SIZE_MAX > CLIENT_NODE_BYTES_PER_APP);
    // Another app still derives.
    let (status, _) = derive(&mut f, plain, CLIENT + 1, &[], &[&p]);
    assert_eq!(status, OK);
}
