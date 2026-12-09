//! `id` and `whoami`: their lines (the names come from `/svc/accounts`, only on Sumi).

mod common;
use common::{Dir, run};
use tools::system::{Named, id_line};

const ID: &str = env!("CARGO_BIN_EXE_id");
const WHOAMI: &str = env!("CARGO_BIN_EXE_whoami");

#[test]
fn id_and_whoami_help_and_usage() {
    common::help_and_usage(ID, "id");
    common::help_and_usage(WHOAMI, "whoami");
}

/// `uid=1000(test) gid=1000(test) groups=1000(test),1001(admin)`: each number with its name
/// when it has one, the primary group first among the groups.
#[test]
fn id_format() {
    let named = |id, name: &str| Named {
        id,
        name: Some(name.into()),
    };
    assert_eq!(
        id_line(
            &named(1000, "test"),
            &named(1000, "test"),
            &[named(1000, "test"), named(1001, "admin")]
        ),
        "uid=1000(test) gid=1000(test) groups=1000(test),1001(admin)"
    );
    // A number without a name stays a number; no groups at all is `groups=` and nothing.
    let bare = Named { id: 7, name: None };
    assert_eq!(
        id_line(
            &named(1002, "shelltest"),
            &bare,
            &[bare.clone(), named(1001, "admin")]
        ),
        "uid=1002(shelltest) gid=7 groups=7,1001(admin)"
    );
    assert_eq!(id_line(&bare, &bare, &[]), "uid=7 gid=7 groups=");
}

/// They take no operand.
#[test]
fn id_and_whoami_take_no_operand() {
    let d = Dir::new();
    for (bin, name) in [(ID, "id"), (WHOAMI, "whoami")] {
        let r = run(bin, &d, &["someone"], "");
        assert_eq!(r.code, 2, "{r:?}");
        assert!(
            r.stderr
                .starts_with(&format!("{name}: too many operands\n")),
            "{r:?}"
        );
    }
}
