//! `userdel` (phase 7.6 Task 2c): its command line and name are checked before anything is
//! asked of `privd`; on the Mac a good command line ends with 3.

mod common;
use common::{Dir, run};
use tools::system::{PERSISTENCE, system_refusal};

const USERDEL: &str = env!("CARGO_BIN_EXE_userdel");

#[test]
fn userdel_help_and_usage() {
    common::help_and_usage(USERDEL, "userdel");
    let d = Dir::new();
    let help = common::ok(USERDEL, &d, &["--help"], "");
    assert!(help.contains(PERSISTENCE), "{help}");
    assert!(help.contains("-r"), "{help}");
}

#[test]
fn userdel_refuses_before_the_box() {
    let d = Dir::new();
    for args in [&["Bob!"][..], &["-r", "A"], &[""]] {
        let r = run(USERDEL, &d, args, "");
        assert_eq!(r.code, 2, "{args:?}: {r:?}");
        assert!(r.stderr.starts_with("userdel: invalid user name"), "{r:?}");
    }
    assert_eq!(run(USERDEL, &d, &[], "").code, 2);
    assert_eq!(run(USERDEL, &d, &["a", "b"], "").code, 2);
    for args in [&["bob"][..], &["-r", "bob"], &["bob", "-r"]] {
        let r = run(USERDEL, &d, args, "");
        assert_eq!(r.code, 3, "{args:?}: {r:?}");
        assert_eq!(r.stderr, "userdel: only on Sumi\n");
    }
}

/// A looked-up account that is not a person's is refused by the tool, before `privd` is asked
/// (pre-flight A6; a property of the target, never of the caller).
#[test]
fn userdel_refuses_a_system_account() {
    assert_eq!(
        system_refusal("userdel", "root", 0).as_deref(),
        Some("userdel: root is a system account")
    );
    assert!(system_refusal("userdel", "nobody", 65534).is_some());
    assert!(system_refusal("usermod", "daemon", 999).is_some());
    assert_eq!(system_refusal("userdel", "bob", 1000), None);
    assert_eq!(system_refusal("userdel", "bob", 1003), None);
}
