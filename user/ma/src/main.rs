//! The namespace service (`ma`, spec §11): every view lives here. Its logic is `sumi-ns`'s
//! [`State`]; this program feeds it what arrives on its one port and maps its [`Effect`]s to
//! system calls (pre-flight ruling F35). Single-threaded; it never blocks on a client or a
//! server.
//!
//! Bootstrap: `debug_log`; `boot`, a node connection to init's `/boot` server (mounted at
//! `/boot`); `admin`, the server end of init's system-view connection (scope `/`).
//!
//! - **Connections** are watched under their [`ConnId`]: one message is read per packet, then
//!   the connection is watched again, so a busy client cannot starve the others. A reply
//!   whose write fails sheds the connection (spec §7.4).
//! - **Mounts** are watched under their [`MountId`] with [`MOUNT_KEY`] set: whatever a server
//!   writes into its mount connection is read and discarded, its handles closed; its
//!   `PEER_CLOSED` makes the mount dead.
//! - **Deposits** (spec §7.2) are charged memory objects mapped read-only with
//!   `vm::map_anywhere`, their handles (and the quota) closed; `vm::unmap` frees one when its
//!   view goes.
//!
//! Exit codes (it should never exit): 1 no `debug_log`; 2 no `boot` or `admin`; 3 no pid or
//! port; 4 the port failed.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec;
use alloc::vec::Vec;

use sumi_abi::{MSG_MAX_BYTES, MSG_MAX_HANDLES};
use sumi_ns::server::{DepositId, Deposits, Effect, State};
use sumi_ns::{ConnId, MountId};
use sumi_proto::{OK, Status, UNAVAILABLE, from_error};
use sumi_rt::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, WAIT_FOREVER, bootstrap, channel_read,
    channel_write, debug_write, handle_close, own_pid, port_create, port_wait, serve, vm,
    vmo_create_charged, wait_async,
};

/// Set in the port key of a mount; a connection's key is its id alone (ids are counters far
/// below it).
const MOUNT_KEY: u64 = 1 << 63;
/// The signals every watched channel is watched for.
const WATCH: u32 = SIG_READABLE | SIG_PEER_CLOSED;
const PAGE: u64 = 4096;

/// The deposits `ma` holds: their mappings.
struct Charged {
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
        // `ma` keeps no client's quota.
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
        if let Some((addr, size)) = self.held.remove(&id) {
            let _ = vm::unmap(addr, size);
        }
    }
}

struct Ma {
    state: State,
    port: Handle,
    conns: BTreeMap<ConnId, Handle>,
    mounts: BTreeMap<MountId, Handle>,
    deposits: Charged,
    buf: Vec<u8>,
}

impl Ma {
    /// Applies `effects` in order, and those that their failures cause.
    fn apply(&mut self, effects: Vec<Effect>) {
        let mut queue: VecDeque<Effect> = effects.into();
        // Each effect is applied once; follow-ups come only from closing a connection or a
        // mount, which happens once each.
        while let Some(effect) = queue.pop_front() {
            match effect {
                Effect::Send { conn, bytes } => {
                    if let Some(&end) = self.conns.get(&conn)
                        && channel_write(end, &bytes, &[]).is_err()
                    {
                        queue.extend(self.shed(conn));
                    }
                }
                Effect::OnOpen { end, status, kind } => {
                    let _ = serve::on_open(end, status, kind);
                }
                Effect::Accept { conn, end, kind } => {
                    if let Some(kind) = kind
                        && serve::on_open(end, OK, kind).is_err()
                    {
                        // `end` is closed.
                        queue.extend(self.state.conn_closed(conn));
                        continue;
                    }
                    self.conns.insert(conn, end);
                    if wait_async(end, WATCH, self.port, conn.raw()).is_err() {
                        queue.extend(self.shed(conn));
                    }
                }
                Effect::Forward { mount, bytes, end } => {
                    let sent = self
                        .mounts
                        .get(&mount)
                        .is_some_and(|&h| channel_write(h, &bytes, &[end]).is_ok());
                    if !sent {
                        let _ = serve::on_open(end, UNAVAILABLE, 0);
                    }
                }
                Effect::Mount { mount, node } => {
                    self.mounts.insert(mount, node);
                    if wait_async(node, WATCH, self.port, mount.raw() | MOUNT_KEY).is_err() {
                        queue.extend(self.mount_gone(mount));
                    }
                }
                Effect::Unmount(mount) => {
                    if let Some(h) = self.mounts.remove(&mount) {
                        let _ = handle_close(h);
                    }
                }
                Effect::Close(h) => {
                    let _ = handle_close(h);
                }
                Effect::FreeDeposit(id) => self.deposits.free(id),
            }
        }
    }

    /// Closes the connection `conn`; what that does to the state.
    fn shed(&mut self, conn: ConnId) -> Vec<Effect> {
        if let Some(end) = self.conns.remove(&conn) {
            let _ = handle_close(end);
        }
        self.state.conn_closed(conn)
    }

    /// Closes the channel of `mount`, whose server is gone; what that does to the state.
    fn mount_gone(&mut self, mount: MountId) -> Vec<Effect> {
        if let Some(h) = self.mounts.remove(&mount) {
            let _ = handle_close(h);
        }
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
            Err(Error::ShouldWait) => {}
            // `PeerClosed`: the client is gone (the buffers fit any message).
            Err(_) => {
                let effects = self.shed(conn);
                return self.apply(effects);
            }
        }
        if let Some(&end) = self.conns.get(&conn)
            && wait_async(end, WATCH, self.port, conn.raw()).is_err()
        {
            let effects = self.shed(conn);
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
                    let _ = handle_close(h);
                }
            }
            Err(Error::ShouldWait) => {}
            Err(_) => {
                let effects = self.mount_gone(mount);
                return self.apply(effects);
            }
        }
        if let Some(&h) = self.mounts.get(&mount)
            && wait_async(h, WATCH, self.port, mount.raw() | MOUNT_KEY).is_err()
        {
            let effects = self.mount_gone(mount);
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
    let mut ma = Ma {
        state: State::new(pid),
        port,
        conns: BTreeMap::new(),
        mounts: BTreeMap::new(),
        deposits: Charged {
            next: 1,
            held: BTreeMap::new(),
        },
        buf: vec![0u8; MSG_MAX_BYTES],
    };
    let admin_id = ma.state.admin();
    ma.apply(vec![Effect::Accept {
        conn: admin_id,
        end: admin,
        kind: None,
    }]);
    let effects = ma.state.mount_boot(admin_id, boot_node);
    ma.apply(effects);
    let _ = debug_write(log, "namespace up");
    loop {
        let Ok(packet) = port_wait(port, WAIT_FOREVER) else {
            let _ = debug_write(log, "port_wait failed");
            return 4;
        };
        if packet.key & MOUNT_KEY != 0 {
            ma.mount(MountId::new(packet.key & !MOUNT_KEY));
        } else {
            ma.connection(ConnId::new(packet.key));
        }
    }
}
