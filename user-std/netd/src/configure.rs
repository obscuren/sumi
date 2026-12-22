//! What a change request does (phase 11 spec §5.4, §5.6; ruling R2 of 21 December 2026),
//! once the connection it came on may send it ([`crate::conns`]: `/admin/net`, or a configure
//! grant for that interface).
//!
//! **Changes last until reboot; `Save` keeps them** (R2). `netd` reads `/etc/net.conf` once,
//! at its start ([`FileRead::of`]), and keeps what it read beside the running settings
//! ([`Settings`]). A `Configure` changes the running settings and the interface, never the
//! file; `Save` writes the running settings to the file; `Status` says how the two stand
//! ([`Settings::file_state`]: the settings are compared, not the text, so comments alone are
//! no difference; with no file the running settings are compared with the defaults, so
//! `Missing` turns `Differs` on a change and back on a return to the defaults). Unsaved
//! changes are lost when `netd` starts again (owner's answer: it starts from the file, as a
//! BSD system rereads `rc.conf`).
//!
//! - `Dhcp`: `net0` moves to plain DHCP and asks again. If it already uses DHCP with no DNS
//!   servers set by hand this is nothing, and the lease (or a written fallback) is kept. On
//!   `dhcp dns D …` the line's servers are dropped (`Dhcp` carries none; milestone 3 Task 5)
//!   and DHCP asked again, a written fallback kept.
//! - `Static`: the address and gateway must be a host's, the gateway another machine on the
//!   address's network, and each DNS server a host's or on loopback (`conf`'s rules, so what
//!   `Save` writes is read back); anything else is `INVALID` and changes nothing.
//! - `Up` and `Down`: [`Stack::set_down`], and `net0`'s running line is marked `down` or not
//!   ([`NetConf::set_down`]), so that a `Save` keeps it as it was left. Taking it down when it
//!   is down (or up when up) is nothing.
//! - `lo` is fixed (`INVALID`); any other name is no interface (`NOT_FOUND`).
//!
//! **`Save`** ([`save`]) writes [`NetConf::text`] of the running settings, every interface,
//! through the caller's writer (`conf::save` in the program: a `.new` file, synced, renamed).
//! Every refusal is `UNAVAILABLE` with a reason ([`Outcome::Failed`]): `refused at boot (line
//! N)` while the file read at the start was refused (owner's answer: a hand-written file and
//! its comments are never overwritten by the defaults; a fixed file is read only at the next
//! start), `read-only` when the file system refuses the write, or the write's error. A failed
//! `Save` changes nothing running.
//!
//! **`Renew`** ([`renew`], ruling R5) starts `net0`'s DHCP client over: the lease held goes
//! (its address is dropped until the new lease comes, as smoltcp's reset deconfigures it) and
//! a lease is asked for again. On a static interface, or one taken down, no DHCP client
//! runs and it is `INVALID`; `lo` is `INVALID`, any other name `NOT_FOUND`. So is `net0` on a
//! `netd` that started without a device: it has no such interface, and no lease would come.
//!
//! A `netd` that started without a device answers `Configure { net0, Up }` by starting again
//! (exit code 7, `main.rs`; [`Outcome::Restart`]), since only `init` can give it `/dev/net0`.
//! The running `down` mark is taken off first. If the file marks `net0` down a restart would
//! start it down again, so it is refused instead (`UNAVAILABLE`, `net0 is down in
//! /etc/net.conf; net save, then net up again`) and `netd` goes on: the next `Save` writes
//! `net0` up, and the next `Up` starts again (plan decision 12).

use std::io;

use sumi_abi::Error;
use sumi_proto::net::{Configure, FAILED_REASON_MAX, FileState, Setting};
use sumi_proto::{NOT_FOUND, OK, Status, from_error};

use crate::conf::{
    self, IfaceConf, NetConf, Static, dns_address, gateway_on_network, host_address,
};
use crate::iface::{LO, NET0, Stack};

/// What `netd` found in `/etc/net.conf` at its start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileRead {
    /// The file's settings.
    Read(NetConf),
    /// No file: the defaults run.
    Missing,
    /// The file was refused at `line` (0: it could not be read): the defaults run.
    Refused { line: u16 },
}

impl FileRead {
    /// What reading the file at `path` gave (its text, or the error), and the line to log
    /// about it: `netd: <path> line 3: bad address; net0 uses DHCP`, or `netd: cannot read
    /// <path>: <error>; net0 uses DHCP`.
    pub fn of(path: &str, read: io::Result<String>) -> (FileRead, Option<String>) {
        match read {
            Ok(text) => match conf::parse(&text) {
                Ok(c) => (FileRead::Read(c), None),
                Err(e) => (
                    FileRead::Refused {
                        line: u16::try_from(e.line).unwrap_or(u16::MAX),
                    },
                    Some(format!(
                        "netd: {path} line {}: {}; {NET0} uses DHCP",
                        e.line, e.why
                    )),
                ),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => (FileRead::Missing, None),
            Err(e) => (
                FileRead::Refused { line: 0 },
                Some(format!("netd: cannot read {path}: {e}; {NET0} uses DHCP")),
            ),
        }
    }
}

/// The running settings, and what `/etc/net.conf` held at the start (or since the last
/// `Save`) to compare them with (module docs).
#[derive(Clone, Debug)]
pub struct Settings {
    running: NetConf,
    file: FileRead,
}

/// The settings with no file: `net0` on DHCP.
fn defaults() -> NetConf {
    conf::parse("").expect("an empty file parses")
}

impl Settings {
    /// Starts from what the file held: its settings run, or the defaults without one.
    pub fn new(file: FileRead) -> Settings {
        let running = match &file {
            FileRead::Read(c) => c.clone(),
            FileRead::Missing | FileRead::Refused { .. } => defaults(),
        };
        Settings { running, file }
    }

    /// The running settings: what [`save`] writes.
    pub fn running(&self) -> &NetConf {
        &self.running
    }

    /// What the file holds, as far as `netd` knows.
    pub fn file(&self) -> &FileRead {
        &self.file
    }

    /// How the running settings stand against the file, for `Status`: `Same` or `Differs`
    /// against the file read (or last saved); with no file, `Missing` while the running
    /// settings are the defaults (`net0` on DHCP, up) and `Differs` once they are not;
    /// `Refused { line }` after a refused file, whatever runs (`Save` is refused then).
    pub fn file_state(&self) -> FileState {
        match &self.file {
            FileRead::Read(c) if c.same_settings(&self.running) => FileState::Same,
            FileRead::Read(_) => FileState::Differs,
            // No file: the defaults run; once the running settings leave them, there are
            // unsaved changes to show.
            FileRead::Missing if defaults().same_settings(&self.running) => FileState::Missing,
            FileRead::Missing => FileState::Differs,
            FileRead::Refused { line } => FileState::Refused { line: *line },
        }
    }
}

/// How the program answers a change request ([`crate::serve::outcome_reply`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// This status, with no reason.
    Status(Status),
    /// `UNAVAILABLE`, with this reason (`Failed`).
    Failed(String),
    /// `OK`, then `netd` exits with code 7 to be started again with the device.
    Restart,
}

/// Carries out `c` on `stack` at `now` and records it in the running settings (module docs);
/// the file is not written. Whether anything changed.
pub fn apply(
    stack: &mut Stack,
    settings: &mut Settings,
    c: &Configure,
    now: u64,
) -> Result<bool, Status> {
    if c.iface == LO {
        return Err(from_error(Error::Invalid));
    }
    if c.iface != NET0 {
        return Err(NOT_FOUND);
    }
    let running = &mut settings.running;
    let new = match &c.setting {
        Setting::Up | Setting::Down => {
            let down = matches!(c.setting, Setting::Down);
            if stack.is_down() == down && running.is_down(NET0) == down {
                return Ok(false);
            }
            running.set_down(NET0, down);
            stack.set_down(down, now);
            return Ok(true);
        }
        Setting::Dhcp => match stack.net0_conf() {
            IfaceConf::Dhcp { dns, .. } if dns.is_empty() => return Ok(false),
            IfaceConf::Dhcp { fallback, .. } => IfaceConf::Dhcp {
                dns: Vec::new(),
                fallback: fallback.clone(),
            },
            IfaceConf::Static(_) => IfaceConf::Dhcp {
                dns: Vec::new(),
                fallback: None,
            },
        },
        Setting::Static {
            addr,
            prefix,
            gateway,
            dns,
        } => {
            let ok = host_address(*addr)
                && *prefix <= 32
                && gateway.is_none_or(|g| host_address(g) && gateway_on_network(*addr, *prefix, g))
                && dns.len() <= crate::conf::DNS_MAX
                && dns.iter().all(|&d| dns_address(d));
            if !ok {
                return Err(from_error(Error::Invalid));
            }
            IfaceConf::Static(Static {
                addr: *addr,
                prefix: *prefix,
                gateway: *gateway,
                dns: dns.clone(),
            })
        }
    };
    running.set(NET0, new.clone());
    stack.reconfigure(new, now);
    Ok(true)
}

/// A `Configure` the connection may send, on a `netd` that has its device or not
/// (`no_device`): [`apply`], or the recovery of a start without a device (module docs).
pub fn configure(
    stack: &mut Stack,
    settings: &mut Settings,
    c: &Configure,
    no_device: bool,
    now: u64,
) -> Outcome {
    if no_device && c.iface == NET0 && c.setting == Setting::Up {
        return up_without_device(settings);
    }
    match apply(stack, settings, c, now) {
        Ok(_) => Outcome::Status(OK),
        Err(status) => Outcome::Status(status),
    }
}

/// `Configure { net0, Up }` on a `netd` that started without a device (module docs): the
/// running `down` mark comes off; [`Outcome::Restart`] unless the file marks `net0` down.
pub fn up_without_device(settings: &mut Settings) -> Outcome {
    settings.running.set_down(NET0, false);
    match &settings.file {
        FileRead::Read(c) if c.is_down(NET0) => Outcome::Failed(format!(
            "{NET0} is down in /etc/net.conf; net save, then net up again"
        )),
        _ => Outcome::Restart,
    }
}

/// `Save`: the running settings' text goes to `write`, unless the file read at the start was
/// refused (module docs). Once written, the file holds the running settings.
pub fn save(settings: &mut Settings, write: impl FnOnce(&str) -> io::Result<()>) -> Outcome {
    if let FileRead::Refused { line } = settings.file {
        return Outcome::Failed(format!("refused at boot (line {line})"));
    }
    match write(&settings.running.text()) {
        Ok(()) => {
            settings.file = FileRead::Read(settings.running.clone());
            Outcome::Status(OK)
        }
        Err(e) => Outcome::Failed(write_failure(&e)),
    }
}

/// Why a write of the file failed, as `Save` says it: `read-only` for a file system that
/// refuses it, else the error's text, at most [`FAILED_REASON_MAX`] bytes. Sumi has no
/// read-only error: a read-only pool or view answers `ACCESS_DENIED`, which `std` reads as
/// `PermissionDenied`, so `PermissionDenied` is `read-only` (an `/etc` that `netd` may not
/// write is unwritable all the same; coordinator ruling).
fn write_failure(e: &io::Error) -> String {
    if matches!(
        e.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
    ) {
        return "read-only".to_string();
    }
    let mut reason = e.to_string();
    if reason.len() > FAILED_REASON_MAX {
        let mut end = FAILED_REASON_MAX;
        while !reason.is_char_boundary(end) {
            end -= 1;
        }
        reason.truncate(end);
    }
    reason
}

/// `Renew { iface }` (module docs), on a `netd` that has its device or not (`no_device`):
/// `net0`'s DHCP client starts over at `now`.
pub fn renew(stack: &mut Stack, iface: &str, no_device: bool, now: u64) -> Result<(), Status> {
    if iface == LO {
        return Err(from_error(Error::Invalid));
    }
    if iface != NET0 || no_device {
        return Err(NOT_FOUND);
    }
    if stack.is_down() || !matches!(stack.net0_conf(), IfaceConf::Dhcp { .. }) {
        return Err(from_error(Error::Invalid));
    }
    stack.renew_lease(now);
    Ok(())
}
