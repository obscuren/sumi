//! `rescue`, the recovery menu program: a placeholder until 6J-7 (see the library). It prints
//! the menu for `rescue <cause> <access>`, waits for Enter (or the end of the input) so the
//! listing can be read before the session's end clears the screen, and exits with
//! `MENU_EXIT_SHELL` when the shell is allowed, so that `rescued` starts it; with arguments it
//! does not know it says so, waits the same way and exits 2.

use std::io::{BufRead, Write};
use std::process::ExitCode;

/// Waits for one line (Enter) or the end of the input.
fn wait_for_enter() {
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match rescue::parse(args.iter().map(String::as_str)) {
        Ok((cause, access)) => {
            print!("{}", rescue::listing(cause, access));
            wait_for_enter();
            ExitCode::from(rescue::exit_status(cause, access))
        }
        Err(why) => {
            println!("rescue: {why}\nPress Enter to end the session.");
            wait_for_enter();
            ExitCode::from(2)
        }
    }
}
