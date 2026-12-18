//! Pages whose replica health, state and repair record disagree. Each
//! case breaks one consistency rule, and correcting one field fixes it.
use super::*;

/// A change that breaks one rule, and the one change that repairs it.
type Case = (fn(&mut Page), fn(&mut Page));

#[test]
fn replica_health_and_repairs_must_agree_with_the_state() {
    // Replica health must agree with the state, and a repaired range needs
    // a repair on record. Each page encodes once one field is corrected.
    let cases: [Case; 4] = [
        (
            |p| (p.state, p.verified_bytes) = (State::Damaged, 32),
            |p| p.replicas = Replicas::Degraded,
        ),
        (
            |p| p.replicas = Replicas::Unavailable,
            |p| p.replicas = Replicas::Unknown,
        ),
        (
            |p| {
                (p.state, p.repair) = (State::RepairedAndVerified, Repair::Verified);
                p.replicas = Replicas::Unavailable;
            },
            |p| p.replicas = Replicas::Healthy,
        ),
        (
            |p| {
                p.details.push(Detail::Range {
                    offset: 0,
                    length: 64,
                    issue: Issue::Repaired,
                })
            },
            |p| p.repair = Repair::Pending,
        ),
    ];
    for (conflict, fix) in cases {
        let mut p = page();
        conflict(&mut p);
        assert_eq!(p.encode(&mut [0; MAX]), Err(BAD_MESSAGE), "{p:?}");
        fix(&mut p);
        round_trip(&p);
    }
}
