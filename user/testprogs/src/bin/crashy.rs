//! A service that crashes (the services boot, Review Focus 5): serves its `outgoing`
//! (`/svc/crashy`); `Open("")` gives a connection that answers each `Echo` with this
//! instance's pid (8 bytes, little-endian); 50 ms after its first answer it reads address 0
//! and is killed. Its supervisor restarts it with growing delays and then gives up.
//!
//! Bootstrap: `debug_log`, `outgoing`.
//!
//! Exit codes: 1 a bootstrap handle is missing; 2 no pid, port, timer or server; 3 the port
//! failed; 4 the crash did not happen.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;
use core::arch::asm;

use sumi_proto::echo::{ECHO, Echo};
use sumi_proto::header::{HEADER_LEN, Header, set_txid};
use sumi_proto::{NOT_FOUND, Status, UNSUPPORTED, kind};
use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
use sumi_rt::{
    Handle, MsgInfo, SIG_SIGNALED, WAIT_FOREVER, bootstrap, deadline_after, debug_format,
    handle_close, own_pid, port_create, port_wait, timer_create, timer_set, wait_async,
};

/// The crash timer's port key (the server's are far above it).
const CRASH_KEY: u64 = 1;
/// How long after its first answer it crashes.
const CRASH_AFTER_NS: u64 = 50_000_000;

struct Crashy {
    pid: u64,
    port: Handle,
    timer: Handle,
    armed: bool,
}

impl Handler for Crashy {
    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        if open.path.is_empty() {
            Ok(kind::SERVICE)
        } else {
            Err(NOT_FOUND)
        }
    }

    fn request(&mut self, _: u64, msg: &[u8], _: &MsgInfo, handles: &[Handle]) -> Option<Reply> {
        for &h in handles {
            let _ = handle_close(h);
        }
        let header = Header::decode(msg).unwrap_or(Header::new(0));
        if header.ordinal != ECHO || Echo::decode(msg).is_err() {
            return Some(Reply::status(&header, UNSUPPORTED));
        }
        let pid = self.pid.to_le_bytes();
        let mut bytes = vec![0u8; HEADER_LEN + 4 + pid.len()];
        let n = Echo { bytes: &pid }.encode(&mut bytes).ok()?;
        bytes.truncate(n);
        set_txid(&mut bytes, header.txid).ok()?;
        if !self.armed {
            self.armed = timer_set(self.timer, deadline_after(CRASH_AFTER_NS)).is_ok()
                && wait_async(self.timer, SIG_SIGNALED, self.port, CRASH_KEY).is_ok();
        }
        Some(Reply {
            bytes,
            handles: Vec::new(),
        })
    }
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(log), Some(outgoing)) = (boot.take("debug_log"), boot.take("outgoing")) else {
        return 1;
    };
    let (Ok(pid), Ok(port), Ok(timer)) = (own_pid(), port_create(), timer_create()) else {
        return 2;
    };
    let Ok(mut server) = Server::new(port, outgoing) else {
        return 2;
    };
    server.set_log(log);
    let mut crashy = Crashy {
        pid,
        port,
        timer,
        armed: false,
    };
    loop {
        let packet = match port_wait(port, WAIT_FOREVER) {
            Ok(p) => p,
            Err(e) => {
                let _ = debug_format(log, format_args!("port failed: {e:?}"));
                return 3;
            }
        };
        if packet.key == CRASH_KEY {
            // An absolute load from address 0, written in asm because a null read in Rust is
            // UB. SAFETY: the load only faults; it writes no memory.
            unsafe {
                #[cfg(target_arch = "aarch64")]
                asm!("ldr xzr, [{addr}]",addr=in(reg) 0usize,options(nostack,readonly));
                #[cfg(target_arch = "x86_64")]
                asm!("mov {}, qword ptr [0]", out(reg) _, options(nostack, readonly));
            };
            return 4;
        }
        if server.owns(packet.key) {
            server.dispatch(&packet, &mut crashy);
        }
    }
}
