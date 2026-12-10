//! The thread Fude's line editor runs on, on Sumi (phase 7.5b Task 7; spec §5.3).
//!
//! reedline's read does not return until a line is entered, and it calls back for hints,
//! colours and completions while it reads. On the host the shell's runtime has threads to
//! spare for that; on Sumi it has one, the interpreter's, which must go on turning while a
//! line is read: the tasks a completion starts run on it. So the editor has a thread of its
//! own, and the interpreter's thread only waits for what it read
//! ([`EditorThread::read`], a `tokio::sync::oneshot`), holding no lock on the shell.
//!
//! - **The runtime.** The thread enters the interpreter's runtime (its handle, given at the
//!   start), so reedline's callbacks reach the shell with `Handle::block_on` on this thread
//!   (`crate::editor::with_shell`, `crate::editor::block_on`): the future is polled here, and
//!   what it spawns runs on the interpreter's thread. Nothing here puts a future of its own on
//!   that runtime (`Handle::spawn`); the one thing that does while a line is read, a run of
//!   `crate::capture`, counts itself there (`crate::stack::counted_beside`).
//! - **Its stack** is the interpreter's size ([`super::INTERPRETER_STACK`], fill-on-touch): a
//!   completion or a hint may run a shell function, nested as deep as the cap allows, on this
//!   thread, and each call notes its depth here (`crate::tasks`'s `room_for_call`, which
//!   brush calls on the calling thread, with the session's room checked as on any thread).
//!   The thread lives as long as the shell, so it hands its stack back itself
//!   (`crate::stack::settle`) after each read: there it is shallow, and nothing waits on it,
//!   for every future it polled was run to its end by `block_on` before the read returned
//!   (no counted task is ever live on this thread).
//! - **Programs a completion or a hint starts** are background work
//!   (`crate::tasks::set_background`): the launcher opens no console job for them and puts
//!   nothing in front, so the shell's own job stays in front while a line is read. A peek is
//!   not this thread's: the interpreter's thread runs it, as a command line of its own
//!   (`crate::editor::ReedlineBackend`'s hooks).
//! - **The terminal** is `std::os::sumi::terminal::current()`, the shell's own job, which
//!   crossterm's Sumi backend sets raw for each read and reads the keys of
//!   (`third_party/crossterm/SUMI.md`). This thread is the one reader of the job's key input
//!   while a line is read, and the only one that takes crossterm's locks.

use std::io;
use std::sync::mpsc;

use tokio::sync::oneshot;

use crate::editor::{Engine, FudePrompt, Read};

/// One read asked of the thread: the prompt to show, and where what it read goes.
struct Request {
    prompt: FudePrompt,
    reply: oneshot::Sender<Read>,
}

/// The editor's thread: reedline, reading when asked.
pub struct EditorThread {
    requests: mpsc::Sender<Request>,
}

impl EditorThread {
    /// Starts the thread with `editor`; its callbacks reach the shell through `handle`, the
    /// interpreter's runtime. The thread ends when the `EditorThread` is dropped.
    ///
    /// # Errors
    ///
    /// If the thread cannot start (the session has no memory for it).
    pub fn start(editor: Engine, handle: tokio::runtime::Handle) -> io::Result<Self> {
        let (requests, asked) = mpsc::channel::<Request>();
        std::thread::Builder::new()
            .name("fude-editor".into())
            .stack_size(super::INTERPRETER_STACK)
            .spawn(move || {
                let _runtime = handle.enter();
                // What a completion or a hint starts while a line is read never takes the
                // terminal's front from the shell's own job, where the editor reads.
                crate::tasks::set_background();
                let mut editor = editor;
                while let Ok(request) = asked.recv() {
                    let read = editor.read(&request.prompt);
                    // The interpreter's thread is gone only when the shell is ending.
                    let _ = request.reply.send(read);
                    // Shallow again, nothing waiting on this thread: what a completion's
                    // function calls touched goes back to the system.
                    let _ = crate::stack::settle();
                }
            })?;
        Ok(Self { requests })
    }

    /// Reads a line with `prompt` on the editor's thread: what it read.
    ///
    /// # Errors
    ///
    /// If the thread has ended.
    pub async fn read(&self, prompt: FudePrompt) -> io::Result<Read> {
        let gone = || io::Error::other("the editor's thread ended");
        let (reply, read) = oneshot::channel();
        self.requests
            .send(Request { prompt, reply })
            .map_err(|_| gone())?;
        read.await.map_err(|_| gone())
    }
}
