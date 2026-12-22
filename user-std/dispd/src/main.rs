//! `dispd`, the display manager (consoles spec §6.2; plan 7c Task 4). `init` starts it with
//! the grant `framebuffer`; it is the only reader of the keyboard and mouse.
//!
//! 1. Reads `/boot/etc/console.conf` ([`dispd::settings`]; each line it cannot use is logged
//!    once).
//! 2. Claims the framebuffer (retrying `Busy` for up to [`CLAIM_NS`]: a `dispd` that just
//!    crashed may still hold the claim's object while the kernel ends it), maps it writable and
//!    logs `claimed the screen WxH`. It keeps the claim's handle and its mapping for life, so
//!    the kernel takes the screen back (`fb  display manager ended`) only when `dispd` ends.
//! 3. Measures the copies and logs `copy: frame N ms, xS N ms` ([`dispd::copy::measure`], each
//!    start: ruling H23), clears the screen area and draws the status row.
//! 4. Opens `/dev/kbd0` and `/dev/mouse0` (`open_wait`, 10 s each; logs `keyboard open` and
//!    `mouse open`) and waits up to 10 s for the kernel's wall clock to be set. After that it
//!    asks the kernel whenever it needs the time, so a clock that is set or changed meanwhile
//!    is followed; the row's clock is redrawn on each minute. Without a date the row counts
//!    from 1970.
//! 5. Serves on `outgoing` (`serve::Server`): an open of `""` is a screen connection
//!    (`/svc/display`); the node `marks` (an open with `NODE`, only from its supervisor: `nsd`
//!    forwards no `NODE` open) and an open of `""` on that node's connection is the marks
//!    connection (`/admin/display/marks`). What a connection may do is decided by how it was
//!    opened, never by a uid (N10).
//!
//! Then it loops on one port: screen and marks requests ([`dispd::state::State`] decides what
//! they mean), input, the minute tick and device retries. After each packet it takes the
//! packets already queued (at most [`DRAIN`]) and then carries out what the state asks, in
//! order: events to screens, copies of the front screen's damage, the row. A device whose
//! driver closed it (it restarted) is opened again after 1 s, then every 1 s.
//!
//! A screen's program may borrow the whole screen (`BORROW` with a quota of its own job; spec
//! §9, plan 7c Task 7): `dispd` makes two buffers charged through that quota and a control and
//! an input channel, which it watches with the rest; a `PRESENT` is copied out of its buffer
//! with `vmo_read` (never through a mapping the program writes) and scaled into place. When
//! either channel closes, or on Ctrl+Alt+Backspace, the borrow ends and the console is shown
//! again (invariant D11).
//!
//! The work runs on a thread with a 1 MiB stack ([`STACK`]): rasterising glyphs needs more than
//! the main thread's 64 KiB (ruling H25). It is the only thread that does anything.
//!
//! Exit codes: 1 a bootstrap handle is missing; 2 no port, timer or server; 3 no screen
//! (the claim or its mapping failed); 4 the port failed; 5 the thread could not start.

#[cfg(target_os = "sumi")]
mod program;

#[cfg(target_os = "sumi")]
fn main() -> std::process::ExitCode {
    program::main()
}

/// `dispd` runs only on Sumi; on the host its library is what is tested.
#[cfg(not(target_os = "sumi"))]
fn main() {
    eprintln!("dispd runs on Sumi");
}
