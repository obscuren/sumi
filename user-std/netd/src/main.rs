//! `netd`, the network service (phase 11 networking spec §5.2; milestone 2 plan, Task 6). `init`
//! starts it in the second stage, after `accountd` and before `privd` (whose view must find
//! `/admin/net` published), with a view of `/boot`, `/etc` and `/dev/net0`, the last an
//! optional keep: a machine without a network card starts it after the keep wait without one.
//!
//! 1. Reads `/etc/net.conf` (`netd::conf`), once: changes last until reboot and only `Save`
//!    (`net save`) writes the file (ruling R2, `netd::configure`), so unsaved changes are lost
//!    when `netd` starts again. With no file, `net0` uses DHCP; a file that is refused is
//!    logged with its line and `net0` uses DHCP too (and `Save` is refused until a start
//!    reads a good file).
//! 2. Opens `/dev/net0` (waiting up to 2 s for it, should the driver be restarting) and starts
//!    the frame protocol (`netd::device`): `GetInfo`, a fresh pool lent with `AttachPool`, the
//!    receive slots posted. Without the node (`NOT_FOUND`) it logs `netd: no network device`
//!    once and serves `lo` alone; a `Configure { net0, Up }` (`/admin/net` or a configure
//!    grant) then exits it (code 7) so that its `restart = always` starts it again with the
//!    card (the plan's recovery), without writing the file. If `/etc/net.conf` marks `net0`
//!    down a restart would start it down again, so it answers `UNAVAILABLE` (`net0 is down in
//!    /etc/net.conf; net save, then net up again`) and goes on, the running `down` mark
//!    cleared for the next `net save` (milestone 4 plan decision 12). A `Renew` is
//!    `NOT_FOUND`. Any other failure (the driver restarting or slow, an earlier `netd`'s
//!    connection still open) logs `netd: /dev/net0: <status>; retrying` and the node is
//!    opened again every 200 ms, as after a driver restart.
//! 3. Serves `/svc/net` (an open of `""` on `outgoing`: `Status`, `Sockets`, `Grants` and
//!    `Socket`, whose control channel `netd::sockets` then serves: TCP, UDP and echo) and
//!    `/admin/net` (the node `admin`, opened by its supervisor alone: grants, configuration,
//!    `Save`, `Renew` and every app's socket list; `netd::conns`).
//! 4. One port loop (`program`): the driver's connection, a timer for smoltcp's next deadline
//!    and the device's and the fallback's waits, the lifecycle channel (`STOP`), and the
//!    server. Each turn reads the driver's messages into the device, polls the interfaces
//!    (`netd::iface`) and sends what waits. When the driver's connection closes, the device
//!    lets go of the pool at once and the node is opened again every 200 ms (without
//!    blocking the loop); a driver stuck on a refusal is let go the same way and the node
//!    opened again after 1 s, doubling with each refusal in a row up to 32 s
//!    (`iface::REFUSED_REOPEN_NS`). `net0` keeps its sockets and addresses (invariant NET7).
//!
//! Logs: `netd: net0 up, mac <mac>`; `netd: net0 lease <addr>/<n> gateway <g> dns <d> (<n> s)`;
//! `netd: net0 lease: gateway <g> not used: not on the network of <addr>/<n>`;
//! `netd: net0 lease lost`; `netd: driver gone; reopening /dev/net0`; `netd: net0: the driver
//! refused; reopening /dev/net0`; `netd: net0: <trouble>` (at most 8 per 10 s, the rest
//! counted); `netd: net0 renewing its DHCP lease`; `netd: settings saved to /etc/net.conf`;
//! `netd: settings not saved to /etc/net.conf: <reason>` (a refused `Save`: the running
//! settings stay, and so does the file).
//!
//! Exit codes: 0 a `STOP`; 1 a bootstrap handle is missing; 3 no port, timer or server; 4 the
//! port failed; 7 `net0` was asked up while `netd` has no device (to be started again).

#[cfg(target_os = "sumi")]
mod program;

#[cfg(target_os = "sumi")]
fn main() -> std::process::ExitCode {
    program::main()
}

/// `netd` runs only on Sumi; on the host its library is what is tested.
#[cfg(not(target_os = "sumi"))]
fn main() {
    eprintln!("netd runs on Sumi");
}
