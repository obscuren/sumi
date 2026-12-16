//! What `logind` does on a polite `STOP` (shutdown spec §6.5), the part with no system calls:
//! it ends every session, and a session ends when its job is killed. The loop kills the jobs
//! this lists with `job_kill` and exits 0.

/// The jobs to kill: one per console that has a session, in the order given. A console still
/// at its login dialogue has none. `J` is the job (a handle on Sumi).
pub fn sessions_to_end<J>(consoles: impl IntoIterator<Item = (u64, Option<J>)>) -> Vec<J> {
    consoles.into_iter().filter_map(|(_, job)| job).collect()
}
