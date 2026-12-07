//! `ma`'s request handler (spec §10.4, §11; pre-flight ruling F35): the directory protocol
//! over the [`Namespace`], as a state machine. [`State::handle`] takes one message from one
//! connection and answers with [`Effect`]s, which `ma` maps to system calls in order; it
//! makes no system call itself, except a deposit's, through [`Deposits`].
//!
//! - **Connections** are keyed by [`ConnId`]s the state hands out. Each is `{ view, node,
//!   scope, client pid }`: a view root or a directory below one, and a bind scope only on the
//!   admin connection and those made by `BindScope`.
//! - **Trust:** every message is decoded by `sumi-proto` and every path checked by the tree;
//!   any decode error is `BAD_MESSAGE`, a wrong handle count included. An `Open` is answered
//!   on its server end (`OnOpen`, closed on failure), or with nothing if it brought none;
//!   everything else gets a status reply on its connection. Every handle a message carries
//!   ends in exactly one effect that disposes of it.
//! - **Who:** a message's client is its stamp, except that an `Open` stamped with `ma`'s own
//!   pid (forwarded to itself through a mount) is its `on_behalf_of`'s.
//! - **Caps** (spec §11.5): per client pid, [`CONNECTIONS_PER_PID`] directory connections
//!   (`Open`, `BindScope`) and as many derived views; [`MAX_CLIENT_CONNECTIONS`] client
//!   connections in all. Beyond them, `NoMemory`. The bootstrap admin connection counts for
//!   none.
//! - **Views** live while any of their connections does; a derived view holds a deposit from
//!   the requester's quota, `max(1, ceil(view_size / 4096))` pages, freed with it.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use sumi_abi::{Error, Handle, Stamp};
use sumi_proto::dir::{self, Bind, BindScope, Derive, Entry, Open, ReadDir, ReadDirReply, Unbind};
use sumi_proto::header::{HEADER_LEN, Header, set_txid};
use sumi_proto::{BAD_MESSAGE, OK, Status, UNSUPPORTED, from_error, kind, path};

use crate::{
    CONNECTIONS_PER_PID, ConnId, MAX_CLIENT_CONNECTIONS, MountId, Namespace, NodeId, PerPid,
    Resolved, ViewId, within,
};

const PAGE: usize = 4096;

/// A deposit `ma` holds for a derived view (an id its [`Deposits`] picks).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DepositId(u64);

impl DepositId {
    pub const fn new(raw: u64) -> DepositId {
        DepositId(raw)
    }

    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Takes deposits (spec §7.2): `ma` creates charged memory, maps it and closes the handles.
pub trait Deposits {
    /// Takes `pages` pages from `quota`, which it closes whatever happens. The status on
    /// failure (`NoMemory` for a quota too small).
    fn take(&mut self, quota: Handle, pages: u64) -> Result<DepositId, Status>;
}

/// What `ma` does, in order, for a message (see each variant).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Writes `bytes` (a whole message) on connection `conn`. If the write fails (the
    /// client's queue is full, or its job cannot pay), `ma` closes the connection and reports
    /// it with [`State::conn_closed`].
    Send { conn: ConnId, bytes: Vec<u8> },
    /// Writes `OnOpen { status, kind }` on the server end `end`, then closes it if `status`
    /// is not OK (an open's failure; `end` is the client's, so `ma` keeps nothing).
    OnOpen {
        end: Handle,
        status: Status,
        kind: u32,
    },
    /// Serves `end` as connection `conn` from now on: watches it on the port. With a `kind`
    /// (an `Open`), writes `OnOpen { OK, kind }` on it first; if that write fails, `ma` closes
    /// it and reports [`State::conn_closed`].
    Accept {
        conn: ConnId,
        end: Handle,
        kind: Option<u32>,
    },
    /// Writes `bytes` (an `Open`) with `end` on the channel of `mount`; if that fails, writes
    /// `OnOpen { UNAVAILABLE }` on `end` and closes it.
    Forward {
        mount: MountId,
        bytes: Vec<u8>,
        end: Handle,
    },
    /// Holds the node connection `node` as `mount` and watches it.
    Mount { mount: MountId, node: Handle },
    /// Closes the channel of `mount` and stops watching it.
    Unmount(MountId),
    /// Closes a handle a message brought that nothing keeps.
    Close(Handle),
    /// Frees a deposit (its view is gone).
    FreeDeposit(DepositId),
}

/// What a connection counts against.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Counted {
    /// Nothing: the bootstrap admin connection.
    Nothing,
    /// The total and its pid's directory connections (`Open`, `BindScope`).
    Dir,
    /// The total only: the connection a derive made (its view counts against its pid's views
    /// for as long as the view lives).
    Total,
}

/// The per-pid cap a new client connection must fit in, besides the total.
#[derive(Clone, Copy)]
enum Cap {
    Dirs,
    Views,
}

#[derive(Clone)]
struct Conn {
    view: ViewId,
    node: NodeId,
    /// The bind scope (components joined by `/`, no leading slash; empty for `/`).
    scope: Option<String>,
    /// The client pid it counts for.
    pid: u64,
    counted: Counted,
}

/// A derived view's bookkeeping.
struct ViewInfo {
    /// Its live connections.
    conns: usize,
    deposit: DepositId,
    /// The client pid it counts for.
    pid: u64,
}

/// The namespace service's state (see the module docs).
pub struct State {
    ns: Namespace,
    system: ViewId,
    own_pid: u64,
    conns: BTreeMap<ConnId, Conn>,
    views: BTreeMap<ViewId, ViewInfo>,
    dirs: PerPid,
    derived: PerPid,
    /// Client connections (every connection but the admin one).
    clients: usize,
    next_conn: u64,
    next_mount: u64,
}

/// Effects being collected for one message.
struct Out(Vec<Effect>);

impl Out {
    fn close(&mut self, handles: &[Handle]) {
        self.0.extend(handles.iter().map(|&h| Effect::Close(h)));
    }

    /// A bare status reply to the request with `header` on `conn`.
    fn status(&mut self, conn: ConnId, header: &Header, status: Status) {
        self.0.push(Effect::Send {
            conn,
            bytes: status_reply(header, status),
        });
    }

    /// `OnOpen { status }` (a failure) on `end`.
    fn refuse(&mut self, end: Handle, status: Status) {
        self.0.push(Effect::OnOpen {
            end,
            status,
            kind: 0,
        });
    }
}

/// The bytes of a bare status reply to the request with `header`.
fn status_reply(header: &Header, status: Status) -> Vec<u8> {
    let mut bytes = vec![0u8; HEADER_LEN];
    // A header always fits its own length.
    let _ = header.reply(status).encode(&mut bytes);
    bytes
}

fn no_memory() -> Status {
    from_error(Error::NoMemory)
}

impl State {
    /// A state with the system view and no connections; `own_pid` is `ma`'s.
    pub fn new(own_pid: u64) -> State {
        let (ns, system) = Namespace::new();
        State {
            ns,
            system,
            own_pid,
            conns: BTreeMap::new(),
            views: BTreeMap::new(),
            dirs: PerPid::new(CONNECTIONS_PER_PID),
            derived: PerPid::new(CONNECTIONS_PER_PID),
            clients: 0,
            next_conn: 1,
            next_mount: 1,
        }
    }

    /// The tree (for inspection).
    pub fn namespace(&self) -> &Namespace {
        &self.ns
    }

    fn conn_id(&mut self) -> ConnId {
        let id = ConnId::new(self.next_conn);
        self.next_conn += 1;
        id
    }

    fn mount_id(&mut self) -> MountId {
        let id = MountId::new(self.next_mount);
        self.next_mount += 1;
        id
    }

    /// The bootstrap admin connection (spec §11.5): the system view's root with scope `/`,
    /// counted against no cap. `ma` serves its handle under the returned id.
    pub fn admin(&mut self) -> ConnId {
        let id = self.conn_id();
        let root = self
            .ns
            .root(self.system)
            .expect("the system view always exists");
        self.conns.insert(
            id,
            Conn {
                view: self.system,
                node: root,
                scope: Some(String::new()),
                pid: 0,
                counted: Counted::Nothing,
            },
        );
        id
    }

    /// Mounts the node connection `node` (init's ramdisk server) at `/boot`, owned by `owner`.
    pub fn mount_boot(&mut self, owner: ConnId, node: Handle) -> Vec<Effect> {
        let mount = self.mount_id();
        match self.ns.bind(self.system, "/", owner, "/boot", mount) {
            Ok(_) => vec![Effect::Mount { mount, node }],
            Err(_) => vec![Effect::Close(node)],
        }
    }

    /// The client a message with `stamp` is from, given the `on_behalf_of` it carried.
    fn client(&self, stamp: &Stamp, on_behalf_of: Option<Stamp>) -> Stamp {
        match on_behalf_of {
            Some(obo) if stamp.pid == self.own_pid => obo,
            _ => *stamp,
        }
    }

    /// Handles one message `msg` with `handles` that arrived on `conn` with `stamp`; the
    /// effects to apply, in order. Never panics, whatever the bytes.
    pub fn handle(
        &mut self,
        conn: ConnId,
        msg: &[u8],
        stamp: &Stamp,
        handles: &[Handle],
        deposits: &mut impl Deposits,
    ) -> Vec<Effect> {
        let mut out = Out(Vec::new());
        let Some(c) = self.conns.get(&conn).cloned() else {
            out.close(handles);
            return out.0;
        };
        let header = match Header::decode(msg) {
            Ok(h) => h,
            Err(_) => {
                out.close(handles);
                out.status(conn, &Header::new(0), BAD_MESSAGE);
                return out.0;
            }
        };
        match header.ordinal {
            dir::OPEN => self.open(&c, msg, stamp, handles, &mut out),
            dir::READ_DIR => self.read_dir(conn, &c, &header, msg, handles, &mut out),
            dir::DERIVE => self.derive(conn, &c, &header, msg, stamp, handles, deposits, &mut out),
            dir::BIND => self.bind(conn, &c, &header, msg, handles, &mut out),
            dir::UNBIND => self.unbind(conn, &c, &header, msg, handles, &mut out),
            dir::BIND_SCOPE => self.bind_scope(conn, &c, &header, msg, stamp, handles, &mut out),
            _ => {
                out.close(handles);
                out.status(conn, &header, UNSUPPORTED);
            }
        }
        out.0
    }

    /// Whether `c`'s node is its view's root.
    fn at_root(&self, c: &Conn) -> bool {
        self.ns.root(c.view) == Some(c.node)
    }

    /// Room for one more client connection for `pid`: within the total and within `cap`
    /// (counted in both if so).
    fn admit(&mut self, pid: u64, cap: Cap) -> bool {
        if self.clients >= MAX_CLIENT_CONNECTIONS {
            return false;
        }
        let admitted = match cap {
            Cap::Dirs => self.dirs.try_add(pid),
            Cap::Views => self.derived.try_add(pid),
        };
        if admitted {
            self.clients += 1;
        }
        admitted
    }

    /// Takes a closed connection that counted as `counted` off the counts.
    fn unadmit(&mut self, pid: u64, counted: Counted) {
        match counted {
            Counted::Nothing => return,
            Counted::Dir => self.dirs.remove(pid),
            Counted::Total => {}
        }
        self.clients -= 1;
    }

    /// A new connection to `node` in `view` (already admitted).
    fn connect(
        &mut self,
        view: ViewId,
        node: NodeId,
        scope: Option<String>,
        pid: u64,
        counted: Counted,
    ) -> ConnId {
        let id = self.conn_id();
        self.conns.insert(
            id,
            Conn {
                view,
                node,
                scope,
                pid,
                counted,
            },
        );
        if let Some(info) = self.views.get_mut(&view) {
            info.conns += 1;
        }
        id
    }

    fn open(&mut self, c: &Conn, msg: &[u8], stamp: &Stamp, handles: &[Handle], out: &mut Out) {
        // Nothing to answer on without a server end.
        let Some((&end, extra)) = handles.split_first() else {
            return;
        };
        out.close(extra);
        let open = match Open::decode(msg) {
            Ok(open) if extra.is_empty() => open,
            _ => return out.refuse(end, BAD_MESSAGE),
        };
        let resolved = if self.at_root(c) {
            self.ns.resolve(c.view, open.path)
        } else {
            self.ns.resolve_from(c.node, open.path)
        };
        let client = self.client(stamp, open.on_behalf_of);
        match resolved {
            Ok(Resolved::Dir(node)) => {
                if !self.admit(client.pid, Cap::Dirs) {
                    return out.refuse(end, no_memory());
                }
                let conn = self.connect(c.view, node, None, client.pid, Counted::Dir);
                out.0.push(Effect::Accept {
                    conn,
                    end,
                    kind: Some(kind::DIR),
                });
            }
            Ok(Resolved::Mount { mount, rest }) => {
                let forward = Open {
                    flags: open.flags,
                    path: &rest,
                    on_behalf_of: Some(client),
                };
                // A header, the flags, a stamp of at most 85 bytes, and the path.
                let mut bytes = vec![0u8; 128 + rest.len()];
                match forward.encode(&mut bytes) {
                    Ok(n) => {
                        bytes.truncate(n);
                        out.0.push(Effect::Forward { mount, bytes, end });
                    }
                    Err(status) => out.refuse(end, status),
                }
            }
            Err(e) => out.refuse(end, e.status()),
        }
    }

    fn read_dir(
        &mut self,
        conn: ConnId,
        c: &Conn,
        header: &Header,
        msg: &[u8],
        handles: &[Handle],
        out: &mut Out,
    ) {
        let request = match ReadDir::decode(msg) {
            Ok(r) if handles.is_empty() => r,
            _ => {
                out.close(handles);
                return out.status(conn, header, BAD_MESSAGE);
            }
        };
        let (entries, next_cursor) = self.ns.read_dir(c.node, request.cursor, dir::READ_DIR_MAX);
        let reply = ReadDirReply {
            next_cursor,
            entries: entries
                .iter()
                .map(|(name, k)| Entry {
                    kind: k.wire(),
                    name,
                })
                .collect(),
        };
        // A header, the cursor and count, and at most READ_DIR_MAX bytes of entries.
        let mut bytes = vec![0u8; HEADER_LEN + 6 + dir::READ_DIR_MAX];
        match reply.encode(&mut bytes) {
            Ok(n) => {
                bytes.truncate(n);
                let _ = set_txid(&mut bytes, header.txid);
                out.0.push(Effect::Send { conn, bytes });
            }
            Err(status) => out.status(conn, header, status),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn derive(
        &mut self,
        conn: ConnId,
        c: &Conn,
        header: &Header,
        msg: &[u8],
        stamp: &Stamp,
        handles: &[Handle],
        deposits: &mut impl Deposits,
        out: &mut Out,
    ) {
        let request = match Derive::decode(msg) {
            Ok(d) if handles.len() == d.handles() => d,
            _ => {
                out.close(handles);
                return out.status(conn, header, BAD_MESSAGE);
            }
        };
        if !self.at_root(c) {
            out.close(handles);
            return out.status(conn, header, UNSUPPORTED);
        }
        let (end, quota, adds) = (handles[0], handles[1], &handles[2..]);
        let pid = self.client(stamp, None).pid;
        if !self.admit(pid, Cap::Views) {
            out.close(handles);
            return out.status(conn, header, no_memory());
        }
        let mounts: Vec<MountId> = adds.iter().map(|_| self.mount_id()).collect();
        let add: Vec<(&str, MountId)> = request
            .add
            .iter()
            .copied()
            .zip(mounts.iter().copied())
            .collect();
        let view = match self.ns.derive(c.view, &request.keep, &add) {
            Ok(view) => view,
            Err(e) => {
                self.derived.remove(pid);
                self.unadmit(pid, Counted::Total);
                out.close(handles);
                return out.status(conn, header, e.status());
            }
        };
        let pages = self.ns.view_size(view).div_ceil(PAGE).max(1) as u64;
        let deposit = match deposits.take(quota, pages) {
            Ok(d) => d,
            Err(status) => {
                // The view's only live mounts are the adds, not adopted yet: close their
                // handles instead.
                self.ns.release_view(view);
                self.derived.remove(pid);
                self.unadmit(pid, Counted::Total);
                out.close(&[end]);
                out.close(adds);
                return out.status(conn, header, status);
            }
        };
        for (&mount, &node) in mounts.iter().zip(adds) {
            out.0.push(Effect::Mount { mount, node });
        }
        self.views.insert(
            view,
            ViewInfo {
                conns: 0,
                deposit,
                pid,
            },
        );
        let root = self.ns.root(view).unwrap_or(c.node);
        let new = self.connect(view, root, None, pid, Counted::Total);
        out.0.push(Effect::Accept {
            conn: new,
            end,
            kind: None,
        });
        out.status(conn, header, OK);
    }

    fn bind(
        &mut self,
        conn: ConnId,
        c: &Conn,
        header: &Header,
        msg: &[u8],
        handles: &[Handle],
        out: &mut Out,
    ) {
        let request = match Bind::decode(msg) {
            Ok(b) if handles.len() == Bind::HANDLES => b,
            _ => {
                out.close(handles);
                return out.status(conn, header, BAD_MESSAGE);
            }
        };
        let node = handles[0];
        let Some(scope) = &c.scope else {
            out.close(handles);
            return out.status(conn, header, from_error(Error::AccessDenied));
        };
        let mount = self.mount_id();
        match self.ns.bind(c.view, scope, conn, request.path, mount) {
            Ok(old) => {
                out.0.push(Effect::Mount { mount, node });
                out.0.extend(old.map(Effect::Unmount));
                out.status(conn, header, OK);
            }
            Err(e) => {
                out.close(handles);
                out.status(conn, header, e.status());
            }
        }
    }

    fn unbind(
        &mut self,
        conn: ConnId,
        c: &Conn,
        header: &Header,
        msg: &[u8],
        handles: &[Handle],
        out: &mut Out,
    ) {
        let request = match Unbind::decode(msg) {
            Ok(u) if handles.len() == Unbind::HANDLES => u,
            _ => {
                out.close(handles);
                return out.status(conn, header, BAD_MESSAGE);
            }
        };
        let Some(scope) = &c.scope else {
            return out.status(conn, header, from_error(Error::AccessDenied));
        };
        match self.ns.unbind(c.view, scope, conn, request.path) {
            Ok(old) => {
                out.0.push(Effect::Unmount(old));
                out.status(conn, header, OK);
            }
            Err(e) => out.status(conn, header, e.status()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_scope(
        &mut self,
        conn: ConnId,
        c: &Conn,
        header: &Header,
        msg: &[u8],
        stamp: &Stamp,
        handles: &[Handle],
        out: &mut Out,
    ) {
        let request = match BindScope::decode(msg) {
            Ok(s) if handles.len() == BindScope::HANDLES => s,
            _ => {
                out.close(handles);
                return out.status(conn, header, BAD_MESSAGE);
            }
        };
        let end = handles[0];
        let refuse = |out: &mut Out, status| {
            out.close(&[end]);
            out.status(conn, header, status);
        };
        let Some(scope) = &c.scope else {
            return refuse(out, from_error(Error::AccessDenied));
        };
        let Ok(narrower) = path::check(request.scope, true) else {
            return refuse(out, sumi_proto::BAD_PATH);
        };
        let narrower = String::from(narrower.as_str());
        if !within(scope, &narrower) {
            return refuse(out, from_error(Error::AccessDenied));
        }
        let pid = self.client(stamp, None).pid;
        if !self.admit(pid, Cap::Dirs) {
            return refuse(out, no_memory());
        }
        let new = self.connect(c.view, c.node, Some(narrower), pid, Counted::Dir);
        out.0.push(Effect::Accept {
            conn: new,
            end,
            kind: None,
        });
        out.status(conn, header, OK);
    }

    /// Connection `conn` is gone (its client closed it, or `ma` shed it): its mounts die if it
    /// had a scope, and its view goes with its last connection (with the view's deposit and
    /// the mounts only it held).
    pub fn conn_closed(&mut self, conn: ConnId) -> Vec<Effect> {
        let mut out = Vec::new();
        let Some(c) = self.conns.remove(&conn) else {
            return out;
        };
        self.unadmit(c.pid, c.counted);
        if c.scope.is_some() {
            out.extend(self.ns.owner_closed(conn).into_iter().map(Effect::Unmount));
        }
        if let Some(info) = self.views.get_mut(&c.view) {
            info.conns -= 1;
            if info.conns == 0 {
                let (deposit, pid) = (info.deposit, info.pid);
                self.views.remove(&c.view);
                self.derived.remove(pid);
                out.extend(
                    self.ns
                        .release_view(c.view)
                        .into_iter()
                        .map(Effect::Unmount),
                );
                out.push(Effect::FreeDeposit(deposit));
            }
        }
        out
    }

    /// The server of `mount` closed its end: the mount is dead (opens through it answer
    /// `UNAVAILABLE` until a bind revives its node), and `ma` closes its channel. Nothing for
    /// a mount that is not live.
    pub fn mount_closed(&mut self, mount: MountId) -> Vec<Effect> {
        if !self.ns.is_mounted(mount) {
            return Vec::new();
        }
        self.ns.mount_dead(mount);
        vec![Effect::Unmount(mount)]
    }
}
