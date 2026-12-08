//! The namespace service (`nsd`, spec §11): every view lives here. Its logic is `sumi-ns`'s
//! [`State`]; this program feeds it what arrives on its one port and maps its [`Effect`]s to
//! system calls (pre-flight ruling F35). Single-threaded; it never blocks on a client or a
//! server.
//!
//! Bootstrap: `debug_log`; `boot`, a node connection to init's `/boot` server (mounted at
//! `/boot`); `admin`, the server end of init's system-view connection (scope `/`).
//!
//! - **Connections** are watched under their [`ConnId`]: one message is read per packet, then
//!   the connection is watched again, so a busy client cannot starve the others.
//! - **Mounts** are watched under their [`MountId`] with [`MOUNT_KEY`] set: whatever a server
//!   writes into its mount connection is read and discarded, its handles closed; its
//!   `PEER_CLOSED` makes the mount dead.
//! - **Failures** of a read, a reply or a watch go by [`State::on_failure`] and
//!   [`mount_failure`] (review fix round 1). A connection or mount whose other side is gone is
//!   closed; a client whose reply cannot be written is shed (spec §7.4), but init's admin
//!   connection and scope holders' never are (their reply is lost, and logged). Anything else
//!   is `nsd`'s own trouble (a read that cannot take its handles, a watch out of memory): it is
//!   logged and the connection or mount **stalls**: its message stays queued, nothing watches
//!   it, and it is watched again once `nsd` has let go of something (closed a handle, freed a
//!   deposit), so a stall never spins.
//! - **Deposits** (spec §7.2) are charged memory objects mapped read-only with
//!   `vm::map_anywhere`, their handles (and the quota) closed; `vm::unmap` frees one when its
//!   view goes.
//!
//! Exit codes (it should never exit): 1 no `debug_log`; 2 no `boot` or `admin`; 3 no pid or
//! port; 4 the port failed.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::vec;
use alloc::vec::Vec;

use sumi_abi::{MSG_MAX_BYTES, MSG_MAX_HANDLES};
use sumi_ns::server::{DepositId, Deposits, Effect, Next, Op, State, mount_failure};
use sumi_ns::{ConnId, MountId};
use sumi_proto::{OK, Status, UNAVAILABLE, from_error};
use sumi_rt::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, WAIT_FOREVER, bootstrap, channel_read,
    channel_write, debug_format, debug_write, handle_close, own_pid, port_create, port_wait, serve,
    vm, vmo_create_charged, wait_async,
};

/// Set in the port key of a mount; a connection's key is its id alone (ids are counters far
/// below it).
const MOUNT_KEY: u64 = 1 << 63;
/// The signals every watched channel is watched for.
const WATCH: u32 = SIG_READABLE | SIG_PEER_CLOSED;
const PAGE: u64 = 4096;

/// The deposits `nsd` holds: their mappings.
struct Charged {
    log: Handle,
    next: u64,
    held: BTreeMap<DepositId, (u64, u64)>,
}

impl Deposits for Charged {
    fn take(&mut self, quota: Handle, pages: u64) -> Result<DepositId, Status> {
        let no_memory = from_error(Error::NoMemory);
        let Some(size) = pages.checked_mul(PAGE) else {
            let _ = handle_close(quota);
            return Err(no_memory);
        };
        let vmo = vmo_create_charged(quota, size);
        // `nsd` keeps no client's quota.
        let _ = handle_close(quota);
        let vmo = vmo.map_err(from_error)?;
        // Read-only: nothing is ever written there. The mapping keeps the object alive.
        let addr = vm::map_anywhere(vmo, size, 0);
        let _ = handle_close(vmo);
        let addr = addr.map_err(from_error)?;
        let id = DepositId::new(self.next);
        self.next += 1;
        self.held.insert(id, (addr, size));
        Ok(id)
    }
}

impl Charged {
    fn free(&mut self, id: DepositId) {
        if let Some((addr, size)) = self.held.remove(&id)
            && let Err(e) = vm::unmap(addr, size)
        {
            // The mapping stays (its memory is the client's job's, until `nsd` ends).
            let _ = debug_format(
                self.log,
                format_args!(
                    "deposit {}: unmap {addr:#x}+{size:#x} failed: {e:?}",
                    id.raw()
                ),
            );
        }
    }
}

struct Nsd {
    log: Handle,
    state: State,
    port: Handle,
    conns: BTreeMap<ConnId, Handle>,
    mounts: BTreeMap<MountId, Handle>,
    deposits: Charged,
    /// The port keys of stalled connections and mounts (see the module docs).
    stalled: BTreeSet<u64>,
    /// Whether `nsd` let go of something since stalled ones were last watched again.
    released: bool,
    buf: Vec<u8>,
}

/// The port key of `mount`.
fn mount_key(mount: MountId) -> u64 {
    mount.raw() | MOUNT_KEY
}

impl Nsd {
    fn log(&self, args: core::fmt::Arguments) {
        let _ = debug_format(self.log, args);
    }

    /// `op` on connection `conn` failed with `error`: what the state says that means.
    fn conn_failed(&mut self, conn: ConnId, op: Op, error: Error) -> Vec<Effect> {
        match self.state.on_failure(conn, op, error) {
            Next::Shed => self.shed(conn),
            Next::Carry => {
                if op == Op::Write {
                    self.log(format_args!(
                        "reply to connection {} lost: {error:?}",
                        conn.raw()
                    ));
                }
                Vec::new()
            }
            Next::Stall => {
                self.log(format_args!(
                    "connection {} stalls: {op:?} {error:?}",
                    conn.raw()
                ));
                self.stalled.insert(conn.raw());
                Vec::new()
            }
        }
    }

    /// `op` on the channel of `mount` failed with `error`.
    fn mount_failed(&mut self, mount: MountId, op: Op, error: Error) -> Vec<Effect> {
        match mount_failure(op, error) {
            Next::Shed => self.mount_gone(mount),
            Next::Carry => Vec::new(),
            Next::Stall => {
                self.log(format_args!(
                    "mount {} stalls: {op:?} {error:?}",
                    mount.raw()
                ));
                self.stalled.insert(mount_key(mount));
                Vec::new()
            }
        }
    }

    /// Watches stalled connections and mounts again, if `nsd` let go of something since they
    /// stalled (one that fails again stalls again, without letting go of anything).
    fn retry(&mut self) {
        if !self.released || self.stalled.is_empty() {
            return;
        }
        self.released = false;
        for key in core::mem::take(&mut self.stalled) {
            let effects = if key & MOUNT_KEY != 0 {
                let mount = MountId::new(key & !MOUNT_KEY);
                match self.mounts.get(&mount) {
                    Some(&h) => match wait_async(h, WATCH, self.port, key) {
                        Ok(()) => Vec::new(),
                        Err(e) => self.mount_failed(mount, Op::Watch, e),
                    },
                    None => Vec::new(),
                }
            } else {
                let conn = ConnId::new(key);
                match self.conns.get(&conn) {
                    Some(&end) => match wait_async(end, WATCH, self.port, key) {
                        Ok(()) => Vec::new(),
                        Err(e) => self.conn_failed(conn, Op::Watch, e),
                    },
                    None => Vec::new(),
                }
            };
            self.apply(effects);
        }
    }

    /// Applies `effects` in order, and those that their failures cause.
    fn apply(&mut self, effects: Vec<Effect>) {
        let mut queue: VecDeque<Effect> = effects.into();
        // Each effect is applied once; follow-ups come only from closing a connection or a
        // mount, which happens once each.
        while let Some(effect) = queue.pop_front() {
            match effect {
                Effect::Send { conn, bytes } => {
                    if let Some(&end) = self.conns.get(&conn)
                        && let Err(e) = channel_write(end, &bytes, &[])
                    {
                        queue.extend(self.conn_failed(conn, Op::Write, e));
                    }
                }
                Effect::OnOpen { end, status, kind } => {
                    let _ = serve::on_open(end, status, kind);
                }
                Effect::Accept { conn, end, kind } => {
                    if let Some(kind) = kind
                        && serve::on_open(end, OK, kind).is_err()
                    {
                        // `end` is closed: the connection never was.
                        self.released = true;
                        queue.extend(self.state.conn_closed(conn));
                        continue;
                    }
                    self.conns.insert(conn, end);
                    if let Err(e) = wait_async(end, WATCH, self.port, conn.raw()) {
                        queue.extend(self.conn_failed(conn, Op::Watch, e));
                    }
                }
                Effect::Forward { mount, bytes, end } => {
                    let sent = self
                        .mounts
                        .get(&mount)
                        .is_some_and(|&h| channel_write(h, &bytes, &[end]).is_ok());
                    if !sent {
                        self.released = true;
                        let _ = serve::on_open(end, UNAVAILABLE, 0);
                    }
                }
                Effect::Mount { mount, node } => {
                    self.mounts.insert(mount, node);
                    if let Err(e) = wait_async(node, WATCH, self.port, mount_key(mount)) {
                        queue.extend(self.mount_failed(mount, Op::Watch, e));
                    }
                }
                Effect::Unmount(mount) => {
                    if let Some(h) = self.mounts.remove(&mount) {
                        self.released = true;
                        let _ = handle_close(h);
                    }
                }
                Effect::Close(h) => {
                    self.released = true;
                    let _ = handle_close(h);
                }
                Effect::FreeDeposit(id) => {
                    self.released = true;
                    self.deposits.free(id);
                }
            }
        }
    }

    /// Closes the connection `conn`; what that does to the state.
    fn shed(&mut self, conn: ConnId) -> Vec<Effect> {
        if let Some(end) = self.conns.remove(&conn) {
            self.released = true;
            let _ = handle_close(end);
        }
        self.stalled.remove(&conn.raw());
        self.state.conn_closed(conn)
    }

    /// Closes the channel of `mount`, whose server is gone; what that does to the state.
    fn mount_gone(&mut self, mount: MountId) -> Vec<Effect> {
        if let Some(h) = self.mounts.remove(&mount) {
            self.released = true;
            let _ = handle_close(h);
        }
        self.stalled.remove(&mount_key(mount));
        self.state.mount_closed(mount)
    }

    /// A packet for the connection `conn`: one message handled, then watched again.
    fn connection(&mut self, conn: ConnId) {
        let Some(&end) = self.conns.get(&conn) else {
            return;
        };
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        let mut info = MsgInfo::default();
        match channel_read(end, &mut self.buf, &mut handles, &mut info) {
            Ok(()) => {
                let len = (info.bytes as usize).min(self.buf.len());
                let count = (info.handles as usize).min(MSG_MAX_HANDLES);
                let effects = self.state.handle(
                    conn,
                    &self.buf[..len],
                    &info.stamp,
                    &handles[..count],
                    &mut self.deposits,
                );
                self.apply(effects);
            }
            Err(e) => {
                let effects = self.conn_failed(conn, Op::Read, e);
                self.apply(effects);
                // Shed, or stalled: not watched again now.
                if !self.conns.contains_key(&conn) || self.stalled.contains(&conn.raw()) {
                    return;
                }
            }
        }
        if let Some(&end) = self.conns.get(&conn)
            && let Err(e) = wait_async(end, WATCH, self.port, conn.raw())
        {
            let effects = self.conn_failed(conn, Op::Watch, e);
            self.apply(effects);
        }
    }

    /// A packet for `mount`: whatever its server wrote is discarded, or it is gone.
    fn mount(&mut self, mount: MountId) {
        let Some(&h) = self.mounts.get(&mount) else {
            return;
        };
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        let mut info = MsgInfo::default();
        match channel_read(h, &mut self.buf, &mut handles, &mut info) {
            Ok(()) => {
                for &h in &handles[..(info.handles as usize).min(MSG_MAX_HANDLES)] {
                    self.released = true;
                    let _ = handle_close(h);
                }
            }
            Err(e) => {
                let effects = self.mount_failed(mount, Op::Read, e);
                self.apply(effects);
                // Dead, or stalled: not watched again now.
                if !self.mounts.contains_key(&mount) || self.stalled.contains(&mount_key(mount)) {
                    return;
                }
            }
        }
        if let Some(&h) = self.mounts.get(&mount)
            && let Err(e) = wait_async(h, WATCH, self.port, mount_key(mount))
        {
            let effects = self.mount_failed(mount, Op::Watch, e);
            self.apply(effects);
        }
    }
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return 1;
    };
    let (Some(boot_node), Some(admin)) = (boot.take("boot"), boot.take("admin")) else {
        let _ = debug_write(log, "no boot or admin handle");
        return 2;
    };
    let (Ok(pid), Ok(port)) = (own_pid(), port_create()) else {
        let _ = debug_write(log, "no pid or port");
        return 3;
    };
    let mut nsd = Nsd {
        log,
        state: State::new(pid),
        port,
        conns: BTreeMap::new(),
        mounts: BTreeMap::new(),
        deposits: Charged {
            log,
            next: 1,
            held: BTreeMap::new(),
        },
        stalled: BTreeSet::new(),
        released: false,
        buf: vec![0u8; MSG_MAX_BYTES],
    };
    let admin_id = nsd.state.admin();
    nsd.apply(vec![Effect::Accept {
        conn: admin_id,
        end: admin,
        kind: None,
    }]);
    let effects = nsd.state.mount_boot(admin_id, boot_node);
    nsd.apply(effects);
    let _ = debug_write(log, "namespace up");
    loop {
        let Ok(packet) = port_wait(port, WAIT_FOREVER) else {
            let _ = debug_write(log, "port_wait failed");
            return 4;
        };
        if packet.key & MOUNT_KEY != 0 {
            nsd.mount(MountId::new(packet.key & !MOUNT_KEY));
        } else {
            nsd.connection(ConnId::new(packet.key));
        }
        nsd.retry();
    }
}
