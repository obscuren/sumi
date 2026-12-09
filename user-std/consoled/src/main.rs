//! `consoled`, the terminal of one console (consoles spec §12; plan 7c Task 5). Its supervisor
//! (`consoles`) starts five, with the argument `1` … `5`; each is screen N of `dispd`.
//!
//! 1. Reads `/boot/etc/console.conf` for the keyboard layout (through the shared parser,
//!    ruling H22; `dispd` logs what is wrong with the file, so this program does not).
//! 2. Attaches screen N on `/svc/display` and maps its pixel object (waiting as long as it
//!    takes for `dispd`); logs `attached N`. It builds a terminal for the screen's cell grid
//!    (`sumi_term::Terminal`, with the history that fits the `scrollback` setting, 8 MiB by
//!    default, at most 10 000 lines: [`consoled::screen::history_lines`]) and draws it with
//!    `sumi_term::render::Renderer` into its **one buffer**, only between `Shown` and the
//!    next `Damage` (plan 7c Review Focus 2; [`consoled::screen`]). Its heap is counted
//!    ([`consoled::heap`]) and the terminal held to the budget by that count
//!    ([`consoled::history::Bounded`]): output that costs more than plain text gives up
//!    history (logged once a session: `history held to N lines: …`), never the console. At
//!    start it reserves the budget and what grows besides, once, and halves the budget until
//!    that fits its job's cap (`scrollback 64M does not fit; using 16M`).
//! 3. Prints `Sumi 0.1.0 on <hostname>, console N` and a blank line, then hands a session
//!    connection to `/admin/login` (`AttachConsole` with its screen's ticket); while there is
//!    nobody there it prints `waiting for the login service` once (in `ANSI[8]`), logs
//!    `waiting for /admin/login` once, and tries again every 2 s.
//! 4. Serves the session connection and the jobs it opens ([`session`]): key input goes only
//!    to the job in front (invariant D9), every job's output is shown, and when the job in
//!    front ends, however it ends, the terminal is restored (D10). The session closing is the
//!    hang-up (spec §12.6): every job's connection and streams close, the screen is cleared and
//!    a new session goes to `/admin/login`. The job in front may borrow the whole screen
//!    (`BORROW`, spec §9; plan 7c Task 7): `consoled` passes it on to `dispd` with the job's
//!    quota and hands the answer's buffers and channels to the job; its own buffer is never
//!    given away. When the job ends its borrow ends (`TAKE_BACK` to `dispd`), and when the user
//!    takes the screen back (Ctrl+Alt+Backspace) the session gets an interrupt (spec §9.5).
//! 5. When its screen connection closes (`dispd` ended), it lets the pixel object go at once,
//!    attaches again every 100 ms until `dispd` is back, and draws its whole screen (ruling
//!    H6).
//!
//! Everything runs on one thread with a 1 MiB stack ([`program::STACK`]): the terminal and
//! its locks stay on the thread that made them, and parsing and rasterising need more than
//! the main thread's 64 KiB (ruling H25).
//!
//! With `test_log_frames = yes` (test images) it also logs `terminal restored (job N ended)`,
//! `job N in front` (each `SET_FOREGROUND` of a job), `job N echo off` and `job N echo on` (a
//! cooked job's echo turned off or on: a password prompt, `read -s`) and `screen taken back`.
//!
//! With the argument `log` it is the **log screen** instead (screen 12; ruling H11, plan 7c
//! Task 6; [`program`]'s `logmode`): no jobs and no session. It makes the one reader of the
//! system log from its `log_source` and reads from the oldest record, keeps what it reads (up to
//! 10 000 records), draws it as the boot log's table (time dim, tag, message, and
//! at column 74 `ok` green, `warn` yellow, `error` red; a jump in sequence numbers draws
//! `N lines dropped`), and serves `/svc/log` read-only from what it keeps
//! ([`sumi_proto::log`]), so no client ever takes a kernel reader. Keys: Shift+PgUp/PgDn
//! scroll, `l` cycles the level filter (all, warnings and errors, errors; shown on the last
//! row), End returns to the latest. It counts the warnings and errors that arrive while the
//! screen is not in front (the boot's too) and sends `Unseen { count }` to `dispd` on each
//! change, and 0 when it comes to the front.
//!
//! Exit codes: 1 a bootstrap handle or the argument is missing or bad; 2 no port or timer;
//! 3 no log reader; 4 the port failed; 5 the thread could not start.

/// The heap, counted: the terminal is held to its budget by what is live
/// ([`consoled::history::Bounded`]).
#[global_allocator]
static HEAP: consoled::heap::Counting = consoled::heap::Counting;

#[cfg(target_os = "sumi")]
mod handover;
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
