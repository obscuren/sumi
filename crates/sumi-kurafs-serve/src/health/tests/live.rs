//! The read-only warning kept in memory, and pools that cannot be written.
use super::*;

#[test]
fn a_failed_pool_never_arms_a_turn() {
    let (mut fs, disk, v, f) = fresh_on();
    let mut h = Health::new(fs.pool(), IDS);
    h.note(Signal::Scrub(Phase::Clean));
    disk.1.set(true);
    fs.pool_mut().write(v, f, 0, b"x", NOW).unwrap();
    assert!(fs.pool_mut().commit(NOW).is_err());
    assert!(fs.pool().is_failed() && fs.pool().mode() == Mode::ReadWrite);
    assert_eq!(h.deadline(fs.pool()), None);
    assert_eq!(h.turn(fs.pool_mut(), 0, at(NOW)), Ok(false));
    let w = h.observe(fs.pool(), NOW).unwrap();
    assert!(w.failed);
}

#[test]
fn read_only_is_shown_from_memory_and_recorded_once_writable() {
    let (mut fs, disk, ..) = fresh_on();
    let ro = Pool::open(disk.clone(), Mode::ReadOnly).unwrap();
    let mut ro = Fs::new(ro, [1; 16], || Ok([6; 16]));
    let mut h = Health::new(fs.pool(), IDS);
    let w = h.observe(ro.pool(), NOW).unwrap();
    assert!(!w.failed && w.since == NOW);
    assert_eq!(h.read_only(), Some(w));
    assert_eq!(h.deadline(ro.pool()), None);
    assert_eq!(h.turn(ro.pool_mut(), 0, at(NOW)), Ok(false));
    // The public state, for everyone, with no detail.
    ro.set_read_only_warning(h.read_only().is_some());
    let row = ro.health().row;
    assert_eq!(
        row,
        sumi_proto::kura::Row::Health {
            state: sumi_proto::kura::PoolState::ReadOnly,
            read_only: true
        }
    );
    fs.set_read_only_warning(true);
    assert_eq!(
        fs.health().row,
        row,
        "the warning wins over a writable mode"
    );
    fs.set_read_only_warning(false);
    // Writable again: the warning clears, the transition is still owed.
    assert_eq!(h.observe(fs.pool(), NOW + SECOND), None);
    assert_eq!(h.deadline(fs.pool()), Some(0));
    assert_eq!(h.turn(fs.pool_mut(), 0, at(NOW + SECOND)), Ok(true));
    let last = *events(fs.pool()).last().unwrap();
    assert_eq!(
        (last.reason, last.utc, last.owner),
        (Reason::ReadOnly, NOW, u32::MAX)
    );
    assert_eq!(h.deadline(fs.pool()), None);
}
