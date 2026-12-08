//! `consoled`, the terminal of one console (consoles spec §12; plan 7c Task 5). Its supervisor
//! (`consoles`) starts five, with the argument `1` … `5`; each is screen N of `dispd`.
//!
//! 1. Reads `/boot/etc/console.conf` for the keyboard layout (through the shared parser,
//!    ruling H22; `dispd` logs what is wrong with the file, so this program does not).
//! 2. Attaches screen N on `/svc/display` and maps its pixel object (waiting as long as it
//!    takes for `dispd`); logs `attached N`. It builds a terminal for the screen's cell grid
//!    (`sumi_term::Terminal`, 10 000 lines of scrollback) and draws it with
//!    `sumi_term::render::Renderer` into its **one buffer**, only between `Shown` and the
//!    next `Damage` (plan 7c Review Focus 2; [`consoled::screen`]).
//! 3. Prints `Sumi 0.1.0 on <hostname>, console N` and a blank line, then hands a session
//!    connection to `/admin/login` (`AttachConsole` with its screen's ticket); while there is
//!    nobody there it prints `waiting for the login service` once (in `ANSI[8]`), logs
//!    `waiting for /admin/login` once, and tries again every 2 s.
//! 4. Serves the session connection and the jobs it opens ([`session`]): key input goes only
//!    to the job in front (invariant D9), every job's output is shown, and when the job in
//!    front ends, however it ends, the terminal is restored (D10). The session closing is the
//!    hang-up (spec §12.6): every job's connection and streams close, the screen is cleared and
//!    a new session goes to `/admin/login`.
//! 5. When its screen connection closes (`dispd` ended), it lets the pixel object go at once,
//!    attaches again every 100 ms until `dispd` is back, and draws its whole screen (ruling
//!    H6).
//!
//! Everything runs on one thread with a 1 MiB stack ([`program::STACK`]): the terminal and
//! its locks stay on the thread that made them, and parsing and rasterising need more than
//! the main thread's 64 KiB (ruling H25).
//!
//! With `test_log_frames = yes` (test images) it also logs `terminal restored (job N ended)`.
//!
//! Exit codes: 1 a bootstrap handle or the argument is missing or bad; 2 no port or timer;
//! 4 the port failed; 5 the thread could not start.

#[cfg(target_os = "sumi")]
mod program;
#[cfg(target_os = "sumi")]
mod session;

#[cfg(target_os = "sumi")]
fn main() -> std::process::ExitCode {
    program::main()
}

/// `consoled` runs only on Sumi; on the host its library is what is tested.
#[cfg(not(target_os = "sumi"))]
fn main() {
    eprintln!("consoled runs on Sumi");
}
