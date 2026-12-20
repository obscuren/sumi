//! A clean covering scrub discharges findings and nothing more.
use super::*;

#[test]
fn discharge_clears_findings_and_summaries_but_not_markers_or_credit() {
    let mut row = IntegrityRecord::new(FILE).unwrap();
    row.read(FILE, PAGE, NOW).unwrap();
    row.fault(at(PAGE), PTR, 0, true).unwrap();
    row.fault(at(2 * PAGE), PTR, 1, false).unwrap();
    row.failed(at(2 * PAGE), PTR, 1).unwrap();
    let covered = row.verified_bytes();
    let revision = row.revision();
    assert!(row.discharged());
    assert_eq!(row.details().count(), 0);
    assert_eq!(row.repair(), Repair::None);
    assert_eq!(row.state(), State::PartiallyVerified);
    assert_eq!(row.verified_bytes(), covered, "no coverage granted");
    assert_eq!(row.verified(), Verified::Absent);
    assert!(row.revision() > revision);
    assert!(!row.unresolved());
    assert!(!row.discharged(), "nothing left to discharge");

    // A repaired copy's detail stays; its twin's failed repair goes with the finding.
    let mut row = IntegrityRecord::new(FILE).unwrap();
    row.fault(at(PAGE), PTR, 0, false).unwrap();
    row.fault(at(PAGE), PTR, 1, false).unwrap();
    row.repaired(at(PAGE), PTR, 0, NOW).unwrap();
    row.failed(at(PAGE), PTR, 1).unwrap();
    assert_eq!(row.repair(), Repair::Failed);
    assert!(row.discharged());
    assert_eq!(row.repair(), Repair::Verified);
    assert_eq!(row.details().next().unwrap().issue, Issue::Repaired);

    // Lost summaries go too; an incomplete marker stays for a whole verification.
    let mut row = IntegrityRecord::new(FILE).unwrap();
    row.lost_damage = true;
    row.lost_degraded = true;
    row.incomplete = true;
    assert_eq!(row.state(), State::Damaged);
    assert!(row.discharged());
    assert_eq!(row.state(), State::Unknown);
    assert_eq!(row.replicas(), Replicas::Unknown);
    assert!(row.incomplete() && row.marker_only());
}
