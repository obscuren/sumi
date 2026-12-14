//! Shutdown spec §6.5: on `STOP` `logind` ends every session by killing the session's job.
//! Which jobs, is `logind::stop::sessions_to_end`.

use logind::stop::sessions_to_end;

/// Every console that has a session gives its job, and no other console gives anything: a
/// console still at the login dialogue has no job to kill.
#[test]
fn sessions_ended_on_stop() {
    // (console id, its session's job if it has a session)
    let consoles = [
        (1, Some(101u32)),
        (2, None),
        (3, Some(103)),
        (4, Some(104)),
        (5, None),
    ];
    assert_eq!(sessions_to_end(consoles), vec![101, 103, 104]);
}

/// With no console, or none with a session, there is nothing to kill.
#[test]
fn no_sessions_nothing_to_end() {
    assert_eq!(sessions_to_end::<u32>([]), Vec::<u32>::new());
    assert_eq!(
        sessions_to_end::<u32>([(1, None), (2, None)]),
        Vec::<u32>::new()
    );
}
