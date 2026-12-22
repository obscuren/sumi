//! The supervisor (`supervisor`, spec §12.1, §12.4): one program, run once per `[supervisor]`
//! node below `init`, spawned under its node's name (so its log lines carry that tag).
//!
//! Bootstrap: `debug_log`; `ns` (its view, which always keeps `/boot`); `ns_bind` (its bind
//! scope, if the config gives it one); `job` (its own job, its children's go below it);
//! `name` (a channel holding one message: its node name); `lifecycle` (its end of its
//! lifecycle channel, shutdown spec §6.2).
//!
//! It reads `/boot/etc/services.conf` through its view, supervises the nodes whose `parent`
//! is its name (`sumi_rt::supervise`, escalating), and when it gives up on a child stops the
//! rest and exits with `EXIT_ESCALATE` (3): its own supervisor sees a crash and applies its
//! policy to the whole subtree. A supervisor of the second stage (phase 10 stage 4, R93: its
//! node is not in `/boot/etc/services.conf`) reads `/sys/etc/services.conf` too, through a view
//! that keeps `/sys`, and takes its children from the two stages checked as one
//! (`sumi_config::two_stage`); they may run programs below `/sys`.
//!
//! On a `STOP` on its `lifecycle` (shutdown spec §6.5) it stops its children the same way, in
//! reverse order (`Children::stop_all`, passing the `STOP`'s reason on), and exits with 0.
//!
//! Its node's `args`: the test argument `stop_after_ms N` makes it do the same by itself N ms
//! after it started its children, as if a `STOP` (power off) had come (the services boot's
//! `stoptest` and `stopgone`). Any other word is logged and ignored.
//!
//! Exit codes: 1 a bootstrap handle is missing; 2 no name; 3 it escalated; 4 the config did
//! not load; 5 no port or timer; 6 the port failed.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use sumi_config::{BOOT_CONFIG, SYSTEM_CONFIG};
use sumi_proto::power::ACTION_POWER_OFF;
use sumi_rt::supervise::{Children, Ctx, Outcome, REQUEST_NS, StatusName};
use sumi_rt::{
    MsgInfo, SIG_SIGNALED, WAIT_FOREVER, bootstrap, channel_read, deadline_after, debug_format,
    debug_write, exit, file, handle_close, lifecycle, ns, port_create, port_wait, timer_create,
    timer_set, wait_async,
};
use sumi_supervise::EXIT_ESCALATE;

/// The largest configuration it reads.
const CONFIG_MAX: usize = 64 << 10;
/// Its children's port keys start here (the timer's is this one).
const CHILDREN_KEY: u64 = 1;
/// Its own lifecycle channel's key, and the `stop_after_ms` timer's: far above its children's.
const LIFECYCLE_KEY: u64 = 1 << 61;
const STOP_AFTER_KEY: u64 = LIFECYCLE_KEY + 1;
const MS: u64 = 1_000_000;

/// The test argument `stop_after_ms N` in `args` (the program's name first): N, if given.
/// Anything else is logged and ignored.
fn stop_after_ms(log: sumi_rt::Handle, args: &[&[u8]]) -> Option<u64> {
    let mut words = args.iter().skip(1);
    let mut after = None;
    while let Some(word) = words.next() {
        let number = words
            .next()
            .and_then(|n| core::str::from_utf8(n).ok()?.parse::<u64>().ok());
        match (*word, number) {
            (b"stop_after_ms", Some(n)) => after = Some(n),
            _ => {
                let _ = debug_format(
                    log,
                    format_args!("args: \"{}\" ignored", String::from_utf8_lossy(word)),
                );
            }
        }
    }
    after
}

/// Its node name, from the `name` channel's one message.
fn node_name(ch: sumi_rt::Handle) -> Option<String> {
    let mut buf = [0u8; sumi_config::NAME_LEN_MAX];
    let mut info = MsgInfo::default();
    let read = channel_read(ch, &mut buf, &mut [], &mut info);
    let _ = handle_close(ch);
    read.ok()?;
    let name = core::str::from_utf8(buf.get(..info.bytes as usize)?).ok()?;
    Some(String::from(name))
}

/// The text of the configuration at `path` in its view.
fn read_config(view: sumi_rt::Handle, path: &str) -> Result<String, String> {
    let (conn, _) = ns::open(view, path, 0, deadline_after(REQUEST_NS))
        .map_err(|s| format!("{path}: {}", StatusName(s)))?;
    let text = file::read_all(conn, CONFIG_MAX, deadline_after(REQUEST_NS));
    let _ = handle_close(conn);
    let text = text.map_err(|s| format!("{path}: {}", StatusName(s)))?;
    String::from_utf8(text).map_err(|_| format!("{path}: not UTF-8"))
}

/// The nodes it supervises, from the configuration in its view: the first stage's
/// ([`BOOT_CONFIG`]) if its node `name` is there, else the second stage's ([`SYSTEM_CONFIG`]),
/// the two checked as one.
fn children_of(view: sumi_rt::Handle, name: &str) -> Result<Vec<sumi_config::Node>, String> {
    let first = read_config(view, BOOT_CONFIG)?;
    let config = sumi_config::parse(&first)
        .and_then(|c| c.check("/").map(|()| c))
        .map_err(|e| format!("services.conf:{e}"))?;
    if config.nodes.iter().any(|n| n.name == name) {
        return Ok(config.children_of(name).cloned().collect());
    }
    let second = read_config(view, SYSTEM_CONFIG)?;
    let (_, second) =
        sumi_config::two_stage(&first, &second).map_err(|e| format!("services.conf:{e}"))?;
    Ok(second.children_of(name).cloned().collect())
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return 1;
    };
    let (Some(view), Some(job), Some(name)) =
        (boot.take("ns"), boot.take("job"), boot.take("name"))
    else {
        let _ = debug_write(log, "missing ns, job or name");
        return 1;
    };
    let scope = boot.take("ns_bind");
    let own = lifecycle::take();
    let stop_after = stop_after_ms(log, &boot.startup().args);
    let Some(name) = node_name(name) else {
        let _ = debug_write(log, "no name");
        return 2;
    };
    let nodes = match children_of(view, &name) {
        Ok(nodes) => nodes,
        Err(why) => {
            let _ = debug_format(log, format_args!("{why}"));
            return 4;
        }
    };
    let Ok(port) = port_create() else {
        let _ = debug_write(log, "no port");
        return 5;
    };
    let ctx = Ctx {
        log,
        job,
        // A supervisor's `job` holds `APP`: each child is an app of its own.
        new_apps: true,
        view,
        scope,
        port,
        #[cfg(target_arch = "aarch64")]
        boot_time: None,
        hardware_authority: None,
        identity_authority: None,
        log_source: None,
        framebuffer: None,
        code_authority: None,
        process_list: None,
        clock_authority: None,
        elf: None,
        private: None,
        // `storage = own` is for `init`'s direct children alone (`sumi-config`).
        storage: core::cell::Cell::new(None),
        net_admin: core::cell::Cell::new(None),
        wait: None,
    };
    let Ok(mut children) = Children::new(nodes, true, CHILDREN_KEY) else {
        let _ = debug_write(log, "no timer");
        return 5;
    };
    if children.start(&ctx) == Outcome::Escalate {
        exit(EXIT_ESCALATE);
    }
    // Its own `STOP` (a supervisor started by hand has no `lifecycle`; a failed watch leaves it
    // unstoppable but for a kill, which its supervisor does at the deadline).
    if let Some(own) = own
        && let Err(e) = lifecycle::watch(own, port, LIFECYCLE_KEY)
    {
        let _ = debug_format(log, format_args!("cannot watch lifecycle: {e:?}"));
    }
    if let Some(ms) = stop_after {
        let armed = timer_create().and_then(|t| {
            timer_set(t, deadline_after(ms.saturating_mul(MS)))?;
            wait_async(t, SIG_SIGNALED, port, STOP_AFTER_KEY)
        });
        if let Err(e) = armed {
            let _ = debug_format(log, format_args!("stop_after_ms: no timer: {e:?}"));
        }
    }
    loop {
        let packet = match port_wait(port, WAIT_FOREVER) {
            Ok(p) => p,
            Err(e) => {
                let _ = debug_format(log, format_args!("port_wait failed: {e:?}"));
                return 6;
            }
        };
        let reason = match (packet.key, own) {
            (LIFECYCLE_KEY, Some(own)) => match lifecycle::read_stop(own) {
                Some(reason) => Some(reason),
                // Not a `STOP`: dropped; watch for the next message.
                None => {
                    let _ = lifecycle::watch(own, port, LIFECYCLE_KEY);
                    None
                }
            },
            (STOP_AFTER_KEY, _) => Some(ACTION_POWER_OFF),
            _ => None,
        };
        if let Some(reason) = reason {
            children.stop_all(&ctx, reason);
            exit(0);
        }
        if children.owns(packet.key) && children.packet(&ctx, &packet) == Outcome::Escalate {
            exit(EXIT_ESCALATE);
        }
    }
}
