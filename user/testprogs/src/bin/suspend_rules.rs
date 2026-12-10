//! Exercises job suspend tokens through the system calls (plan 7a Task 8, invariant J12): a
//! `counter` in a child job J moves; `job_suspend(J)` stops it (read twice 50 ms apart, it is
//! still) and closing the token lets it move again; with two tokens closing one leaves it
//! still and closing both resumes it; a duplicate of a token is the same token (closing the
//! duplicate alone resumes nothing); a job handle without `MANAGE` is `AccessDenied`, anything
//! else `WrongType`, a closed handle `BadHandle`; a child job J2 made while J is suspended
//! starts suspended (its new process does not run until J's token closes); a killed job is
//! `Invalid`. Exits with 0 if every rule held, otherwise with the number of the first check
//! that failed (one number per check; 100 and up: the setup).
//!
//! Its bootstrap passes `debug_log`, `job` (an empty job of the test's own, with `MANAGE`,
//! `SPAWN` and `DUPLICATE`) and `elf` (a memory object holding `counter`).
#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU64, Ordering};

use sumi_rt::{
    Error, Handle, JOB_RIGHTS, JobLimits, MAP_WRITE, SIG_EXITED, SIG_SIGNALED,
    SUSPEND_TOKEN_RIGHTS, WAIT_FOREVER, bootstrap, deadline_after, debug_write, handle_close,
    handle_duplicate, job_create, job_kill, job_suspend, rights, spawn, timer_create, timer_set,
    vm::map_anywhere, vmo_create, wait_one,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return Err($n);
        }
    };
}

/// How long the counter must stay still to count as stopped: read twice this far apart, the
/// first read this long after the suspend.
const STILL_NS: u64 = 50_000_000;

/// How long a counter that should move may take to: long, for TCG.
const MOVE_NS: u64 = 10_000_000_000;

/// The rights a counter gets its memory object with.
const COUNTER_RIGHTS: u32 = rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER;

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(log), Some(job), Some(elf)) =
        (boot.take("debug_log"), boot.take("job"), boot.take("elf"))
    else {
        return 100;
    };
    let Ok(timer) = timer_create() else {
        return 101;
    };
    let rules = Rules { job, elf, timer };
    match rules.run() {
        Ok(()) => {
            let _ = debug_write(log, "rules held");
            0
        }
        Err(n) => n,
    }
}

struct Rules {
    job: Handle,
    elf: Handle,
    timer: Handle,
}

/// A counter's word, in a page of its own mapped here.
struct Word(&'static AtomicU64, Handle);

impl Word {
    /// A new page, mapped here; `None` if that fails.
    fn new() -> Option<Word> {
        let vmo = vmo_create(4096).ok()?;
        let addr = map_anywhere(vmo, 4096, MAP_WRITE).ok()?;
        // SAFETY: `addr` starts a writable page mapping this process keeps for its whole life;
        // the counter touches the word only atomically.
        Some(Word(unsafe { AtomicU64::from_ptr(addr as *mut u64) }, vmo))
    }

    fn get(&self) -> u64 {
        // Relaxed: only whether it moves matters.
        self.0.load(Ordering::Relaxed)
    }
}

impl Rules {
    fn sleep(&self, ns: u64) {
        let _ = timer_set(self.timer, deadline_after(ns));
        let _ = wait_one(self.timer, SIG_SIGNALED, WAIT_FOREVER);
    }

    /// Whether `word` moves within [`MOVE_NS`].
    fn moves(&self, word: &Word) -> bool {
        let from = word.get();
        let give_up = deadline_after(MOVE_NS);
        while sumi_rt::clock_get() < give_up {
            self.sleep(1_000_000);
            if word.get() != from {
                return true;
            }
        }
        false
    }

    /// Whether `word` is still: [`STILL_NS`] from now it reads the same as [`STILL_NS`] later.
    fn still(&self, word: &Word) -> bool {
        self.sleep(STILL_NS);
        let first = word.get();
        self.sleep(STILL_NS);
        word.get() == first
    }

    /// Starts `counter` in `job` on `word`'s page; its process handle.
    fn counter(&self, job: Handle, word: &Word) -> Option<Handle> {
        let page = handle_duplicate(word.1, COUNTER_RIGHTS).ok()?;
        match spawn(
            job,
            self.elf,
            None,
            &[page],
            b"counter\0",
            "counter",
            None,
            &[],
        ) {
            Ok((_, process)) => Some(process),
            Err(_) => {
                let _ = handle_close(page);
                None
            }
        }
    }

    fn run(&self) -> Result<(), i64> {
        let word = Word::new().ok_or(102)?;
        let j = job_create(self.job, &JobLimits::UNLIMITED, 0).map_err(|_| 103)?;
        let first = self.counter(j, &word).ok_or(104)?;
        check!(1, self.moves(&word));

        // One token: still while it is open, moving once it is closed.
        let token = job_suspend(j);
        check!(2, token.is_ok());
        let token = token.unwrap_or(Handle(0));
        check!(3, self.still(&word));
        check!(4, handle_close(token) == Ok(()));
        check!(5, self.moves(&word));

        // Two tokens: closing one leaves it still, closing both resumes it.
        let (Ok(a), Ok(b)) = (job_suspend(j), job_suspend(j)) else {
            return Err(6);
        };
        check!(7, self.still(&word));
        check!(8, handle_close(a) == Ok(()));
        check!(9, self.still(&word));
        check!(10, handle_close(b) == Ok(()));
        check!(11, self.moves(&word));

        // A duplicate is the same token: closing it alone resumes nothing.
        let token = job_suspend(j).map_err(|_| 12)?;
        let copy = handle_duplicate(token, SUSPEND_TOKEN_RIGHTS);
        check!(13, copy.is_ok());
        check!(14, self.still(&word));
        check!(15, handle_close(copy.unwrap_or(Handle(0))) == Ok(()));
        check!(16, self.still(&word));
        check!(17, handle_close(token) == Ok(()));
        check!(18, self.moves(&word));

        // The handle: without MANAGE AccessDenied; not a job WrongType; closed BadHandle.
        let unmanaged = handle_duplicate(j, JOB_RIGHTS & !rights::MANAGE).map_err(|_| 19)?;
        check!(20, job_suspend(unmanaged) == Err(Error::AccessDenied));
        check!(21, job_suspend(word.1) == Err(Error::WrongType));
        check!(22, job_suspend(self.timer) == Err(Error::WrongType));
        check!(23, handle_close(unmanaged) == Ok(()));
        check!(24, job_suspend(unmanaged) == Err(Error::BadHandle));
        // Nothing was suspended by the refusals.
        check!(25, self.moves(&word));

        // A child job made while J is suspended starts suspended: its new process does not
        // run until J's token closes.
        let late = Word::new().ok_or(105)?;
        let token = job_suspend(j).map_err(|_| 26)?;
        let j2 = job_create(j, &JobLimits::UNLIMITED, 0).map_err(|_| 27)?;
        let second = self.counter(j2, &late).ok_or(28)?;
        self.sleep(2 * STILL_NS);
        check!(29, late.get() == 0);
        check!(30, self.still(&word));
        check!(31, late.get() == 0);
        check!(32, handle_close(token) == Ok(()));
        check!(33, self.moves(&late));
        check!(34, self.moves(&word));

        // A killed job cannot be suspended; the kill ends both counters.
        check!(35, job_kill(j) == Ok(()));
        check!(36, job_suspend(j) == Err(Error::Invalid));
        check!(37, job_suspend(j2) == Err(Error::Invalid));
        for process in [first, second] {
            check!(
                38,
                wait_one(process, SIG_EXITED, deadline_after(MOVE_NS)).is_ok()
            );
            let _ = handle_close(process);
        }
        for h in [j, j2, word.1, late.1] {
            let _ = handle_close(h);
        }
        Ok(())
    }
}
