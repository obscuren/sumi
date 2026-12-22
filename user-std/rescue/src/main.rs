//! `rescue <cause> <access>` on the console handed over by `rescued`.
//! Public reads run on workers. Only the main thread touches terminal
//! input, including during a single protected request. The supervisor
//! handles the menu's exit status for a shell or confirmed local control.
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
    use std::os::sumi::handle::IntoRawHandle;
    use std::os::sumi::terminal::{self, Modes, Ready, Terminal};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    use rescue::change;
    use rescue::export::{self, Connection, Console};
    use rescue::link::{self, Link};
    use rescue::{App, Decoder, Job, Protected, Update, Work};
    use sumi_config::{RESCUE_NODES, RESCUE_POOL, STORAGE_NODE_NAME};
    use sumi_proto::{BAD_MESSAGE, CANCELLED, Status, UNAVAILABLE, dir};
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

    /// One menu action owns this connection and its export session.
    /// A public selection uses the actual public folder as its anchor.
    /// For an owner request the service resolves the path inside that
    /// home, so even this menu never obtains a handle to a private node.
    fn export_tree(public: Option<&str>) -> Result<Tree, Status> {
        let Some(path) = public else {
            return open();
        };
        let node = path
            .strip_prefix(RESCUE_POOL)
            .and_then(|p| p.strip_prefix('/'))
            .and_then(|p| p.split('/').next())
            .ok_or(BAD_MESSAGE)?;
        if !RESCUE_NODES.contains(&node) || node == STORAGE_NODE_NAME {
            return Err(BAD_MESSAGE);
        }
        let view = ns::root().ok_or(UNAVAILABLE)?;
        let result = ns::open(view, path, dir::DIRECTORY, deadline_after(5_000_000_000));
        let _ = handle_close(view);
        result.map(|(tree, _)| Tree(tree))
    }

    impl change::Connection for Tree {
        fn prove(&mut self, request: &mut [u8], reply: &mut [u8]) -> Result<usize, Status> {
            rescue::proof::ask(self.0, request, reply)
        }
    }

    impl Connection for Tree {
        fn send(
            &mut self,
            request: &mut [u8],
            reply: &mut [u8],
            owner: Option<&str>,
        ) -> Result<usize, Status> {
            rescue::proof::send_export(self.0, request, reply, owner)
        }
    }

    impl rescue::blank::Connection for Tree {
        fn exchange(&mut self, request: &mut [u8], reply: &mut [u8]) -> Result<usize, Status> {
            // A full-disk read can take longer than a directory lookup.
            // The service sets a separate deadline after the review and
            // checks it immediately before the first target write.
            let info = call(
                self.0,
                request,
                &[],
                reply,
                &mut [],
                deadline_after(300_000_000_000),
            )
            .map_err(|_| UNAVAILABLE)?;
            if info.handles != 0 {
                return Err(BAD_MESSAGE);
            }
            Ok(info.bytes as usize)
        }
    }
    struct Local(&'static Terminal);

    impl Console for Local {
        fn size(&self) -> Result<(usize, usize), Status> {
            let size = self.0.size().map_err(|_| CANCELLED)?;
            Ok((size.cols.into(), size.rows.into()))
        }

        fn show(&mut self, lines: &[String]) -> Result<(), Status> {
            let mut out = io::stdout().lock();
            write!(out, "\x1b[H\x1b[2J{}", lines.join("\r\n"))
                .and_then(|_| out.flush())
                .map_err(|_| CANCELLED)
        }

        fn byte(&mut self, timeout: Duration) -> Result<Option<u8>, Status> {
            let mut byte = [0];
            match self.0.wait(Some(timeout)).map_err(|_| CANCELLED)? {
                Ready::Input if self.0.read_input(&mut byte).ok() == Some(1) => Ok(Some(byte[0])),
                Ready::TimedOut => Ok(None),
                Ready::Event => {
                    // In particular a resize could hide a consequence
                    // that must be visible when the operator confirms.
                    self.0.next_event();
                    Err(CANCELLED)
                }
                _ => Err(CANCELLED),
            }
        }
    }

    /// One protected request per tree. Dropping the handle on every exit
    /// also discards a pending proof if input or verification failed.
    fn prove(request: &mut [u8], reply: &mut [u8]) -> Result<usize, Status> {
        let tree = open()?;
        rescue::proof::ask(tree.0, request, reply)
    }

    /// Run on the main thread with the key loop suspended. Inspect also
    /// asks for public health, using a separate ordinary connection.
    fn prompt(read: Protected) -> Update {
        match read {
            Protected::Inspect => Update::Done(match open() {
                Ok(mut tree) => link::inspect(&mut tree, prove),
                Err(s) => vec![link::failed(s)],
            }),
            Protected::Rewind(root) => Update::Rewind(link::rewind(prove, root)),
        }
    }

    /// One public job on its own thread and connection. Dropping the
    /// connection ends a cancelled check in `kurafsd`.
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
                        Work::Check => Update::Done(vec![link::failed(s)]),
                    });
                    return;
                }
            };
            let update = match work {
                Work::Status => Update::Pool(link::pool_line(&mut tree)),
                Work::Check => Update::Done(link::check(
                    &mut tree,
                    &cancel,
                    |text| send(Update::Progress(text.into())),
                    || std::thread::sleep(POLL_PACE),
                )),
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
    fn draw(tty: &Terminal, app: &App, shown: &mut Vec<String>) -> io::Result<()> {
        let size = tty
            .size()
            .ok()
            .map(|s| (usize::from(s.cols), usize::from(s.rows)));
        if !app.can_choose(size) {
            return Err(io::Error::other("recovery confirmation does not fit"));
        }
        let (cols, rows) = size.unwrap_or((80, 25));
        let lines = app.render(cols, rows);
        if lines == *shown {
            return Ok(());
        }
        let mut screen = String::from("\x1b[H\x1b[2J");
        screen.push_str(&lines.join("\r\n"));
        let mut out = io::stdout();
        out.write_all(screen.as_bytes())?;
        out.flush()?;
        *shown = lines;
        Ok(())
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
        let enabled = |name| std::env::var(name).as_deref() == Ok("1");
        let mut installer = std::os::sumi::startup::take(sumi_proto::kura::rescue::blank::HANDLE)
            .map(|h| Tree(Handle(h.into_raw_handle())));
        let mut app = App::console(
            cause,
            access,
            enabled("SUMI_RESCUE_CONTROL"),
            enabled("SUMI_RESCUE_NO_POOL"),
        );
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
                    Job::InstallBlank(id) => {
                        let result = rescue::blank::run(&mut Local(tty), installer.as_mut());
                        if matches!(result, Update::Retired(_)) {
                            installer = None;
                        }
                        app.update(id, result);
                        shown.clear();
                    }
                    Job::Export(id) => {
                        let outcome = export::run(&mut Local(tty), export_tree);
                        app.update(id, Update::Done(outcome));
                        shown.clear();
                    }
                    Job::Review(id, selection) => {
                        // Clear the previous list before asking for the
                        // new proof. A change runs only on this thread.
                        if draw(tty, &app, &mut shown).is_err() {
                            return 0;
                        }
                        let update = change::run(&mut Local(tty), selection, open, |ui| {
                            export::run(ui, export_tree)
                        });
                        app.update(id, update);
                        shown.clear();
                    }
                    Job::Prompt(id, read) => {
                        // Remove the previous view, especially the list of
                        // earlier states, before even opening the new tree.
                        if draw(tty, &app, &mut shown).is_err() {
                            return 0;
                        }
                        app.update(id, prompt(read));
                        // The prompt owns the screen during verification.
                        // Redraw even if it ended with the same denial.
                        shown.clear();
                    }
                    Job::Cancel => cancel.store(true, Ordering::Relaxed),
                    Job::None => {}
                }
            }
            while let Ok((id, update)) = rx.try_recv() {
                app.update(id, update);
            }
            if draw(tty, &app, &mut shown).is_err() {
                return 0;
            }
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
