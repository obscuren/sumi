//! `useradd` (phase 7.6 Task 2c): its command line and name are checked before anything is
//! asked of `privd` (Review Focus 4); on the Mac, which has no accounts, a command line that
//! passes the check ends with 3, as `passwd`'s does.

mod common;
use common::{Dir, run};
use tools::system::{PERSISTENCE, add_refusal};

const USERADD: &str = env!("CARGO_BIN_EXE_useradd");

#[test]
fn useradd_help_and_usage() {
    common::help_and_usage(USERADD, "useradd");
    let d = Dir::new();
    let help = common::ok(USERADD, &d, &["--help"], "");
    assert!(help.contains(PERSISTENCE), "{help}");
    assert!(help.contains("usermod -aG"), "{help}");
}

/// A bad name, or a bad full name, is refused with 2 before anything is asked; a good one is
/// refused only by the Mac itself (3), after the check.
#[test]
fn useradd_refuses_before_the_box() {
    let d = Dir::new();
    let long = "a".repeat(33);
    for name in ["Bob!", "", "-x", "1bob", "a b", long.as_str()] {
        let r = run(USERADD, &d, &[name], "");
        assert_eq!(r.code, 2, "{name:?}: {r:?}");
        assert!(r.stderr.starts_with("useradd: "), "{name:?}: {r:?}");
        assert_eq!(r.stdout, "");
    }
    let r = run(USERADD, &d, &["Bob!"], "");
    assert_eq!(r.stderr, "useradd: invalid user name 'Bob!'\n");
    // No operand, two operands, a full name with a colon or a line break.
    assert_eq!(run(USERADD, &d, &[], "").code, 2);
    assert_eq!(run(USERADD, &d, &["a", "b"], "").code, 2);
    for full in ["a:b", "a\nb"] {
        let r = run(USERADD, &d, &["bob", "-c", full], "");
        assert_eq!(r.code, 2, "{full:?}: {r:?}");
    }
    // Good, and only on Sumi.
    let r = run(USERADD, &d, &["bob", "-c", "Bob Smith"], "");
    assert_eq!(r.code, 3, "{r:?}");
    assert_eq!(r.stderr, "useradd: only on Sumi\n");
    let r = run(USERADD, &d, &["_ok-name9"], "");
    assert_eq!(r.code, 3, "{r:?}");
}

/// The look-up's refusals: a user first, then a group of that name.
#[test]
fn useradd_look_up_refusals() {
    assert_eq!(add_refusal("bob", false, false), None);
    assert_eq!(
        add_refusal("bob", true, false).as_deref(),
        Some("useradd: bob exists")
    );
    assert_eq!(
        add_refusal("admin", false, true).as_deref(),
        Some("useradd: a group named admin exists")
    );
    assert_eq!(
        add_refusal("bob", true, true).as_deref(),
        Some("useradd: bob exists")
    );
}
