//! `dnscheck`: the guest check of `dnsd` (phase 11 milestone 3 plan, Task 9). The login boot
//! runs it (`user/testconf/login-system.conf`), beside `dnsfake`, the fake DNS server on UDP
//! 127.0.0.1:53 that the login test disk's `/etc/net.conf` names (`net0 = dhcp dns
//! 127.0.0.1`; its `/etc/hosts` says `10.0.2.100 echo.test`). It asks only through
//! `sumi_net::resolve` and makes no TCP connection (the host echo behind `guestfwd` is one
//! shared stream, and `netcheck` uses it).
//!
//! The steps, each logged as one line when it passes, in this order:
//!
//! 1. `dnscheck: localhost 127.0.0.1 ok`: `dnsd`'s own answer (RFC 6761).
//! 2. `dnscheck: echo.test 10.0.2.100 ok`: from `/etc/hosts`.
//! 3. `dnscheck: fake.test 10.0.2.77 ok`: from `dnsfake` through `dnsd`.
//! 4. `dnscheck: nx.test not found ok`: `dnsfake`'s name error.
//! 5. `dnscheck: spoofed.test 10.0.2.78 ok`: `dnsfake` first sends a reply with the wrong id,
//!    which `dnsd` drops (invariant NET9), then the right one.
//! 6. `dnscheck: done`.
//!
//! Step 3 is tried again while it reads `UNAVAILABLE` ([`NetError::Unreachable`]: `dnsd` has no
//! server yet, as `netd` may still be bringing `net0` up) or `TIMED_OUT` (`dnsfake` not yet
//! bound), for up to [`SERVER_WAIT_NS`]. On a machine without a network card `netd` has no
//! `net0`, so `dnsd` has no server: when step 3 still reads `UNAVAILABLE` after that wait, it
//! logs `dnscheck: no DNS server ok` and `dnscheck: done`, and exits 0. The machines xtask
//! starts have a card, so the login boot fails on that line.
//!
//! Every boot of the login image starts it, but only the login boot checks its lines.
//!
//! Bootstrap: `debug_log`, `ns` (`/boot /svc/net /svc/dns`).
//!
//! Exit codes: 0 every step passed; 1 one failed (logged `dnscheck: FAIL <step>: <reason>`);
//! 2 a bootstrap handle is missing.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;

use sumi_net::{NetError, Sys, resolve};
use sumi_proto::dns::Resolved;
use sumi_rt::{
    Handle, SIG_SIGNALED, bootstrap, clock_get, deadline_after, debug_format, handle_close,
    timer_create, timer_set, wait_one,
};

const MS: u64 = 1_000_000;
const SECOND: u64 = 1_000 * MS;
/// How long one lookup may take: `dnsd`'s own bound on a query (12 s) and a margin.
const LOOKUP_NS: u64 = 15 * SECOND;
/// How long step 3 is tried again while `dnsd` has no server, or none answers.
const SERVER_WAIT_NS: u64 = 20 * SECOND;
/// How long between two tries of step 3.
const RETRY_NS: u64 = 500 * MS;

const LOCALHOST: [u8; 4] = [127, 0, 0, 1];
const ECHO: [u8; 4] = [10, 0, 2, 100];
const FAKE: [u8; 4] = [10, 0, 2, 77];
const SPOOFED: [u8; 4] = [10, 0, 2, 78];

/// A failed step: its name and why.
struct Fail {
    step: &'static str,
    why: String,
}

fn fail(step: &'static str, why: impl Into<String>) -> Fail {
    Fail {
        step,
        why: why.into(),
    }
}

/// Sleeps `ns` (bounded: at most a second more if the timer misbehaves).
fn sleep(ns: u64) {
    if let Ok(t) = timer_create() {
        if timer_set(t, deadline_after(ns)).is_ok() {
            let _ = wait_one(t, SIG_SIGNALED, deadline_after(ns + SECOND));
        }
        let _ = handle_close(t);
    }
}

fn log(h: Handle, line: &str) {
    let _ = debug_format(h, format_args!("{line}"));
}

/// Checks that `got` is exactly the one address `want`.
fn one_address(
    step: &'static str,
    got: Result<Resolved, NetError>,
    want: [u8; 4],
) -> Result<(), Fail> {
    match got {
        Ok(r) if r.addrs.as_slice() == [want] => Ok(()),
        Ok(r) => Err(fail(step, format!("answered {:?}", r.addrs))),
        Err(e) => Err(fail(step, format!("{e:?}"))),
    }
}

/// Step 3, tried again while `dnsd` has no server or none answers. `Ok(false)`: still no
/// server after [`SERVER_WAIT_NS`] (a machine without a card).
fn fake(view: Handle) -> Result<bool, Fail> {
    const STEP: &str = "fake.test";
    let start = clock_get();
    loop {
        let got = resolve(Sys, view, "fake.test", deadline_after(LOOKUP_NS));
        let waited = clock_get().saturating_sub(start);
        match got {
            Err(NetError::Unreachable) if waited >= SERVER_WAIT_NS => return Ok(false),
            Err(NetError::TimedOut) if waited >= SERVER_WAIT_NS => {
                return Err(fail(STEP, "no server answered in time"));
            }
            Err(NetError::Unreachable | NetError::TimedOut) => sleep(RETRY_NS),
            other => return one_address(STEP, other, FAKE).map(|()| true),
        }
    }
}

fn run(out: Handle, view: Handle) -> Result<(), Fail> {
    one_address(
        "localhost",
        resolve(Sys, view, "localhost", deadline_after(LOOKUP_NS)),
        LOCALHOST,
    )?;
    log(out, "dnscheck: localhost 127.0.0.1 ok");
    one_address(
        "echo.test",
        resolve(Sys, view, "echo.test", deadline_after(LOOKUP_NS)),
        ECHO,
    )?;
    log(out, "dnscheck: echo.test 10.0.2.100 ok");
    if !fake(view)? {
        log(out, "dnscheck: no DNS server ok");
        log(out, "dnscheck: done");
        return Ok(());
    }
    log(out, "dnscheck: fake.test 10.0.2.77 ok");
    match resolve(Sys, view, "nx.test", deadline_after(LOOKUP_NS)) {
        Err(NetError::NotFound) => {}
        Ok(r) => return Err(fail("nx.test", format!("answered {:?}", r.addrs))),
        Err(e) => return Err(fail("nx.test", format!("{e:?}"))),
    }
    log(out, "dnscheck: nx.test not found ok");
    one_address(
        "spoofed.test",
        resolve(Sys, view, "spoofed.test", deadline_after(LOOKUP_NS)),
        SPOOFED,
    )?;
    log(out, "dnscheck: spoofed.test 10.0.2.78 ok");
    log(out, "dnscheck: done");
    Ok(())
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(out) = boot.take("debug_log") else {
        return 2;
    };
    let Some(view) = boot.take("ns") else {
        log(out, "dnscheck: FAIL bootstrap: missing ns");
        return 2;
    };
    match run(out, view) {
        Ok(()) => 0,
        Err(Fail { step, why }) => {
            let _ = debug_format(out, format_args!("dnscheck: FAIL {step}: {why}"));
            1
        }
    }
}
