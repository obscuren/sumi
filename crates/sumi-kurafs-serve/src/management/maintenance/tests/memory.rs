//! A read-only mount that keeps findings in memory (6I-10; owner ruling 2026-12-19 (b),
//! design Q10): only such a mount opts in, and the administrator's report says the findings
//! are lost at unmount.
use super::{degraded::status, *};

const MEMORY: &str = "Findings are kept in memory only (read-only mount) and are lost at unmount.";

#[test]
fn the_report_says_findings_are_kept_in_memory_only() {
    let (fs, disk, v, f) = fresh(1);
    drop(fs);
    let mut ro = mount(&disk, Mode::ReadOnly);
    disk.quiet();
    let plain = status(&mut ro);
    assert!(!plain.contains(MEMORY), "{plain}");
    ro.observe_read_only_mount().unwrap();
    let text = status(&mut ro);
    assert!(
        text.starts_with(&format!(
            "Pool read-only. Writes are refused. {MEMORY} Commit "
        )),
        "{text}"
    );
    // A read that finds a bad copy is evidence for the owner, not a repair or a write.
    let at = corrupt(&disk, &[0x5c; BLOCK]);
    let mut buf = [0; BLOCK];
    assert!(ro.pool_mut().read_at_time(v, f, 0, &mut buf, NOW).is_err());
    assert_eq!(ro.pool().integrity_unresolved(), 1);
    assert_eq!(ro.pool().repair_status().pending, 0);
    assert_eq!(disk.writes.get(), 0);
    let text = status(&mut ro);
    assert!(text.contains("Files with findings 1."), "{text}");
    // Unmounting forgets it, and nothing was written for a later mount to find.
    drop(ro);
    disk.disk.borrow_mut().corrupt(at, &[1]);
    let mut fs = mount(&disk, Mode::ReadWrite);
    let text = status(&mut fs);
    assert!(text.contains("Files with findings 0."), "{text}");
    assert!(!text.contains(MEMORY), "{text}");
}

#[test]
fn only_a_read_only_mount_opts_in() {
    let (mut fs, ..) = fresh(1);
    assert_eq!(fs.observe_read_only_mount(), Err(crate::tests::INVALID));
    assert!(!fs.pool().observing_in_memory());
    let text = status(&mut fs);
    assert!(!text.contains(MEMORY), "{text}");
}
