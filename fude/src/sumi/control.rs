//! brush's job-control hook for Fude's Sumi launcher (plan 7e Task 3; Sumi patches 2, 5):
//! what brush asks of the processes the launcher started (`fg`, `bg`, `jobs`, `kill`, `wait`,
//! the stops Ctrl+Z makes) and of the terminal (the shell itself back in front).
//!
//! - Stops: Ctrl+Z ([`Launcher::key`]) reports **every** process of the suspended pipeline
//!   stopped, once each ([`JobControl::take_stop`]); a continue or a kill drops the pending
//!   stops of the processes it reaches (patch 5's contract).
//! - `fg` is [`JobControl::move_to_foreground`] then [`JobControl::continue_processes`]: the
//!   pipeline's console job in front (`SET_FOREGROUND`), its saved modes set (`SET_MODES`),
//!   then its suspend token closed (ruling L12's order). `bg` is the continue alone: the token
//!   closes and the pipeline stays behind.
//! - `kill` ends the pipeline's job (or the one process, by pid) and reports 128 + the signal's
//!   number; `STOP`, `TSTP`, `TTIN` and `TTOU` suspend it as Ctrl+Z does (the terminal stays
//!   where it is), `CONT` continues it.
//! - The shell back in front (`move_to_foreground(None)`, after each pipeline): the run's
//!   console job if a command line runs, else the shell's own.
//! - The terminal's echo (`read -s`; brush patch 11, ruling F-I1): the run's console job's,
//!   the one a builtin reads ([`super::launcher::ConsoleInput`]), opened if no command line
//!   runs; its other modes are kept, so the console keeps the line cooked and marks it typed
//!   unseen. Without a terminal of its own the shell has no echo to turn off, and `read -s`
//!   refuses.

use brush_core::jobcontrol::{JobControl, JobTarget, Notification};
use brush_core::traps::TrapSignal;

use super::launcher::{ChildCtl as _, Inner, Launcher, Pid, Spawner, State};

impl<S: Spawner> Launcher<S> {
    /// The hook to install with `brush_core::jobcontrol::set_job_control`.
    #[must_use]
    pub fn control(&self) -> std::sync::Arc<dyn JobControl> {
        self.inner.clone()
    }
}

/// `target`'s pipeline: a group by its leader, a process by its pid.
fn group_of<S: Spawner>(state: &State<S>, target: JobTarget) -> Option<u64> {
    match target {
        JobTarget::Group(pgid) => state
            .leaders
            .get(&pgid)
            .copied()
            .or_else(|| state.member_of.get(&pgid).copied()),
        JobTarget::Process(pid) => state.member_of.get(&pid).copied(),
    }
}

fn no_such(target: JobTarget) -> brush_core::Error {
    std::io::Error::new(
        std::io::ErrorKind::NotFound,
        format!("no such process: {target:?}"),
    )
    .into()
}

/// A notification of the next change of `counter`, counted from now.
fn next_change(counter: &tokio::sync::watch::Sender<u64>) -> Notification {
    let mut rx = counter.subscribe();
    Box::pin(async move {
        // The sender lives as long as the hook: an error cannot come while it is installed.
        let _ = rx.changed().await;
    })
}

/// The signals that stop a process rather than end it.
fn stops(signal: TrapSignal) -> bool {
    matches!(
        signal.as_str(),
        "SIGSTOP" | "SIGTSTP" | "SIGTTIN" | "SIGTTOU"
    )
}

impl<S: Spawner> JobControl for Inner<S> {
    /// Phase 7.6 Task 5d: the `&` list in a Fude of its own ([`Launcher::launch_list`]).
    fn launch_list(
        &self,
        list: &str,
        prelude: String,
        request: brush_core::processes::LaunchRequest,
    ) -> Option<std::io::Result<brush_core::processes::ChildProcess>> {
        let inner = self.this.upgrade()?;
        Some(Launcher { inner }.launch_list(list, &prelude, request))
    }

    fn stop_notification(&self) -> Notification {
        next_change(&self.stops)
    }

    fn take_stop(&self, pid: Pid) -> bool {
        self.lock().stopped.remove(&pid)
    }

    fn continue_processes(&self, target: JobTarget) -> Result<(), brush_core::Error> {
        let mut state = self.lock();
        let group = group_of(&state, target).ok_or_else(|| no_such(target))?;
        self.continue_group(&mut state, group);
        Ok(())
    }

    fn check_signalable(&self, target: JobTarget) -> Result<(), brush_core::Error> {
        let state = self.lock();
        match (target, group_of(&state, target)) {
            (JobTarget::Process(pid), Some(group)) => state
                .groups
                .get(&group)
                .filter(|g| g.children.contains_key(&pid))
                .map(|_| ())
                .ok_or_else(|| no_such(target)),
            (JobTarget::Group(_), Some(group)) => state
                .groups
                .get(&group)
                .filter(|g| !g.children.is_empty())
                .map(|_| ())
                .ok_or_else(|| no_such(target)),
            (_, None) => Err(no_such(target)),
        }
    }

    fn kill(&self, target: JobTarget, signal: TrapSignal) -> Result<(), brush_core::Error> {
        let mut state = self.lock();
        let group = group_of(&state, target).ok_or_else(|| no_such(target))?;
        if stops(signal) {
            if self.suspend_group(&mut state, group) {
                self.stops.send_modify(|n| *n += 1);
            }
            return Ok(());
        }
        if signal.as_str() == "SIGCONT" {
            self.continue_group(&mut state, group);
            return Ok(());
        }
        // 128 + the signal's number, as a Unix shell reports a process a signal ended.
        let number = i32::try_from(signal).unwrap_or(15);
        let status = u8::try_from(128 + number.clamp(1, 127)).unwrap_or(143);
        match target {
            JobTarget::Group(_) => self.kill_group(&mut state, group, status),
            JobTarget::Process(pid) => {
                state.statuses.insert(pid, status);
                state.stopped.remove(&pid);
                if let Some(ctl) = state.groups.get(&group).and_then(|g| g.children.get(&pid)) {
                    ctl.kill();
                }
            }
        }
        Ok(())
    }

    fn move_to_foreground(&self, pgid: Option<Pid>) -> Result<(), brush_core::Error> {
        let mut state = self.lock();
        let Some(pgid) = pgid else {
            // The shell itself: the run's console job, or its own.
            let back = state.run.as_ref().map(|c| c.number).or(self.own);
            if let Some(number) = back {
                self.front(&mut state, number);
            }
            return Ok(());
        };
        let target = JobTarget::Group(pgid);
        let group = group_of(&state, target).ok_or_else(|| no_such(target))?;
        state.fronted = Some(group);
        let Some(g) = state.groups.get_mut(&group) else {
            return Err(no_such(target));
        };
        g.foreground = true;
        g.interrupted = false;
        let console = g.console.clone();
        let modes = g.modes.take();
        if let Some(console) = console {
            // Ruling L12: in front first (the console refuses modes from behind), then its
            // modes; the token closes after, in `continue_processes`.
            self.spawner
                .set_foreground(console.number)
                .map_err(brush_core::Error::from)?;
            state.front = Some(console.number);
            if let Some(modes) = modes {
                self.spawner
                    .set_modes(&console.conn, modes)
                    .map_err(brush_core::Error::from)?;
            }
        }
        Ok(())
    }

    fn interrupt_notification(&self) -> Notification {
        next_change(&self.interrupts)
    }

    fn terminal_echo(&self) -> Result<bool, brush_core::Error> {
        let console = self.echo_console()?;
        Ok(self.spawner.echo(&console.conn)?)
    }

    fn set_terminal_echo(&self, on: bool) -> Result<(), brush_core::Error> {
        let console = self.echo_console()?;
        Ok(self.spawner.set_echo(&console.conn, on)?)
    }
}

impl<S: Spawner> Inner<S> {
    /// The console job whose echo `read -s` sets: the run's (opened if no command line runs),
    /// which the shell's stdin reads. Asked outside the launcher's lock, as every console call.
    fn echo_console(
        &self,
    ) -> Result<std::sync::Arc<super::launcher::Console<S>>, brush_core::Error> {
        let console = {
            let mut state = self.lock();
            self.run_console(&mut state)
        };
        console.ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "no terminal of its own: the echo cannot be turned off",
            )
            .into()
        })
    }
}
