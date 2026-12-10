//! Runs a command line on a copy of the shell and captures its output.
//!
//! The copy shares nothing that matters with the real shell: variables, the
//! working directory and `$?` stay as they were. Used for the `prompt` function
//! and for peek.

use std::io::{BufRead as _, BufReader};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use brush_core::ShellExtensions;
use brush_core::extensions::TaskSpawner as _;
use brush_core::openfiles::{OpenFile, OpenFiles};

/// What a captured run produced.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Captured {
    /// The output, at most the requested number of lines.
    pub text: String,
    /// Whether there was more output than was kept.
    pub truncated: bool,
    /// Whether the run was still going when the time ran out.
    pub timed_out: bool,
    /// The exit status, if it finished.
    pub status: Option<u8>,
}

/// Runs `script` on a copy of `shell`, keeping the first `max_lines` lines of
/// its output. Standard input is the null device. With `merge_stderr`,
/// standard error goes to the same capture. Gives up waiting after `timeout`.
/// With a `tracker`, programs the run started are stopped if it is cut short.
pub async fn capture<SE: ShellExtensions>(
    shell: &brush_core::Shell<SE>,
    script: &str,
    max_lines: usize,
    timeout: Duration,
    merge_stderr: bool,
    tracker: Option<&dyn crate::launcher::ProcessTracker>,
) -> Captured {
    let (reader, writer) = match std::io::pipe() {
        Ok(p) => p,
        Err(e) => {
            return Captured {
                text: format!("fude: cannot capture output: {e}\n"),
                ..Captured::default()
            };
        }
    };
    let writer = Arc::new(writer);

    let mut copy = shell.clone();
    // A run cut short (a peek at `tail -f`) must not leave its programs running.
    copy.options_mut().kill_external_commands_on_drop = true;
    // Mark its launches, so the launcher can stop them when the run is cut short.
    let tracked = tracker.map(|t| (t, t.begin()));
    if let Some((_, id)) = tracked {
        let mut var = brush_core::ShellVariable::new(id.to_string());
        var.export();
        let _ = copy.set_env_global(crate::launcher::PEEK_VAR, var);
    }
    let files = copy.open_files_mut();
    files.set_fd(OpenFiles::STDOUT_FD, OpenFile::PipeWriter(writer.clone()));
    if merge_stderr {
        files.set_fd(OpenFiles::STDERR_FD, OpenFile::PipeWriter(writer.clone()));
    }
    if let Ok(null) = brush_core::openfiles::null() {
        files.set_fd(OpenFiles::STDIN_FD, null);
    }
    drop(writer);

    let script = script.to_owned();
    // The run shares the caller's thread with it (on Sumi the interpreter's, a runtime of
    // one thread), and may outlive this call: one that closed its output early runs on, and
    // one cut short is dropped only at the runtime's next turn (which this call waits for,
    // below). It is counted there, so that the thread hands no stack back under it
    // (`crate::stack`, review I-1 of Task 9).
    let run = tokio::spawn(crate::stack::counted_beside(async move {
        let params = copy.default_exec_params();
        let _ = copy
            .run_string(script, &brush_core::SourceInfo::default(), &params)
            .await;
        copy.last_exit_status()
        // `copy` drops here, closing the shell's end of the pipe.
    }));

    let stop = Arc::new(AtomicBool::new(false));
    let stop_reader = stop.clone();
    // Read on a thread of the shell's spawner: on Sumi one that cannot start is an error
    // (ruling T2-I1), never a panic.
    let read = shell.task_spawner().spawn_blocking(async move {
        let mut text = String::new();
        let mut lines = 0;
        let mut truncated = false;
        let mut r = BufReader::new(reader);
        let mut line = String::new();
        loop {
            line.clear();
            match r.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            if lines == max_lines {
                truncated = true;
                break;
            }
            text.push_str(&line);
            lines += 1;
            if stop_reader.load(Ordering::Relaxed) {
                break;
            }
        }
        // Dropping the reader here makes further writes fail, so a producer
        // that keeps going (`yes`) stops.
        (text, truncated)
    });
    let read = read.await;

    let mut out = Captured::default();
    match within(timeout, read).await {
        Some(Ok((text, truncated))) => {
            out.text = text;
            out.truncated = truncated;
        }
        Some(Err(_)) => {}
        None => {
            stop.store(true, Ordering::Relaxed);
            out.timed_out = true;
        }
    }
    if let Some((t, id)) = tracked {
        t.end(id, out.timed_out || out.truncated);
    }
    if out.timed_out {
        run.abort();
        // The run is dropped at the runtime's next turn: wait for that turn (review of
        // Task 9, N-1), so that the prompt that follows at once does not find the run still
        // counted and keep the thread's stack for it. For a moment only: a run that does not
        // let go at once is left behind, counted, as before.
        let _ = within(Duration::from_millis(500), run).await;
    } else {
        // The output is complete (or cut off); give the run a moment to finish.
        out.status = within(Duration::from_millis(500), run)
            .await
            .and_then(Result::ok);
    }
    out
}

/// Waits for `future` for at most `limit`: its output, or `None` if the time ran out first.
/// tokio's timers on the host; on Sumi, which has no tokio timers, the reactor's (ruling L7).
async fn within<F: Future>(limit: Duration, future: F) -> Option<F::Output> {
    #[cfg(not(target_os = "sumi"))]
    {
        tokio::time::timeout(limit, future).await.ok()
    }
    #[cfg(target_os = "sumi")]
    {
        crate::sumi::reactor::within(limit, future).await
    }
}
