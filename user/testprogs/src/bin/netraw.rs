//! `netraw`: the guest check of the network card's driver (phase 11 networking plan, milestone
//! 1, Task 5). Only the services boot runs it: its configuration keeps `/dev` whole under the
//! test-only `raw_disk` and `raw_net` exceptions (invariants K10, NET1), where `netd` will hold
//! `/dev/net0` once it exists. (A keep of `/dev/net0` alone would make the supervisor wait for
//! the node before starting it, and fail the start on a machine without a card.)
//!
//! It talks the frame protocol (`sumi_proto::netdev`) to the driver directly and asks QEMU's
//! user-mode router (10.0.2.2) for its address by ARP, three times:
//!
//! 1. Opens `/dev/net0`, asks `GetInfo` and logs `net0 info: mac <mac>`; lends a pool of 16
//!    slots of 2048 bytes, posts 8 of them for receiving, sends an ARP request for 10.0.2.2
//!    from 10.0.2.15 (the slot's 12 header bytes zeroed), and waits up to 5 s for the reply:
//!    `arp 10.0.2.2 is at <mac>`. The request is sent again each second without a reply.
//! 2. With 8 slots still posted, closes the connection and the pool, opens the node again (the
//!    driver resets the card and lays out its queues afresh) and does the same:
//!    `arp after reopen: 10.0.2.2 is at <mac>`.
//! 3. Asks `devd` (`Restart { name: "virtio-net" }` on `/admin/devices`) to restart the
//!    driver, closes the connection and the pool, opens the node of the new driver (as it
//!    comes, retrying `BUSY`; a pool answered `BUSY` would be lent again every 100 ms for 2 s,
//!    though the driver answers a pool only `OK` or `INVALID` today) and does the same:
//!    `arp after restart: 10.0.2.2 is at <mac>`.
//!
//! Events (`Received`, `Sent`, `Link`) that arrive while it waits for a reply are kept, not
//! dropped (`sumi_rt::call` would discard them).
//!
//! A machine without a network card (the ARM machine, until its network work) never has the
//! node: if the first open finds none in 10 s, it logs `netraw: no network card (<status>)`
//! and exits 0. The x86 boot check still requires the three ARP lines, so this cannot hide a
//! missing driver there.
//!
//! Bootstrap: `debug_log`, `ns` (`/dev /admin/devices`).
//!
//! Exit codes: 0 every step passed (logged `netraw: done`); 1 one failed (logged `FAILED:`);
//! 2 a bootstrap handle is missing.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use sumi_abi::{MSG_MAX_BYTES, MSG_MAX_HANDLES};
use sumi_netdev::{Mac, arp};
use sumi_proto::devices::Restart;
use sumi_proto::header::{Header, set_txid};
use sumi_proto::netdev::{self, AttachPool, Frame, GetInfo, Info, PostRx, Received, Transmit};
use sumi_proto::{BUSY, OK, Status};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, SIG_SIGNALED, bootstrap, channel_read,
    channel_write, clock_get, deadline_after, debug_format, debug_write, handle_close,
    handle_duplicate, ns, rights, timer_create, timer_set, vmo_create, vmo_read, vmo_write,
    wait_one,
};

const MS: u64 = 1_000_000;
const SECOND: u64 = 1_000 * MS;
/// How long the node may take to appear (the driver starting or restarting under TCG).
const OPEN_NS: u64 = 10 * SECOND;
/// How long one reply from the driver may take.
const ANSWER_NS: u64 = 10 * SECOND;
/// How long the router's ARP reply may take, all tries together.
const ARP_NS: u64 = 5 * SECOND;
/// How often the ARP request is sent again without a reply.
const ARP_AGAIN_NS: u64 = SECOND;
/// How long a pool answered `BUSY` (the new driver not yet ready) is lent again.
const BUSY_NS: u64 = 2 * SECOND;
const SLOT_SIZE: u32 = 2048;
const SLOTS: u32 = 16;
/// Slots 0..8 are posted for receiving; slot 8 carries the request.
const RX_SLOTS: u32 = 8;
const TX_SLOT: u32 = 8;
const HDR: u64 = sumi_netdev::HDR_LEN as u64;
const OWN_IP: [u8; 4] = [10, 0, 2, 15];
const ROUTER_IP: [u8; 4] = [10, 0, 2, 2];
const NET: &str = "/dev/net0";

/// The next `txid` this program uses (never 0: 0 marks events).
static NEXT_TXID: AtomicU32 = AtomicU32::new(1);

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

fn st(status: Status) -> String {
    StatusName(status).to_string()
}

fn ensure(ok: bool, why: impl FnOnce() -> String) -> Result<(), String> {
    if ok { Ok(()) } else { Err(why()) }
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

/// A connection to the driver, with the events read while waiting for replies.
struct Net {
    conn: Handle,
    events: VecDeque<Vec<u8>>,
}

impl Net {
    /// Opens `/dev/net0` (until `end`, while it is not there yet, answers `BUSY` because
    /// the driver has not yet seen this program's last connection close, or closes the open
    /// unanswered because the driver is being stopped for a restart).
    fn open(view: Handle, end: u64) -> Result<Net, String> {
        let gone = sumi_proto::from_error(Error::PeerClosed);
        loop {
            match ns::open_wait(view, NET, 0, end) {
                Ok((conn, _)) => {
                    return Ok(Net {
                        conn,
                        events: VecDeque::new(),
                    });
                }
                Err(s) if (s == BUSY || s == gone) && clock_get() < end => sleep(20 * MS),
                Err(s) => return Err(format!("open {NET}: {}", st(s))),
            }
        }
    }

    /// Reads the next message (waiting until `end`): its bytes, or `None` at the deadline.
    fn read(&self, end: u64) -> Result<Option<Vec<u8>>, String> {
        let mut buf = vec![0u8; MSG_MAX_BYTES];
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        let mut info = MsgInfo::default();
        loop {
            match channel_read(self.conn, &mut buf, &mut handles, &mut info) {
                Ok(()) => {
                    close(&handles[..(info.handles as usize).min(MSG_MAX_HANDLES)]);
                    buf.truncate((info.bytes as usize).min(MSG_MAX_BYTES));
                    return Ok(Some(buf));
                }
                Err(Error::PeerClosed) => return Err("the driver closed the connection".into()),
                Err(Error::ShouldWait) => {
                    match wait_one(self.conn, SIG_READABLE | SIG_PEER_CLOSED, end) {
                        Ok(_) => {}
                        Err(Error::TimedOut) => return Ok(None),
                        Err(e) => return Err(format!("wait: {e:?}")),
                    }
                }
                Err(e) => return Err(format!("read: {e:?}")),
            }
        }
    }

    /// Sends `request` (with `handles`, which are the driver's once sent) and waits for its
    /// reply, keeping every event read meanwhile. The reply's bytes.
    fn call(&mut self, request: &mut [u8], handles: &[Handle]) -> Result<Vec<u8>, String> {
        let txid = loop {
            let t = NEXT_TXID.fetch_add(1, Ordering::Relaxed);
            if t != 0 {
                break t;
            }
        };
        set_txid(request, txid).map_err(|s| format!("txid: {}", st(s)))?;
        if let Err(e) = channel_write(self.conn, request, handles) {
            close(handles);
            return Err(format!("write: {e:?}"));
        }
        let end = deadline_after(ANSWER_NS);
        loop {
            let msg = self
                .read(end)?
                .ok_or_else(|| "no reply in time".to_string())?;
            let header = Header::decode(&msg).map_err(|s| format!("a message: {}", st(s)))?;
            if header.txid == txid {
                return Ok(msg);
            }
            if header.txid == 0 {
                self.events.push_back(msg);
            }
        }
    }

    /// [`Net::call`] for a request answered by a bare status.
    fn status(&mut self, request: &mut [u8], handles: &[Handle]) -> Result<Status, String> {
        let reply = self.call(request, handles)?;
        Header::decode(&reply)
            .map(|h| h.status)
            .map_err(|s| format!("a reply: {}", st(s)))
    }

    /// The next event (waiting until `end`), or `None` at the deadline.
    fn event(&mut self, end: u64) -> Result<Option<Vec<u8>>, String> {
        if let Some(e) = self.events.pop_front() {
            return Ok(Some(e));
        }
        self.read(end)
    }

    fn info(&mut self) -> Result<Info, String> {
        let mut request = [0u8; 64];
        let n = GetInfo
            .encode(&mut request)
            .map_err(|s| format!("encode GetInfo: {}", st(s)))?;
        let reply = self.call(&mut request[..n], &[])?;
        Info::decode(&reply).map_err(|_| {
            format!(
                "GetInfo: {}",
                Header::decode(&reply).map_or("garbled".into(), |h| st(h.status))
            )
        })
    }

    fn post_rx(&mut self, slots: Vec<u32>) -> Result<(), String> {
        let mut request = [0u8; 512];
        let n = PostRx { slots }
            .encode(&mut request)
            .map_err(|s| format!("encode PostRx: {}", st(s)))?;
        let status = self.status(&mut request[..n], &[])?;
        ensure(status == OK, || format!("PostRx: {}", st(status)))
    }

    fn transmit(&mut self, frame: Frame) -> Result<(), String> {
        let mut request = [0u8; 64];
        let n = Transmit {
            frames: vec![frame],
        }
        .encode(&mut request)
        .map_err(|s| format!("encode Transmit: {}", st(s)))?;
        let status = self.status(&mut request[..n], &[])?;
        ensure(status == OK, || format!("Transmit: {}", st(status)))
    }

    /// Lends `pool` (a duplicate of it): the status, after retrying `BUSY` every 100 ms
    /// until `busy_end`.
    fn attach(&mut self, pool: Handle, busy_end: u64) -> Result<(), String> {
        loop {
            let dup = handle_duplicate(pool, rights::READ | rights::WRITE | rights::TRANSFER)
                .map_err(|e| format!("duplicate: {e:?}"))?;
            let mut request = [0u8; 64];
            let n = AttachPool {
                slot_size: SLOT_SIZE,
                slots: SLOTS,
            }
            .encode(&mut request)
            .map_err(|s| format!("encode AttachPool: {}", st(s)))?;
            let status = self.status(&mut request[..n], &[dup])?;
            match status {
                OK => return Ok(()),
                BUSY if clock_get() < busy_end => sleep(100 * MS),
                s => return Err(format!("AttachPool: {}", st(s))),
            }
        }
    }
}

impl Drop for Net {
    fn drop(&mut self) {
        close(&[self.conn]);
    }
}

/// One round: a fresh pool lent to `net`, 8 slots posted, an ARP request for the router, and
/// its reply. Returns the pool (still lent: closing it with the connection is the caller's)
/// and the router's address.
fn arp_round(net: &mut Net, mac: Mac) -> Result<(Handle, Mac), String> {
    let pool = vmo_create(u64::from(SLOTS * SLOT_SIZE)).map_err(|e| format!("pool: {e:?}"))?;
    match arp_with(net, mac, pool) {
        Ok(router) => Ok((pool, router)),
        Err(e) => {
            close(&[pool]);
            Err(e)
        }
    }
}

fn arp_with(net: &mut Net, mac: Mac, pool: Handle) -> Result<Mac, String> {
    net.attach(pool, deadline_after(BUSY_NS))?;
    net.post_rx((0..RX_SLOTS).collect())?;
    // The slot: 12 zero header bytes (no offloads), then the request.
    let request = arp::request(mac, OWN_IP, ROUTER_IP);
    let mut slot = vec![0u8; HDR as usize + request.len()];
    slot[HDR as usize..].copy_from_slice(&request);
    let at = u64::from(TX_SLOT * SLOT_SIZE);
    vmo_write(pool, at, &slot).map_err(|e| format!("vmo_write: {e:?}"))?;
    let frame = Frame {
        slot: TX_SLOT,
        len: request.len() as u16,
    };
    let end = deadline_after(ARP_NS);
    let mut tx_held = true;
    let mut sent_at = clock_get();
    net.transmit(frame)?;
    loop {
        let now = clock_get();
        ensure(now < end, || "no ARP reply from 10.0.2.2 in time".into())?;
        // Send again once the slot is back and a second has passed without a reply.
        if !tx_held && now.saturating_sub(sent_at) >= ARP_AGAIN_NS {
            net.transmit(frame)?;
            tx_held = true;
            sent_at = now;
        }
        let wake = end.min(sent_at + ARP_AGAIN_NS);
        let Some(msg) = net.event(wake)? else {
            continue;
        };
        let header = Header::decode(&msg).map_err(|s| format!("an event: {}", st(s)))?;
        match header.ordinal {
            netdev::RECEIVED => {
                let received =
                    Received::decode(&msg).map_err(|s| format!("Received: {}", st(s)))?;
                let mut again = Vec::new();
                let mut found = None;
                for f in &received.frames {
                    ensure(f.slot < RX_SLOTS, || {
                        format!("received into slot {}", f.slot)
                    })?;
                    let mut bytes = vec![0u8; usize::from(f.len)];
                    vmo_read(pool, u64::from(f.slot * SLOT_SIZE) + HDR, &mut bytes)
                        .map_err(|e| format!("vmo_read: {e:?}"))?;
                    if let Some((router, ROUTER_IP)) = arp::parse_reply(&bytes) {
                        found = Some(router);
                    }
                    again.push(f.slot);
                }
                net.post_rx(again)?;
                if let Some(router) = found {
                    return Ok(router);
                }
            }
            netdev::SENT => tx_held = false,
            // `Link`, and anything newer, changes nothing here.
            _ => {}
        }
    }
}

/// Asks `devd` to restart the driver.
fn restart(view: Handle) -> Result<(), String> {
    let (ctl, _) = ns::open_wait(view, "/admin/devices", 0, deadline_after(OPEN_NS))
        .map_err(|s| format!("open /admin/devices: {}", st(s)))?;
    let result = (|| {
        let mut request = [0u8; 64];
        let n = Restart { name: "virtio-net" }
            .encode(&mut request)
            .map_err(|s| format!("encode Restart: {}", st(s)))?;
        let mut reply = [0u8; 64];
        let info = sumi_rt::call(
            ctl,
            &mut request[..n],
            &[],
            &mut reply,
            &mut [],
            deadline_after(ANSWER_NS),
        )
        .map_err(|e| format!("Restart: {e:?}"))?;
        let status = Header::decode(&reply[..(info.bytes as usize).min(reply.len())])
            .map_or(sumi_proto::BAD_MESSAGE, |h| h.status);
        ensure(status == OK, || format!("Restart: {}", st(status)))
    })();
    close(&[ctl]);
    result
}

fn run(log: Handle, view: Handle) -> Result<(), String> {
    // 1. The first client (none on a machine without a card).
    let mut net = match ns::open_wait(view, NET, 0, deadline_after(OPEN_NS)) {
        Ok((conn, _)) => Net {
            conn,
            events: VecDeque::new(),
        },
        Err(s) if s != BUSY => {
            let _ = debug_format(log, format_args!("netraw: no network card ({})", st(s)));
            return Ok(());
        }
        Err(_) => Net::open(view, deadline_after(OPEN_NS))?,
    };
    let info = net.info()?;
    let mac = Mac(info.mac);
    let _ = debug_format(log, format_args!("net0 info: mac {mac}"));
    let (pool, router) = arp_round(&mut net, mac)?;
    let _ = debug_format(log, format_args!("arp 10.0.2.2 is at {router}"));

    // 2. Closed with slots posted, and opened again: the driver's own reset.
    drop(net);
    close(&[pool]);
    let mut net = Net::open(view, deadline_after(OPEN_NS))?;
    let (pool, router) = arp_round(&mut net, mac)?;
    let _ = debug_format(
        log,
        format_args!("arp after reopen: 10.0.2.2 is at {router}"),
    );

    // 3. The driver restarted under it.
    restart(view)?;
    drop(net);
    close(&[pool]);
    let mut net = Net::open(view, deadline_after(OPEN_NS))?;
    let (pool, router) = arp_round(&mut net, mac)?;
    let _ = debug_format(
        log,
        format_args!("arp after restart: 10.0.2.2 is at {router}"),
    );
    drop(net);
    close(&[pool]);
    let _ = debug_write(log, "netraw: done");
    Ok(())
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return 2;
    };
    let Some(view) = boot.take("ns") else {
        let _ = debug_write(log, "FAILED: missing ns");
        return 2;
    };
    match run(log, view) {
        Ok(()) => 0,
        Err(why) => {
            let _ = debug_format(log, format_args!("FAILED: {why}"));
            1
        }
    }
}
