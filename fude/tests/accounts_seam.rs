//! Brush patch 16 (phase 7.6 Task 2c, pre-flight A15): Fude installs the accounts seam when
//! it starts, so `~bob` and `$GROUPS` see accounts made while the system runs. The seam and
//! Fude's lookup exist on Sumi only, so on the host this pins that `Session::start` installs
//! it, before it reads anything of the user's (the login-admin boot's step `u4` shows it work: bob's `~bob` and `$GROUPS`).

#[test]
fn the_accounts_seam_is_installed_at_start() {
    let source = include_str!("../src/sumi/mod.rs");
    let start = source
        .find("pub fn start(lines: bool)")
        .expect("Session::start");
    // Phase 7.6 Task 5b: the uid is the kernel's stamp (`own_uid`), no longer asked of a
    // service, and handed to brush (patch 18); the seam still comes first.
    let end = start + source[start..].find("own_uid()").expect("its uid look-up");
    assert!(
        source[start..end]
            .lines()
            .any(|line| line.trim() == "install_accounts();"),
        "Session::start must install the accounts seam before it asks who the user is"
    );
    // The lookup answers all three questions brush asks, and says "missing" for NOT_FOUND.
    let lookup = source
        .find("fn install_accounts()")
        .expect("install_accounts");
    let body = &source[lookup..lookup + source[lookup..].find("\n}\n").unwrap()];
    for word in [
        "set_accounts(",
        "Query::UserByName",
        "Query::UserByUid",
        "Query::GroupsOf",
        "Answer::Missing",
    ] {
        assert!(body.contains(word), "{word}");
    }
}
