//! A bounded parallel runner for test boots: at most `jobs` tasks at once on scoped std
//! threads, results handed back in order as soon as every task before them is done.
//!
//! The order is the order of submission, except that a task may submit further tasks while it
//! runs ([`Spawner::submit`]): those come right after it (and after the ones it submitted
//! earlier), and are started before any task that comes later. With one job the tasks therefore
//! run one after another in exactly the order their results are reported.

/// Explicit, sequential KuraFS evidence runs. Never part of automatic test discovery.
pub(crate) mod qualification;

use std::cell::Cell;
use std::panic::AssertUnwindSafe;
use std::sync::{Condvar, Mutex};

/// A task: given a [`Spawner`] for tasks of its own, returns its result.
pub type Task<'a, T> = Box<dyn FnOnce(&Spawner<'_, 'a, T>) -> T + Send + 'a>;

enum State<'a, T> {
    Pending(Task<'a, T>),
    Running,
    Done(Result<T, String>),
    Reported,
}

struct Slot<'a, T> {
    id: usize,
    state: State<'a, T>,
}

struct Inner<'a, T> {
    /// In report order.
    slots: Vec<Slot<'a, T>>,
    /// The next id a slot gets.
    next_id: usize,
}

impl<'a, T> Inner<'a, T> {
    fn add(&mut self, at: usize, task: Task<'a, T>) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        self.slots.insert(
            at,
            Slot {
                id,
                state: State::Pending(task),
            },
        );
        id
    }

    fn position(&self, id: usize) -> usize {
        self.slots
            .iter()
            .position(|s| s.id == id)
            .expect("a running task's slot stays until it is reported")
    }

    /// Whether any task is still to start or running.
    fn busy(&self) -> bool {
        self.slots
            .iter()
            .any(|s| matches!(s.state, State::Pending(_) | State::Running))
    }
}

struct Shared<'a, T> {
    inner: Mutex<Inner<'a, T>>,
    /// Signalled whenever a slot is added or changes state.
    changed: Condvar,
}

/// Lets a running task submit tasks that come right after it.
pub struct Spawner<'s, 'a, T> {
    shared: &'s Shared<'a, T>,
    /// The slot the next submitted task goes after: the task's own, then its last child's.
    after: Cell<usize>,
}

impl<'a, T> Spawner<'_, 'a, T> {
    /// Submits `task`, to be reported right after the submitting task and the tasks it
    /// submitted before.
    pub fn submit(&self, task: Task<'a, T>) {
        let mut inner = self.shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        let at = inner.position(self.after.get()) + 1;
        let id = inner.add(at, task);
        self.after.set(id);
        drop(inner);
        self.shared.changed.notify_all();
    }
}

/// The text of a panic's payload.
fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "(no message)".to_owned()
    }
}

/// One worker: runs the first task still to start until none is left and none is running
/// (a running one may yet submit more).
fn work<'a, T>(shared: &Shared<'a, T>) {
    loop {
        let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        let (id, task) = loop {
            let next = inner
                .slots
                .iter_mut()
                .find(|s| matches!(s.state, State::Pending(_)));
            if let Some(slot) = next {
                let State::Pending(task) = std::mem::replace(&mut slot.state, State::Running)
                else {
                    unreachable!("matched as pending");
                };
                break (slot.id, task);
            }
            if !inner.busy() {
                return;
            }
            inner = shared
                .changed
                .wait(inner)
                .unwrap_or_else(|e| e.into_inner());
        };
        drop(inner);
        let spawner = Spawner {
            shared,
            after: Cell::new(id),
        };
        let result = std::panic::catch_unwind(AssertUnwindSafe(|| task(&spawner)))
            .map_err(|payload| format!("panicked: {}", panic_message(&*payload)));
        let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
        let at = inner.position(id);
        inner.slots[at].state = State::Done(result);
        drop(inner);
        shared.changed.notify_all();
    }
}

/// Runs `tasks` (and any they submit) on at most `jobs` threads at once, and calls `report`
/// on the calling thread with each result in order, as soon as it and every result before it
/// are in. A task that panics is reported as `Err` with the panic's message; the others run
/// on. Returns once every task has run and been reported.
pub fn run<'a, T: Send>(
    jobs: usize,
    tasks: Vec<Task<'a, T>>,
    mut report: impl FnMut(Result<T, String>),
) {
    let mut inner = Inner {
        slots: Vec::new(),
        next_id: 0,
    };
    for task in tasks {
        let at = inner.slots.len();
        inner.add(at, task);
    }
    let shared = Shared {
        inner: Mutex::new(inner),
        changed: Condvar::new(),
    };
    std::thread::scope(|scope| {
        for _ in 0..jobs.max(1) {
            scope.spawn(|| work(&shared));
        }
        let mut next = 0;
        loop {
            let mut inner = shared.inner.lock().unwrap_or_else(|e| e.into_inner());
            let result = loop {
                match inner.slots.get_mut(next) {
                    None => return,
                    Some(slot) if matches!(slot.state, State::Done(_)) => {
                        let State::Done(result) =
                            std::mem::replace(&mut slot.state, State::Reported)
                        else {
                            unreachable!("matched as done");
                        };
                        break result;
                    }
                    Some(_) => {
                        inner = shared
                            .changed
                            .wait(inner)
                            .unwrap_or_else(|e| e.into_inner());
                    }
                }
            };
            drop(inner);
            next += 1;
            report(result);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    /// A task that records how many tasks run at once (the most in `peak`) and returns `n`.
    /// It first waits (at most 10 s) until `gather` tasks run at once, counting itself.
    fn counted<'a>(
        n: u32,
        now: &'a AtomicUsize,
        peak: &'a AtomicUsize,
        ms: u64,
        gather: usize,
    ) -> Task<'a, u32> {
        Box::new(move |_| {
            let running = now.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(running, Ordering::SeqCst);
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while now.load(Ordering::SeqCst) < gather && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            std::thread::sleep(Duration::from_millis(ms));
            now.fetch_sub(1, Ordering::SeqCst);
            n
        })
    }

    #[test]
    fn never_more_than_jobs_at_once_and_results_in_order() {
        for jobs in [1, 2, 3] {
            let now = AtomicUsize::new(0);
            let peak = AtomicUsize::new(0);
            // Later tasks finish first: results still come back in submission order. The
            // first `jobs` tasks wait until all of them run, so the runner must start that
            // many at once (on a loaded host too); `peak` then shows it starts no more.
            let tasks = (0..8u32)
                .map(|n| {
                    let gather = if (n as usize) < jobs { jobs } else { 0 };
                    counted(n, &now, &peak, 40 - 4 * u64::from(n), gather)
                })
                .collect();
            let mut got = Vec::new();
            run(jobs, tasks, |r| got.push(r.unwrap()));
            assert_eq!(got, (0..8).collect::<Vec<_>>(), "jobs {jobs}");
            assert_eq!(peak.load(Ordering::SeqCst), jobs, "jobs {jobs}");
        }
    }

    #[test]
    fn a_failing_task_does_not_stop_the_others() {
        let tasks: Vec<Task<Result<u32, String>>> = vec![
            Box::new(|_| Ok(1)),
            Box::new(|_| Err("boot failed".into())),
            Box::new(|_| Ok(3)),
        ];
        let mut got = Vec::new();
        run(2, tasks, |r| got.push(r.unwrap()));
        assert_eq!(got, vec![Ok(1), Err("boot failed".into()), Ok(3)]);
    }

    #[test]
    fn a_panicking_task_is_reported_not_swallowed() {
        let tasks: Vec<Task<u32>> = vec![
            Box::new(|_| 1),
            Box::new(|_| panic!("qemu went away")),
            Box::new(|_| 3),
        ];
        let mut got = Vec::new();
        run(2, tasks, |r| got.push(r));
        assert_eq!(got.len(), 3);
        assert_eq!(got[0], Ok(1));
        assert_eq!(got[1], Err("panicked: qemu went away".into()));
        assert_eq!(got[2], Ok(3));
    }

    #[test]
    fn submitted_tasks_come_right_after_their_parent() {
        for jobs in [1, 3] {
            let started = Mutex::new(Vec::new());
            let start = |n: u32| started.lock().unwrap().push(n);
            let tasks: Vec<Task<u32>> = vec![
                Box::new(|_| {
                    start(0);
                    0
                }),
                Box::new(|s| {
                    start(1);
                    for n in [10, 11, 12] {
                        s.submit(Box::new(move |_| {
                            start(n);
                            n
                        }));
                    }
                    1
                }),
                Box::new(|_| {
                    start(2);
                    2
                }),
            ];
            let mut got = Vec::new();
            run(jobs, tasks, |r| got.push(r.unwrap()));
            assert_eq!(got, vec![0, 1, 10, 11, 12, 2], "jobs {jobs}");
            if jobs == 1 {
                // One job: run in exactly the order reported.
                assert_eq!(*started.lock().unwrap(), vec![0, 1, 10, 11, 12, 2]);
            }
        }
    }

    #[test]
    fn results_are_reported_before_later_tasks_finish() {
        // Task 0 is reported while task 1 still runs: task 1 waits until it has been.
        let reported = AtomicUsize::new(0);
        let tasks: Vec<Task<u32>> = vec![
            Box::new(|_| 0),
            Box::new(|_| {
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                while reported.load(Ordering::SeqCst) == 0 {
                    assert!(std::time::Instant::now() < deadline, "task 0 not reported");
                    std::thread::sleep(Duration::from_millis(5));
                }
                1
            }),
        ];
        let mut got = Vec::new();
        run(2, tasks, |r| {
            got.push(r.unwrap());
            reported.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(got, vec![0, 1]);
    }
}
