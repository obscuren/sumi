//! `rescue`, the recovery menu program (KuraFS 6J-7; see the library): `rescue <cause> <access>`
//! on the console `rescued` hands over. It draws the menu in raw mode, runs each job on a
//! worker thread with its own connection to the rescue pool (closing it ends a check in
//! `kurafsd`), and exits with `MENU_EXIT_SHELL` when the shell is asked for. With arguments it
//! does not know it says so, waits for Enter and exits 2; without a terminal it exits as the
//! placeholder did (the shell when allowed).
#![cfg_attr(target_os = "sumi", feature(sumi_ext))]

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
        Ok((cause, access)) => ExitCode::from(run(cause, access)),
        Err(why) => {
            println!("rescue: {why}\nPress Enter to end the session.");
            wait_for_enter();
            ExitCode::from(2)
        }
    }
}

#[cfg(not(target_os = "sumi"))]
fn run(cause: sumi_rescue::Cause, access: sumi_rescue::Access) -> u8 {
    eprintln!("rescue: requires a running Sumi system");
    rescue::exit_status(cause, access)
}

#[cfg(target_os = "sumi")]
fn run(cause: sumi_rescue::Cause, access: sumi_rescue::Access) -> u8 {
    guest::run(cause, access)
}

#[cfg(target_os = "sumi")]
mod guest {
    use std::io::{self, IsTerminal, Write};
    use std::os::sumi::terminal::{self, Modes, Ready, Terminal};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    use rescue::link::{self, Link};
    use rescue::{App, Decoder, Job, Update, Work};
    use sumi_config::{RESCUE_NODES, RESCUE_POOL, STORAGE_NODE_NAME};
    use sumi_proto::{BAD_MESSAGE, Status, UNAVAILABLE, dir};
    use sumi_rescue::{Access, Cause};
    use sumi_rt::{Handle, call, deadline_after, handle_close, ns};

    /// Between polls of a running check, as `kura check`.
    const POLL_PACE: Duration = Duration::from_millis(5);
    /// How long the rest of an escape sequence may take.
    const ESCAPE_WAIT: Duration = Duration::from_millis(100);
    /// How often the screen is drawn again while nothing is typed (worker updates).
    const REDRAW: Duration = Duration::from_millis(200);

    /// A connection to one of the rescue pool's tree nodes, closed when dropped.
    struct Tree(Handle);

    impl Link for Tree {
        fn call(&mut self, msg: &[u8], reply: &mut [u8]) -> Result<usize, Status> {
            let mut msg = msg.to_vec();
            let info = call(
                self.0,
                &mut msg,
                &[],
                reply,
                &mut [],
                deadline_after(120_000_000_000),
            )
            .map_err(|_| UNAVAILABLE)?;
            if info.handles != 0 {
                return Err(BAD_MESSAGE);
            }
            Ok(info.bytes as usize)
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = handle_close(self.0);
        }
    }

    /// The first tree node below `/pool` that opens (the storage node is not in this view).
    fn open() -> Result<Tree, Status> {
        let view = ns::root().ok_or(UNAVAILABLE)?;
        let tree = RESCUE_NODES
            .iter()
            .filter(|n| **n != STORAGE_NODE_NAME)
            .find_map(|n| {
                let path = format!("{RESCUE_POOL}/{n}");
                ns::open(view, &path, dir::DIRECTORY, deadline_after(5_000_000_000))
                    .ok()
                    .map(|(h, _)| Tree(h))
            });
        let _ = handle_close(view);
        tree.ok_or(UNAVAILABLE)
    }

    /// One job on its own thread and connection; its updates go to `tx` with `id`.
    fn spawn(id: u64, work: Work, cancel: Arc<AtomicBool>, tx: mpsc::Sender<(u64, Update)>) {
        std::thread::spawn(move || {
            let send = |u| {
                let _ = tx.send((id, u));
            };
            let mut tree = match open() {
                Ok(t) => t,
                Err(s) => {
                    send(match work {
                        Work::Status => Update::Pool(format!("Pool: {}", link::failed(s))),
                        Work::Rewind(_) => Update::Rewind(Err(link::failed(s))),
                        _ => Update::Done(vec![link::failed(s)]),
                    });
                    return;
                }
            };
            let update = match work {
                Work::Status => Update::Pool(link::pool_line(&mut tree)),
                Work::Inspect => Update::Done(link::inspect(&mut tree)),
                Work::Check => Update::Done(link::check(
                    &mut tree,
                    &cancel,
                    |text| send(Update::Progress(text.into())),
                    || std::thread::sleep(POLL_PACE),
                )),
                Work::Rewind(root) => Update::Rewind(link::rewind(&mut tree, root)),
            };
            send(update);
        });
    }

    /// Raw mode and the alternate screen, put back when dropped (a panic aborts without it:
    /// `rescued` puts the console back when the session ends, 6J-7).
    struct Guard(&'static Terminal, Modes);

    impl Drop for Guard {
        fn drop(&mut self) {
            let mut out = io::stdout();
            let _ = out.write_all(b"\x1b[0m\x1b[?25h\x1b[?1049l");
            let _ = out.flush();
            let _ = self.0.set_modes(self.1);
        }
    }

    /// Draw `app` unless the screen already shows exactly that (`shown`).
    fn draw(tty: &Terminal, app: &App, shown: &mut Vec<String>) {
        let (cols, rows) = tty
            .size()
            .map_or((80, 25), |s| (usize::from(s.cols), usize::from(s.rows)));
        let lines = app.render(cols, rows);
        if lines == *shown {
            return;
        }
        let mut screen = String::from("\x1b[H\x1b[2J");
        screen.push_str(&lines.join("\r\n"));
        let mut out = io::stdout();
        let _ = out.write_all(screen.as_bytes());
        let _ = out.flush();
        *shown = lines;
    }

    pub fn run(cause: Cause, access: Access) -> u8 {
        let fallback = rescue::exit_status(cause, access);
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            return fallback;
        }
        let Some(tty) = terminal::current() else {
            return fallback;
        };
        let Ok(original) = tty.modes() else {
            return fallback;
        };
        if tty.set_modes(Modes::RAW).is_err() {
            return fallback;
        }
        let _guard = Guard(tty, original);
        let _ = io::stdout().write_all(b"\x1b[?1049h\x1b[?25l");
        let mut app = App::new(cause, access);
        let (tx, rx) = mpsc::channel();
        // The cancel flag of the running job (the status job has its own, never set).
        let mut cancel = Arc::new(AtomicBool::new(false));
        let mut decoder = Decoder::default();
        let mut jobs = vec![app.start()];
        let mut shown = Vec::new();
        loop {
            for job in jobs.drain(..) {
                match job {
                    Job::Exit(status) => return status,
                    Job::Start(id, Work::Status) => {
                        spawn(id, Work::Status, Arc::default(), tx.clone());
                    }
                    Job::Start(id, work) => {
                        cancel.store(true, Ordering::Relaxed);
                        cancel = Arc::new(AtomicBool::new(false));
                        spawn(id, work, cancel.clone(), tx.clone());
                    }
                    Job::Cancel => cancel.store(true, Ordering::Relaxed),
                    Job::None => {}
                }
            }
            while let Ok((id, update)) = rx.try_recv() {
                app.update(id, update);
            }
            draw(tty, &app, &mut shown);
            let wait = if decoder.pending() {
                ESCAPE_WAIT
            } else {
                REDRAW
            };
            let keys = match tty.wait(Some(wait)) {
                Ok(Ready::Input) => {
                    let mut byte = [0];
                    match tty.read_input(&mut byte) {
                        Ok(1) => decoder.byte(byte[0]),
                        // The console is gone: end the session.
                        _ => return 0,
                    }
                }
                Ok(Ready::Event) => {
                    tty.next_event();
                    shown.clear();
                    Vec::new()
                }
                Ok(Ready::TimedOut) if decoder.pending() => decoder.timeout().into_iter().collect(),
                Ok(Ready::TimedOut) => Vec::new(),
                Err(_) => return 0,
            };
            // Each key in order; an exit ends the menu before the next key.
            for k in keys {
                let job = app.key(k);
                let exit = matches!(job, Job::Exit(_));
                jobs.push(job);
                if exit {
                    break;
                }
            }
        }
    }
}
