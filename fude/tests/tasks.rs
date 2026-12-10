//! Fude's task spawner (plan 7e Task 2 fix round 1): a thread that cannot start fails the
//! command, never the shell (ruling T2-I1); a concurrent task runs while the interpreter's
//! thread blocks, as it does in the editor's read (ruling T2-I2).

use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use brush_core::extensions::{
    DefaultErrorFormatter, DefaultProcessLauncher, ShellExtensionsImpl, TaskSpawner as _,
};
use brush_core::openfiles::{OpenFile, OpenFiles};
use fude::tasks::{StdThreads, ThreadSpawner, Threads};
use fude::{ShellOptions, build_shell};

/// Threads on a system with no memory for another: none starts.
#[derive(Clone, Copy, Default)]
struct NoThreads;

impl Threads for NoThreads {
    fn start(_: &str, _: usize, _: Box<dyn FnOnce() + Send>) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::OutOfMemory))
    }

    fn background() -> &'static Mutex<Option<tokio::runtime::Handle>> {
        static BACKGROUND: Mutex<Option<tokio::runtime::Handle>> = Mutex::new(None);
        &BACKGROUND
    }
}

/// A shell whose threads never start.
type Starved =
    ShellExtensionsImpl<DefaultErrorFormatter, DefaultProcessLauncher, ThreadSpawner<NoThreads>>;

/// A shell with Fude's spawner, as on Sumi.
type Threaded =
    ShellExtensionsImpl<DefaultErrorFormatter, DefaultProcessLauncher, ThreadSpawner<StdThreads>>;

async fn shell<SE>() -> brush_core::Shell<SE>
where
    SE: brush_core::ShellExtensions<ProcessLauncher = DefaultProcessLauncher>,
{
    build_shell::<SE>(&ShellOptions::default(), DefaultProcessLauncher)
        .await
        .unwrap()
}

/// Runs `script` in `shell`: its status.
async fn run<SE: brush_core::ShellExtensions>(
    shell: &mut brush_core::Shell<SE>,
    script: &str,
) -> u8 {
    let params = shell.default_exec_params();
    let _ = shell
        .run_string(script, &brush_core::SourceInfo::default(), &params)
        .await;
    shell.last_exit_status()
}

/// A runtime like the interpreter's on Sumi: one thread (with the host's I/O driver, which
/// brush's pipes need here).
fn one_thread() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[tokio::test]
async fn a_thread_that_cannot_start_fails_the_command_not_the_shell() {
    let dir = tempfile::tempdir().unwrap();
    let errors = dir.path().join("errors");
    let mut shell = shell::<Starved>().await;
    let file = std::fs::File::create(&errors).unwrap();
    shell
        .open_files_mut()
        .set_fd(OpenFiles::STDERR_FD, OpenFile::File(Arc::new(file)));
    assert_eq!(run(&mut shell, "echo $(echo hi)").await, 1);
    let said = std::fs::read_to_string(&errors).unwrap();
    assert!(said.contains("cannot start: no memory"), "{said:?}");
    // The shell answers the next command.
    assert_eq!(run(&mut shell, "true").await, 0);
}

#[tokio::test]
async fn a_concurrent_task_without_a_thread_is_an_error() {
    let task = ThreadSpawner::<NoThreads>::default().spawn(async { 1 });
    assert!(task.await.is_err());
}

#[test]
fn a_blocking_task_runs_on_a_thread_of_its_own() {
    one_thread().block_on(async {
        let caller = std::thread::current().id();
        let task = ThreadSpawner::<StdThreads>::default()
            .spawn_blocking(async move { std::thread::current().id() != caller })
            .await;
        assert!(task.await.unwrap());
    });
}

#[test]
fn a_concurrent_task_runs_while_the_caller_blocks() {
    one_thread().block_on(async {
        let (tx, rx) = std::sync::mpsc::channel();
        let task = ThreadSpawner::<StdThreads>::default().spawn(async move { tx.send(()).is_ok() });
        // As the editor's read does: this thread waits without yielding to the runtime.
        assert!(
            rx.recv_timeout(Duration::from_secs(5)).is_ok(),
            "the task waited for its caller"
        );
        assert!(task.await.unwrap());
    });
}

#[test]
fn a_background_job_runs_while_the_shell_blocks() {
    one_thread().block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("bg");
        let mut shell = shell::<Threaded>().await;
        let _ = run(&mut shell, &format!("{{ echo bg > {}; }} &", out.display())).await;
        let deadline = Instant::now() + Duration::from_secs(5);
        while std::fs::read_to_string(&out).map_or(true, |s| s != "bg\n") {
            assert!(Instant::now() < deadline, "the job waited for the shell");
            std::thread::sleep(Duration::from_millis(10));
        }
    });
}

#[test]
fn substitutions_nest_on_threads_of_their_own() {
    one_thread().block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        let mut shell = shell::<Threaded>().await;
        let script = format!(
            "f() {{ echo deep; }}; echo $(echo $(f) $(echo ok)) > {}",
            out.display()
        );
        assert_eq!(run(&mut shell, &script).await, 0);
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "deep ok\n");
    });
}

/// Plan 7e Task 3: the background runtime's thread knows it runs background work, and so do the
/// blocking threads its tasks start; the caller's thread and its own blocking threads do not
/// (the Sumi launcher puts only what runs outside the background in front).
#[test]
fn background_work_knows_it_is_in_the_background() {
    one_thread().block_on(async {
        let spawner = ThreadSpawner::<StdThreads>::default();
        assert!(!fude::tasks::in_background());
        let blocking = spawner
            .spawn_blocking(async { fude::tasks::in_background() })
            .await;
        assert!(!blocking.await.unwrap(), "a foreground blocking thread");
        let background = spawner.spawn(async move {
            let inner = spawner
                .spawn_blocking(async { fude::tasks::in_background() })
                .await;
            (fude::tasks::in_background(), inner.await.unwrap())
        });
        assert_eq!(background.await.unwrap(), (true, true));
    });
}

/// Plan 7e Task 3: a thread starts only if the session keeps room for the shell's heap after its
/// start (`HEAP_HEADROOM` frames and `KERNEL_HEADROOM` kernel bytes beside it), so the shell
/// reports a refused substitution and lives on instead of failing an allocation of its own at
/// the edge of its memory (where it aborted in the fude boot). Phase 7.5b Task 3: its stack is
/// fill-on-touch, so only its start is counted (`THREAD_START_FRAMES`), not its 16 MiB.
#[test]
fn a_thread_leaves_room_for_the_heap() {
    use fude::tasks::{HEAP_HEADROOM, KERNEL_HEADROOM, Room, THREAD_START_FRAMES, room_for};

    let room = |frames, kernel_bytes| Room {
        frames,
        kernel_bytes,
    };
    assert!(room_for(room(u64::MAX, u64::MAX)));
    let just = room(THREAD_START_FRAMES + HEAP_HEADROOM, KERNEL_HEADROOM);
    assert!(room_for(just));
    assert!(!room_for(room(
        THREAD_START_FRAMES + HEAP_HEADROOM - 1,
        u64::MAX
    )));
    assert!(!room_for(room(u64::MAX, KERNEL_HEADROOM - 1)));
    assert!(!room_for(room(0, 0)));
    // Far less than the stack: a start is not its stack.
    assert!(THREAD_START_FRAMES < (fude::tasks::THREAD_STACK as u64 / 4096) / 64);
}

/// Ruling T3c-C2 (Task 2 re-review N1): the spawner joins the threads that have ended before it
/// measures the room for the next, so their stacks count as free. Sumi's `std` frees a detached
/// thread's stack only once a later thread starts, after the room check: a session whose room
/// held only dead threads refused the next substitution. Here the room is what a session of
/// room for one thread leaves beside the threads not yet joined.
#[test]
fn ended_threads_are_joined_and_their_room_counted_free() {
    use fude::tasks::{
        HEAP_HEADROOM, KERNEL_HEADROOM, Room, Started, THREAD_STACK, THREAD_START_FRAMES,
    };

    // What each unjoined thread holds, here (the test's own count): a start's worth. A
    // stand-in: on Sumi an ended thread holds the pages of its stack it touched until it is
    // joined, more or less than this; the rule under test is that the join comes before the
    // room is measured, whatever the amount.
    let stack_frames = THREAD_START_FRAMES;
    let started = Started::new();
    let room = || {
        let held = started.unjoined() as u64 * stack_frames;
        Some(Room {
            frames: (stack_frames + HEAP_HEADROOM).saturating_sub(held),
            kernel_bytes: KERNEL_HEADROOM,
        })
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let first = tx.clone();
    let body: Box<dyn FnOnce() + Send> = Box::new(move || first.send("first").unwrap());
    started.start("first", THREAD_STACK, body, room).unwrap();
    assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok("first"));
    let deadline = Instant::now() + Duration::from_secs(10);
    while started.ended() == 0 {
        assert!(Instant::now() < deadline, "the first thread never ended");
        std::thread::sleep(Duration::from_millis(1));
    }

    // The first thread has ended: joined, its room is the second's.
    let body: Box<dyn FnOnce() + Send> = Box::new(move || tx.send("second").unwrap());
    started
        .start("second", THREAD_STACK, body, room)
        .expect("the ended thread's room counts as free");
    assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok("second"));
    assert_eq!(started.unjoined(), 1, "the first thread is joined");

    // A thread still running keeps its room: the third is refused.
    let (hold, held) = std::sync::mpsc::channel::<()>();
    let deadline = Instant::now() + Duration::from_secs(10);
    while started.ended() == 0 {
        assert!(Instant::now() < deadline, "the second thread never ended");
        std::thread::sleep(Duration::from_millis(1));
    }
    let body: Box<dyn FnOnce() + Send> = Box::new(move || {
        let _ = held.recv();
    });
    started.start("third", THREAD_STACK, body, room).unwrap();
    let body: Box<dyn FnOnce() + Send> = Box::new(|| {});
    let refused = started.start("fourth", THREAD_STACK, body, room);
    assert_eq!(
        refused.map_err(|e| e.kind()),
        Err(io::ErrorKind::OutOfMemory),
        "a running thread's room is in use"
    );
    drop(hold);
    let deadline = Instant::now() + Duration::from_secs(10);
    while started.join_ended() == 0 {
        assert!(Instant::now() < deadline, "the third thread never ended");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(started.unjoined(), 0);
}

/// Phase 7.5b Task 3: a task thread's stack is fill-on-touch, so nested substitutions no longer
/// stop where the session's memory ends at a thread's start; past the session's budget a touch
/// would kill the shell. The spawner counts how deep its threads nest (each `$( )` one level,
/// started from the thread of the level around it) and refuses a thread past
/// `SUBSTITUTION_DEPTH_MAX`, failing that command (`cannot start: substitutions nested too
/// deep`), never the shell. Nested through a function (brush's parser takes 32 nested in one
/// word at most): `$(n K)` runs `n` on K + 1 nested threads.
#[test]
fn substitution_depth_refused_past_the_cap() {
    use fude::tasks::SUBSTITUTION_DEPTH_MAX;

    const N: &str = "n() { if [ $1 -gt 0 ]; then echo $(n $(($1-1))); else echo ok; fi; }";
    one_thread().block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        let errors = dir.path().join("errors");
        let mut shell = shell::<Threaded>().await;
        let file = std::fs::File::create(&errors).unwrap();
        shell
            .open_files_mut()
            .set_fd(OpenFiles::STDERR_FD, OpenFile::File(Arc::new(file)));
        let said = || std::fs::read_to_string(&errors).unwrap();
        assert_eq!(run(&mut shell, N).await, 0);

        // At the cap: runs.
        let levels = SUBSTITUTION_DEPTH_MAX - 1;
        let script = format!("echo nested $(n {levels}) > {}", out.display());
        assert_eq!(run(&mut shell, &script).await, 0, "{:?}", said());
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "nested ok\n");
        assert_eq!(said(), "");

        // One past it: the innermost thread is refused, and the command says why.
        let script = format!("echo nested $(n {}) > {}", levels + 1, out.display());
        let _ = run(&mut shell, &script).await;
        assert!(
            said().contains("error: i/o error: cannot start: substitutions nested too deep"),
            "{:?}",
            said()
        );
        // The shell answers the next command, whose threads start at the top again.
        let script = format!("echo nested $(n 2) > {}", out.display());
        assert_eq!(run(&mut shell, &script).await, 0);
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "nested ok\n");
    });
}

/// Threads whose shared budget has `ROOM` frames left (and kernel heap to spare): they start as
/// `std`'s, detached.
#[derive(Clone, Copy, Default)]
struct Budgeted;

/// [`Budgeted`]'s frames left.
static ROOM: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);

impl Threads for Budgeted {
    fn start(name: &str, stack: usize, body: Box<dyn FnOnce() + Send>) -> io::Result<()> {
        std::thread::Builder::new()
            .name(name.into())
            .stack_size(stack)
            .spawn(body)
            .map(drop)
    }

    fn background() -> &'static Mutex<Option<tokio::runtime::Handle>> {
        static BACKGROUND: Mutex<Option<tokio::runtime::Handle>> = Mutex::new(None);
        &BACKGROUND
    }

    fn room() -> Option<fude::tasks::Room> {
        Some(fude::tasks::Room {
            frames: ROOM.load(std::sync::atomic::Ordering::Relaxed),
            kernel_bytes: u64::MAX,
        })
    }
}

/// A shell whose threads share [`ROOM`].
type Budget =
    ShellExtensionsImpl<DefaultErrorFormatter, DefaultProcessLauncher, ThreadSpawner<Budgeted>>;

/// A shell function call is entered only with `CALL_HEADROOM` frames and `KERNEL_HEADROOM`
/// kernel bytes left (phase 7.5b Task 3 fix round 1, review I-1).
#[test]
fn a_call_leaves_room_for_the_others() {
    use fude::tasks::{CALL_HEADROOM, HEAP_HEADROOM, KERNEL_HEADROOM, Room, room_for_call};

    let room = |frames, kernel_bytes| Room {
        frames,
        kernel_bytes,
    };
    assert!(room_for_call(room(u64::MAX, u64::MAX)));
    assert!(room_for_call(room(CALL_HEADROOM, KERNEL_HEADROOM)));
    assert!(!room_for_call(room(CALL_HEADROOM - 1, u64::MAX)));
    assert!(!room_for_call(room(u64::MAX, KERNEL_HEADROOM - 1)));
    // A call leaves the heap's headroom and more: a thread that just started may not call.
    assert!(!room_for_call(room(HEAP_HEADROOM, u64::MAX)));
}

/// Review I-1: a shell function call the session has no room for fails its command (status 1,
/// `function call refused: …`), on the interpreter's thread and on a pipeline stage's alike,
/// and the shell answers the next command. On Sumi the room is the session's, which every
/// thread's touched stack is paid from; the depth cap bounds only one chain of calls.
#[test]
fn a_call_without_room_fails_its_command_not_the_shell() {
    use fude::tasks::CALL_HEADROOM;
    use std::sync::atomic::Ordering::Relaxed;

    const REFUSED: &str = "error: function call refused: no room in the session's memory";
    one_thread().block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        let errors = dir.path().join("errors");
        let mut shell = shell::<Budget>().await;
        let file = std::fs::File::create(&errors).unwrap();
        shell
            .open_files_mut()
            .set_fd(OpenFiles::STDERR_FD, OpenFile::File(Arc::new(file)));
        let said = || std::fs::read_to_string(&errors).unwrap();
        assert_eq!(run(&mut shell, "f() { echo called; }").await, 0);

        // Room: the call runs.
        ROOM.store(CALL_HEADROOM, Relaxed);
        let script = format!("f > {}", out.display());
        assert_eq!(run(&mut shell, &script).await, 0, "{:?}", said());
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "called\n");

        // No room: refused on the interpreter's thread, and on a pipeline stage's.
        ROOM.store(CALL_HEADROOM - 1, Relaxed);
        assert_eq!(run(&mut shell, "f").await, 1);
        assert_eq!(said().matches(REFUSED).count(), 1, "{:?}", said());
        let script = format!("echo x | f > {}", out.display());
        assert_eq!(run(&mut shell, &script).await, 1);
        assert_eq!(said().matches(REFUSED).count(), 2, "{:?}", said());

        // The shell answers the next command; with room again, the call runs.
        let script = format!("echo alive > {}", out.display());
        assert_eq!(run(&mut shell, &script).await, 0);
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "alive\n");
        ROOM.store(u64::MAX, Relaxed);
        let script = format!("f > {}", out.display());
        assert_eq!(run(&mut shell, &script).await, 0);
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "called\n");
    });
}

/// Threads that have `STACK_LEFT` bytes of stack left below them (and a budget with room to
/// spare): they start as `std`'s, detached.
#[derive(Clone, Copy, Default)]
struct Shallow;

/// [`Shallow`]'s stack left.
static STACK_LEFT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(usize::MAX);

impl Threads for Shallow {
    fn start(name: &str, stack: usize, body: Box<dyn FnOnce() + Send>) -> io::Result<()> {
        std::thread::Builder::new()
            .name(name.into())
            .stack_size(stack)
            .spawn(body)
            .map(drop)
    }

    fn background() -> &'static Mutex<Option<tokio::runtime::Handle>> {
        static BACKGROUND: Mutex<Option<tokio::runtime::Handle>> = Mutex::new(None);
        &BACKGROUND
    }

    fn stack_left() -> Option<usize> {
        Some(STACK_LEFT.load(std::sync::atomic::Ordering::Relaxed))
    }
}

/// A shell whose threads have [`STACK_LEFT`] of their stacks left.
type OnShallow =
    ShellExtensionsImpl<DefaultErrorFormatter, DefaultProcessLauncher, ThreadSpawner<Shallow>>;

/// A shell function call is entered only with `STACK_HEADROOM` of the calling thread's stack
/// left below it (the final review's I-2).
#[test]
fn a_call_leaves_room_on_its_stack() {
    use fude::tasks::{STACK_HEADROOM, stack_room_for_call};

    assert_eq!(STACK_HEADROOM, 1 << 20);
    assert!(stack_room_for_call(usize::MAX));
    assert!(stack_room_for_call(STACK_HEADROOM));
    assert!(!stack_room_for_call(STACK_HEADROOM - 1));
    assert!(!stack_room_for_call(0));
}

/// Review I-2 (the final review): a shell function call entered with under `STACK_HEADROOM`
/// of its thread's stack left fails its command (status 1, `function call refused: …`), on
/// the interpreter's thread and on a pipeline stage's alike, and the shell answers the next
/// command. The depth cap counts calls, not what a call's body takes of the stack: a function
/// whose call to itself sits inside compound commands reaches the stack's end before the cap.
#[test]
fn a_call_near_its_stacks_end_fails_its_command_not_the_shell() {
    use fude::tasks::STACK_HEADROOM;
    use std::sync::atomic::Ordering::Relaxed;

    const REFUSED: &str = "error: function call refused: no room left on the stack";
    one_thread().block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        let errors = dir.path().join("errors");
        let mut shell = shell::<OnShallow>().await;
        let file = std::fs::File::create(&errors).unwrap();
        shell
            .open_files_mut()
            .set_fd(OpenFiles::STDERR_FD, OpenFile::File(Arc::new(file)));
        let said = || std::fs::read_to_string(&errors).unwrap();
        assert_eq!(run(&mut shell, "f() { echo called; }").await, 0);

        // Room: the call runs.
        STACK_LEFT.store(STACK_HEADROOM, Relaxed);
        let script = format!("f > {}", out.display());
        assert_eq!(run(&mut shell, &script).await, 0, "{:?}", said());
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "called\n");

        // Under the headroom: refused on the interpreter's thread, and on a pipeline stage's.
        STACK_LEFT.store(STACK_HEADROOM - 1, Relaxed);
        assert_eq!(run(&mut shell, "f").await, 1);
        assert_eq!(said().matches(REFUSED).count(), 1, "{:?}", said());
        let script = format!("echo x | f > {}", out.display());
        assert_eq!(run(&mut shell, &script).await, 1);
        assert_eq!(said().matches(REFUSED).count(), 2, "{:?}", said());

        // The shell answers the next command; with room again, the call runs.
        let script = format!("echo alive > {}", out.display());
        assert_eq!(run(&mut shell, &script).await, 0);
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "alive\n");
        STACK_LEFT.store(usize::MAX, Relaxed);
        let script = format!("f > {}", out.display());
        assert_eq!(run(&mut shell, &script).await, 0);
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "called\n");
    });
}
