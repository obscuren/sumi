//! `nsd`'s request handler (spec §10.4, §11; pre-flight ruling F35): the directory protocol
//! over the [`Namespace`], as a state machine. [`State::handle`] takes one message from one
//! connection and answers with [`Effect`]s, which `nsd` maps to system calls in order; it
//! makes no system call itself, except a deposit's, through [`Deposits`].
//!
//! - **Connections** are keyed by [`ConnId`]s the state hands out. Each is `{ view, node,
//!   scope, client app }`: a view root or a directory below one, and a bind scope only on the
//!   admin connection and those made by `BindScope`.
//! - **Trust:** every message is decoded by `sumi-proto` and every path checked by the tree;
//!   any decode error is `BAD_MESSAGE`, a wrong handle count included. An `Open` is answered
//!   on its server end (`OnOpen`, closed on failure), or with nothing if it brought none;
//!   everything else gets a status reply on its connection. Every handle a message carries
//!   ends in exactly one effect that disposes of it.
//! - **Who:** a message's client is its stamp, except that an `Open` stamped with `nsd`'s own
//!   pid (forwarded to itself through a mount) is its `on_behalf_of`'s. What the client makes
//!   `nsd` keep counts for the client's app (hardening spec §4.6), so a program's processes and
//!   sub-jobs share one allowance; `nsd` recognises its own forwarded opens by pid.
//! - **Caps** (spec §11.5): per client app, [`CONNECTIONS_PER_APP`] directory connections
//!   (`Open`, `BindScope`) and as many derived views. Beyond them, `NoMemory`.
//! - **Handles** (review fix rounds 1 and 2): every handle `nsd` keeps for someone is paid
//!   from a pool, so that the handles it keeps never fill its table
//!   ([`OWN_HANDLES`](crate::OWN_HANDLES) has the arithmetic). That bounds live handles;
//!   since handle values are 64-bit (hardening spec §2), a slot the kernel retires when its
//!   generation runs out is a backstop of years, not a way to fill the table. A request on
//!   the admin connection is paid from [`ADMIN_HANDLES`], init's own; one on another
//!   connection with a bind scope from [`SCOPE_HANDLES`], at most
//!   [`SCOPE_HANDLES_PER_APP`] per app; any other from [`CLIENT_HANDLES`], at most
//!   [`CLIENT_HANDLES_PER_APP`] per app. A derived view costs its connection and its adds
//!   (`1 + adds`), a bind its mount (a rebind in place trades one for another). Only the
//!   admin connection and the `/boot` mount cost nothing. Beyond a pool, `NoMemory`.
//! - **Views** live while any of their connections does; a derived view holds a deposit from
//!   the requester's quota, `max(1, ceil(view_size / 4096))` pages, freed with it. Its size is
//!   at most [`VIEW_SIZE_MAX`](crate::VIEW_SIZE_MAX).
//! - **Heap** (review fix round 2): the nodes and views each pool's requests make are counted
//!   for its [`Account`] until they are freed (a node outlives its view while another view
//!   links it), at most [`CLIENT_NODE_BYTES`], [`ADMIN_NODE_BYTES`] or [`SCOPE_NODE_BYTES`]
//!   (ruled limits; spec §11.5 is silent); a derive or a bind past them is `NoMemory`.
//! - **Failures** of `nsd`'s own system calls on a connection: [`State::on_failure`] says what
//!   they mean. Only a client that is gone is shed, or one whose reply cannot be written
//!   (spec §7.4), and never init's or a scope holder's but for `PeerClosed`.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use sumi_abi::{Error, Handle, Stamp};
use sumi_proto::dir::{
    self, Bind, BindScope, Derive, Entry, Mkdir, Open, ReadDir, ReadDirReply, Unbind,
};
use sumi_proto::header::{HEADER_LEN, Header, set_txid};
use sumi_proto::{BAD_MESSAGE, BAD_PATH, EXISTS, OK, Status, UNSUPPORTED, from_error, kind, path};

use crate::{
    ADMIN_HANDLES, ADMIN_NODE_BYTES, Account, Budget, CLIENT_HANDLES, CLIENT_HANDLES_PER_APP,
    CLIENT_NODE_BYTES, CLIENT_NODE_BYTES_PER_APP, CONNECTIONS_PER_APP, ConnId, MountId, Namespace,
    NodeId, NsError, PerApp, Resolved, SCOPE_HANDLES, SCOPE_HANDLES_PER_APP, SCOPE_NODE_BYTES,
    ViewId, within,
};

const PAGE: usize = 4096;

/// A deposit `nsd` holds for a derived view (an id its [`Deposits`] picks).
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

/// Takes deposits (spec §7.2): `nsd` creates charged memory, maps it and closes the handles.
pub trait Deposits {
    /// Takes `pages` pages from `quota`, which it closes whatever happens. The status on
    /// failure (`NoMemory` for a quota too small).
    fn take(&mut self, quota: Handle, pages: u64) -> Result<DepositId, Status>;
}

/// What `nsd` does, in order, for a message (see each variant).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Writes `bytes` (a whole message) on connection `conn`. If the write fails (the
    /// client's queue is full, or its job cannot pay), `nsd` closes the connection and reports
    /// it with [`State::conn_closed`].
    Send { conn: ConnId, bytes: Vec<u8> },
    /// Writes `OnOpen { status, kind }` on the server end `end`, then closes it if `status`
    /// is not OK (an open's failure; `end` is the client's, so `nsd` keeps nothing).
    OnOpen {
        end: Handle,
        status: Status,
        kind: u32,
    },
    /// Serves `end` as connection `conn` from now on: watches it on the port. With a `kind`
    /// (an `Open`), writes `OnOpen { OK, kind }` on it first; if that write fails, `nsd` closes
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

/// The pool a handle `nsd` keeps is paid from (see the module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pool {
    /// `nsd`'s own: the admin connection and the `/boot` mount.
    Own,
    /// Init's, for what it asks for on the admin connection: [`ADMIN_HANDLES`].
    Admin,
    /// The other scope holders': [`SCOPE_HANDLES`], [`SCOPE_HANDLES_PER_APP`] per app.
    Scope,
    /// Clients': [`CLIENT_HANDLES`], [`CLIENT_HANDLES_PER_APP`] per app.
    Client,
}

impl Payer {
    /// What the nodes and views its requests make may take: its pool's account and limit,
    /// and, for a client, at most [`CLIENT_NODE_BYTES_PER_APP`] of it for its app.
    fn budget(self) -> Budget {
        let (account, limit, per_app) = match self.pool {
            Pool::Own => return Budget::unlimited(Account::OWN),
            Pool::Admin => (Account::ADMIN, ADMIN_NODE_BYTES, ADMIN_NODE_BYTES),
            Pool::Scope => (Account::SCOPE, SCOPE_NODE_BYTES, SCOPE_NODE_BYTES),
            Pool::Client => (
                Account::CLIENT,
                CLIENT_NODE_BYTES,
                CLIENT_NODE_BYTES_PER_APP,
            ),
        };
        Budget {
            account,
            app: self.app,
            limit,
            per_app,
        }
    }
}

/// Who pays for something `nsd` keeps: a pool, and the app it counts for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Payer {
    pool: Pool,
    app: u64,
}

const OWN: Payer = Payer {
    pool: Pool::Own,
    app: 0,
};

#[derive(Clone)]
struct Conn {
    view: ViewId,
    node: NodeId,
    /// The bind scope (components joined by `/`, no leading slash; empty for `/`).
    scope: Option<String>,
    /// Who pays for its handle.
    payer: Payer,
    /// Whether it counts against its app's directory connections (`Open`, `BindScope`; a
    /// derive's connection counts as its view instead).
    dir: bool,
}

/// A derived view's bookkeeping.
struct ViewInfo {
    /// Its live connections.
    conns: usize,
    deposit: DepositId,
    /// Who pays for it (counted against its app's views).
    payer: Payer,
}

/// What `nsd` holds, by pool: handles, and the live bytes of the nodes and views made (for
/// tests and logs).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub client_handles: usize,
    pub admin_handles: usize,
    pub scope_handles: usize,
    pub client_bytes: usize,
    pub admin_bytes: usize,
    pub scope_bytes: usize,
}

/// A system call `nsd` made on a connection or a mount channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    /// `channel_read`.
    Read,
    /// `channel_write` of a reply.
    Write,
    /// `wait_async` (watching it again).
    Watch,
}

/// What a failed [`Op`] means for the connection or mount (see [`State::on_failure`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Carry on as usual (for a write: the reply is lost; `nsd` logs it).
    Carry,
    /// `nsd`'s own trouble (a full handle table, its job out of memory): log it and keep the
    /// connection, its message still queued; watch it again only once `nsd` has let go of
    /// something, so that this is no busy loop.
    Stall,
    /// The other side is gone (or, for a client, cannot take its reply): close it.
    Shed,
}

/// What a failed `op` with `error` on a mount channel means: dead only when its server is
/// gone (`Shed`); a read that found nothing is `Carry`; anything else is `nsd`'s own trouble.
pub fn mount_failure(op: Op, error: Error) -> Next {
    match (op, error) {
        (_, Error::PeerClosed) => Next::Shed,
        (Op::Read, Error::ShouldWait) => Next::Carry,
        _ => Next::Stall,
    }
}

/// The namespace service's state (see the module docs).
pub struct State {
    ns: Namespace,
    system: ViewId,
    own_pid: u64,
    conns: BTreeMap<ConnId, Conn>,
    views: BTreeMap<ViewId, ViewInfo>,
    /// Who pays for each mount `nsd` holds (all but `/boot`).
    mounts: BTreeMap<MountId, Payer>,
    /// Directory connections per app.
    dirs: PerApp,
    /// Derived views per app.
    derived: PerApp,
    /// Client handles per app.
    held: PerApp,
    /// Scope-pool handles per app.
    scope_held: PerApp,
    /// The handle counts (the byte counts are the tree's).
    usage: Usage,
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
    /// A state with the system view and no connections; `own_pid` is `nsd`'s.
    pub fn new(own_pid: u64) -> State {
        let (ns, system) = Namespace::new();
        State {
            ns,
            system,
            own_pid,
            conns: BTreeMap::new(),
            views: BTreeMap::new(),
            mounts: BTreeMap::new(),
            dirs: PerApp::new(CONNECTIONS_PER_APP),
            derived: PerApp::new(CONNECTIONS_PER_APP),
            held: PerApp::new(CLIENT_HANDLES_PER_APP),
            scope_held: PerApp::new(SCOPE_HANDLES_PER_APP),
            usage: Usage::default(),
            next_conn: 1,
            next_mount: 1,
        }
    }

    /// The tree (for inspection).
    pub fn namespace(&self) -> &Namespace {
        &self.ns
    }

    /// What `nsd` holds for others, by pool.
    pub fn usage(&self) -> Usage {
        Usage {
            client_bytes: self.ns.bytes(Account::CLIENT),
            admin_bytes: self.ns.bytes(Account::ADMIN),
            scope_bytes: self.ns.bytes(Account::SCOPE),
            ..self.usage
        }
    }

    /// Whether `conn` is one `nsd` never sheds unless its client is gone: the admin connection
    /// and every connection with a bind scope.
    pub fn privileged(&self, conn: ConnId) -> bool {
        self.conns.get(&conn).is_some_and(|c| c.scope.is_some())
    }

    /// What a failed `op` with `error` on `conn` means (review fix round 1):
    /// - `PeerClosed`: the client is gone: `Shed`.
    /// - A read that found nothing (`ShouldWait`): `Carry`.
    /// - Any other failed read or watch is `nsd`'s own trouble (its buffers fit any message;
    ///   a full handle table or its job's memory fails a read, leaving the message queued):
    ///   `Stall`.
    /// - A reply that cannot be written (the client's queue is full, its job cannot pay):
    ///   `Shed` for a client (spec §7.4), `Carry` for a [privileged](State::privileged)
    ///   connection, whose reply is lost instead.
    pub fn on_failure(&self, conn: ConnId, op: Op, error: Error) -> Next {
        match (op, error) {
            (_, Error::PeerClosed) => Next::Shed,
            (Op::Read, Error::ShouldWait) => Next::Carry,
            (Op::Read | Op::Watch, _) => Next::Stall,
            (Op::Write, _) if self.privileged(conn) => Next::Carry,
            (Op::Write, _) => Next::Shed,
        }
    }

    /// Who pays for what a request on `c` stamped `stamp` (with the trusted client `client`)
    /// makes `nsd` keep: init's pool on the admin connection (the only one that is `nsd`'s
    /// own), the scope pool on another with a scope, unless the request came through a mount
    /// (stamped with `nsd`'s own pid), which is its client's.
    fn payer(&self, c: &Conn, stamp: &Stamp, client: &Stamp) -> Payer {
        let forwarded = stamp.pid == self.own_pid;
        let pool = match (c.payer.pool, &c.scope) {
            _ if forwarded => Pool::Client,
            (Pool::Own, Some(_)) => Pool::Admin,
            (_, Some(_)) => Pool::Scope,
            (_, None) => Pool::Client,
        };
        Payer {
            pool,
            app: client.app,
        }
    }

    /// Room for `n` more handles paid by `payer`: counted if so.
    fn take(&mut self, payer: Payer, n: usize) -> bool {
        match payer.pool {
            Pool::Own => true,
            Pool::Admin => {
                if self.usage.admin_handles + n > ADMIN_HANDLES {
                    return false;
                }
                self.usage.admin_handles += n;
                true
            }
            Pool::Scope => {
                if self.usage.scope_handles + n > SCOPE_HANDLES
                    || !self.scope_held.try_add_n(payer.app, n)
                {
                    return false;
                }
                self.usage.scope_handles += n;
                true
            }
            Pool::Client => {
                if self.usage.client_handles + n > CLIENT_HANDLES
                    || !self.held.try_add_n(payer.app, n)
                {
                    return false;
                }
                self.usage.client_handles += n;
                true
            }
        }
    }

    /// Gives back `n` handles [taken](State::take) for `payer`.
    fn give_back(&mut self, payer: Payer, n: usize) {
        let used = match payer.pool {
            Pool::Own => return,
            Pool::Admin => &mut self.usage.admin_handles,
            Pool::Scope => {
                self.scope_held.remove_n(payer.app, n);
                &mut self.usage.scope_handles
            }
            Pool::Client => {
                self.held.remove_n(payer.app, n);
                &mut self.usage.client_handles
            }
        };
        debug_assert!(*used >= n, "giving back more than was taken");
        *used = used.saturating_sub(n);
    }

    /// `nsd` closes the channel of `mount`: what it held is given back.
    fn unmount(&mut self, mount: MountId) -> Effect {
        if let Some(payer) = self.mounts.remove(&mount) {
            self.give_back(payer, 1);
        }
        Effect::Unmount(mount)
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
    /// counted against no cap. `nsd` serves its handle under the returned id.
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
                payer: OWN,
                dir: false,
            },
        );
        id
    }

    /// Mounts the node connection `node` (init's ramdisk server) at `/boot`, owned by `owner`.
    /// It costs nothing; once rebound, `/boot` is a scope holder's mount like any other.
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
            dir::BIND => self.bind(conn, &c, &header, msg, stamp, handles, &mut out),
            dir::UNBIND => self.unbind(conn, &c, &header, msg, handles, &mut out),
            dir::BIND_SCOPE => self.bind_scope(conn, &c, &header, msg, stamp, handles, &mut out),
            dir::MKDIR => self.mkdir(conn, &c, &header, msg, handles, &mut out),
            _ => {
                out.close(handles);
                out.status(conn, &header, UNSUPPORTED);
            }
        }
        self.check();
        out.0
    }

    /// The handle invariant (review fix round 3): every mount the tree holds is paid for in
    /// `mounts` but init's first `/boot`, so mount handles held = mounts paid + at most 1.
    /// Host test builds also recount every pool from the connections and mounts.
    fn check(&self) {
        debug_assert!(
            self.ns.mount_count() <= self.mounts.len() + 1,
            "an unpaid mount besides /boot"
        );
        #[cfg(test)]
        {
            let mut usage = Usage::default();
            let payers = self.conns.values().map(|c| c.payer);
            for payer in payers.chain(self.mounts.values().copied()) {
                match payer.pool {
                    Pool::Own => assert_eq!(payer, OWN),
                    Pool::Admin => usage.admin_handles += 1,
                    Pool::Scope => usage.scope_handles += 1,
                    Pool::Client => usage.client_handles += 1,
                }
            }
            assert_eq!(usage, self.usage, "the pools miscount");
            assert!(self.mounts.values().all(|p| p.pool != Pool::Own));
            assert!(self.mounts.keys().all(|&m| self.ns.is_mounted(m)));
        }
    }

    /// Whether `c`'s node is its view's root.
    fn at_root(&self, c: &Conn) -> bool {
        self.ns.root(c.view) == Some(c.node)
    }

    /// Room for one more directory connection (`Open`, `BindScope`) paid by `payer`: within
    /// its app's directory connections and its pool (counted in both if so).
    fn admit_dir(&mut self, payer: Payer) -> bool {
        if !self.dirs.try_add(payer.app) {
            return false;
        }
        if !self.take(payer, 1) {
            self.dirs.remove(payer.app);
            return false;
        }
        true
    }

    /// A new connection to `node` in `view` (already admitted).
    fn connect(
        &mut self,
        view: ViewId,
        node: NodeId,
        scope: Option<String>,
        payer: Payer,
        dir: bool,
    ) -> ConnId {
        let id = self.conn_id();
        self.conns.insert(
            id,
            Conn {
                view,
                node,
                scope,
                payer,
                dir,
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
                let payer = self.payer(c, stamp, &client);
                if !self.admit_dir(payer) {
                    return out.refuse(end, no_memory());
                }
                let conn = self.connect(c.view, node, None, payer, true);
                out.0.push(Effect::Accept {
                    conn,
                    end,
                    kind: Some(kind::DIR),
                });
            }
            // A node connection is for binding (spec §10.4, §11): the supervisor that holds a
            // service's `outgoing` asks for it there. Forwarded, a client's NODE open would
            // arrive on the mount connection, which is that `outgoing`, and be trusted; quietly
            // stripping it would answer something the client did not ask for. Refused.
            Ok(Resolved::Mount { .. }) if open.flags & dir::NODE != 0 => {
                out.refuse(end, from_error(Error::AccessDenied))
            }
            Ok(Resolved::Mount { mount, rest }) => {
                let forward = Open {
                    flags: open.flags,
                    mode: open.mode,
                    path: &rest,
                    on_behalf_of: Some(client),
                };
                let mut bytes = vec![0u8; forward.encoded_len()];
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

    /// `MKDIR` (ruling T4-C1): `nsd` makes no directories, but a name it already holds under
    /// the connection's directory (a folder, a mount point, a kept path inside a mount) is
    /// `EXISTS`, so `std`'s `create_dir_all` takes it as there. Any other name is
    /// `UNSUPPORTED`, a path that is not one valid name `BAD_PATH` or `UNSUPPORTED`. Nothing is
    /// forwarded or created.
    fn mkdir(
        &mut self,
        conn: ConnId,
        c: &Conn,
        header: &Header,
        msg: &[u8],
        handles: &[Handle],
        out: &mut Out,
    ) {
        let request = match Mkdir::decode(msg) {
            Ok(m) if handles.is_empty() => m,
            _ => {
                out.close(handles);
                return out.status(conn, header, BAD_MESSAGE);
            }
        };
        let status = match path::check(request.path, false) {
            Err(status) => status,
            Ok(_) if request.path.is_empty() => BAD_PATH,
            // More than one name: below a mount it is the mount's to make, and `nsd` forwards
            // no change.
            Ok(_) if request.path.contains('/') => UNSUPPORTED,
            Ok(_) => match self.ns.resolve_from(c.node, request.path) {
                // A dead mount's point is still a name here.
                Ok(_) | Err(NsError::Unavailable) => EXISTS,
                Err(_) => UNSUPPORTED,
            },
        };
        out.status(conn, header, status);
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
        let mut bytes = vec![0u8; HEADER_LEN + 10 + dir::READ_DIR_MAX];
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
        let payer = self.payer(c, stamp, stamp);
        // The view's connection and its adds.
        let kept = 1 + adds.len();
        if !self.derived.try_add(payer.app) {
            out.close(handles);
            return out.status(conn, header, no_memory());
        }
        if !self.take(payer, kept) {
            self.derived.remove(payer.app);
            out.close(handles);
            return out.status(conn, header, no_memory());
        }
        let refuse = |st: &mut State, out: &mut Out, status| {
            st.derived.remove(payer.app);
            st.give_back(payer, kept);
            out.status(conn, header, status);
        };
        let mounts: Vec<MountId> = adds.iter().map(|_| self.mount_id()).collect();
        let add: Vec<(&str, MountId)> = request
            .add
            .iter()
            .copied()
            .zip(mounts.iter().copied())
            .collect();
        let view = match self
            .ns
            .derive_for(c.view, &request.keep, &add, payer.budget())
        {
            Ok(view) => view,
            Err(e) => {
                out.close(handles);
                return refuse(self, out, e.status());
            }
        };
        let pages = self.ns.view_size(view).div_ceil(PAGE).max(1) as u64;
        let deposit = match deposits.take(quota, pages) {
            Ok(d) => d,
            Err(status) => {
                // The view's only live mounts are the adds, not adopted yet: close their
                // handles instead.
                self.ns.release_view(view);
                out.close(&[end]);
                out.close(adds);
                return refuse(self, out, status);
            }
        };
        for (&mount, &node) in mounts.iter().zip(adds) {
            self.mounts.insert(mount, payer);
            out.0.push(Effect::Mount { mount, node });
        }
        self.views.insert(
            view,
            ViewInfo {
                conns: 0,
                deposit,
                payer,
            },
        );
        let root = self.ns.root(view).unwrap_or(c.node);
        let new = self.connect(view, root, None, payer, false);
        out.0.push(Effect::Accept {
            conn: new,
            end,
            kind: None,
        });
        out.status(conn, header, OK);
    }

    #[allow(clippy::too_many_arguments)]
    fn bind(
        &mut self,
        conn: ConnId,
        c: &Conn,
        header: &Header,
        msg: &[u8],
        stamp: &Stamp,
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
        let payer = self.payer(c, stamp, stamp);
        // A bind over a live mount replaces its channel (if it is allowed to). Every mount but
        // init's first `/boot` is paid for (review fix round 3): the new one is paid by this
        // request's payer, who must have room, unless the old one was the same payer's, whose
        // charge then passes to the new one. Refused, the old mount is untouched.
        let replaced = match self.ns.resolve(c.view, request.path) {
            Ok(Resolved::Mount { mount, rest }) if rest.is_empty() => Some(mount),
            _ => None,
        };
        let same_payer = replaced.is_some_and(|old| self.mounts.get(&old) == Some(&payer));
        if !same_payer && !self.take(payer, 1) {
            out.close(handles);
            return out.status(conn, header, no_memory());
        }
        let mount = self.mount_id();
        match self
            .ns
            .bind_for(c.view, scope, conn, request.path, mount, payer.budget())
        {
            Ok(old) => {
                debug_assert!(!same_payer || old == replaced, "resolve and bind disagree");
                let unmount = old.map(|old| {
                    if same_payer {
                        // Its charge is the new mount's now.
                        self.mounts.remove(&old);
                        Effect::Unmount(old)
                    } else {
                        self.unmount(old)
                    }
                });
                self.mounts.insert(mount, payer);
                out.0.push(Effect::Mount { mount, node });
                out.0.extend(unmount);
                out.status(conn, header, OK);
            }
            Err(e) => {
                if !same_payer {
                    self.give_back(payer, 1);
                }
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
                let unmount = self.unmount(old);
                out.0.push(unmount);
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
        let payer = self.payer(c, stamp, stamp);
        if !self.admit_dir(payer) {
            return refuse(out, no_memory());
        }
        let new = self.connect(c.view, c.node, Some(narrower), payer, true);
        out.0.push(Effect::Accept {
            conn: new,
            end,
            kind: None,
        });
        out.status(conn, header, OK);
    }

    /// Connection `conn` is gone (its client closed it, or `nsd` shed it): its mounts die if it
    /// had a scope, and its view goes with its last connection (with the view's deposit and
    /// the mounts only it held).
    pub fn conn_closed(&mut self, conn: ConnId) -> Vec<Effect> {
        let mut out = Vec::new();
        let Some(c) = self.conns.remove(&conn) else {
            return out;
        };
        self.give_back(c.payer, 1);
        if c.dir {
            self.dirs.remove(c.payer.app);
        }
        if c.scope.is_some() {
            for mount in self.ns.owner_closed(conn) {
                out.push(self.unmount(mount));
            }
        }
        if let Some(info) = self.views.get_mut(&c.view) {
            info.conns -= 1;
            if info.conns == 0 {
                let (deposit, payer) = (info.deposit, info.payer);
                self.views.remove(&c.view);
                self.derived.remove(payer.app);
                for mount in self.ns.release_view(c.view) {
                    out.push(self.unmount(mount));
                }
                out.push(Effect::FreeDeposit(deposit));
            }
        }
        self.check();
        out
    }

    /// The server of `mount` closed its end: the mount is dead (opens through it answer
    /// `UNAVAILABLE` until a bind revives its node), and `nsd` closes its channel. Nothing for
    /// a mount that is not live.
    pub fn mount_closed(&mut self, mount: MountId) -> Vec<Effect> {
        if !self.ns.is_mounted(mount) {
            return Vec::new();
        }
        self.ns.mount_dead(mount);
        let out = vec![self.unmount(mount)];
        self.check();
        out
    }
}
