//! Which start gets the boot latch, and with which rights (KuraFS 6L-2b; invariant K-L2;
//! the latch's bytes are `sumi_proto::storage::latch`). Host-tested here; `init` makes the
//! latch once at boot, keeps it, and lends it through its start hooks.
//!
//! Only the normal storage service gets it: the node named [`DISK_HOLDER`] (the one node
//! `sumi-config` lets keep the raw disk) without the argument [`RESCUE_ARG`]. The rescue
//! `kurafsd` serves no system (its tree's nodes are below `/pool`, read-only, and nothing runs
//! from them) and gets none. The latch is lent writable only while it holds nothing, and only
//! to the first start that gets it ([`latch_rights`]): the start that records a system makes
//! every later start of the boot read it, never change it; and a start that recorded nothing
//! (it served nothing, or its write failed, or it never ran far enough) leaves later starts an
//! empty latch they cannot write, which `kurafsd` takes as none: no trial, the default. So no
//! restart can start a trial armed during the boot, nor swap one in under the running boot.

use sumi_abi::rights;
use sumi_config::{DISK_HOLDER, Node, RESCUE_ARG};
use sumi_proto::storage::latch::{LATCH_LEN, Latch, TRIAL_BOOT_ARG, decode, set};

/// The rights of the latch a start gets while it holds nothing: read it, write the choice,
/// and `TRANSFER` (a spawn moves each bootstrap handle and needs it); no map or duplicate.
pub const EMPTY_LATCH_RIGHTS: u32 = rights::READ | rights::WRITE | rights::TRANSFER;
/// The rights once it holds anything: read it only.
pub const SET_LATCH_RIGHTS: u32 = rights::READ | rights::TRANSFER;

/// Whether `node`'s start gets the boot latch: the normal storage service only.
pub fn gets_latch(node: &Node) -> bool {
    node.name == DISK_HOLDER && !node.args.iter().any(|a| a == RESCUE_ARG)
}

/// The rights of the duplicate a start gets, given the latch's bytes now (`None`: they could
/// not be read, which lends it read-only: no start may write what it cannot see) and whether
/// a writable duplicate was already lent this boot (`lent_writable`; `init` sets it when it
/// lends [`EMPTY_LATCH_RIGHTS`]): writable only for the first start, while it holds nothing.
pub fn latch_rights(bytes: Option<&[u8; LATCH_LEN]>, lent_writable: bool) -> u32 {
    match bytes {
        Some(bytes) if !set(bytes) && !lent_writable => EMPTY_LATCH_RIGHTS,
        _ => SET_LATCH_RIGHTS,
    }
}

/// Attach the boot notice to the checked second-stage login service.
/// Store the argument in its launch description so a restart gets the
/// same answer, even after Keep or Discard. No UUID or latch handle goes
/// to the greeter. Reject a marker supplied by the configuration itself
/// and never drop a configured argument to make room.
pub fn mark_trial_login(
    nodes: &mut [Node],
    bytes: Option<&[u8; LATCH_LEN]>,
) -> Result<(), crate::boot::SecondFailure> {
    let Some(login) = nodes.iter_mut().find(|n| is_login(n)) else {
        return Ok(());
    };
    if login.args.iter().any(|a| a == TRIAL_BOOT_ARG) {
        return Err(crate::boot::SecondFailure::Unusable);
    }
    if matches!(bytes.map(decode), Some(Latch::Trial(_))) {
        if login.args.len() >= sumi_config::ARGS_MAX {
            return Err(crate::boot::SecondFailure::Unusable);
        }
        login.args.push(TRIAL_BOOT_ARG.into());
    }
    Ok(())
}

fn is_login(node: &Node) -> bool {
    node.name == "logind" && node.program.as_deref() == Some("/sys/services/logind")
}

/// The private desktop view still requires precisely a graphical login
/// configuration. Only the trailing runtime notice is outside that test.
pub fn graphical_login(node: &Node) -> bool {
    let args = match node.args.split_last() {
        Some((last, rest)) if last == TRIAL_BOOT_ARG => rest,
        _ => &node.args[..],
    };
    is_login(node) && (args == ["graphical"] || args == ["graphical", "--desktop-capacity"])
}

#[cfg(test)]
mod tests {
    use alloc::string::String;
    use alloc::vec;

    use sumi_proto::storage::latch::{encode, encode_trial};

    use super::*;

    fn node(text: &str, name: &str) -> Node {
        let config = sumi_config::parse(text).unwrap();
        config
            .children_of("init")
            .find(|n| n.name == name)
            .unwrap()
            .clone()
    }

    #[test]
    fn only_the_normal_storage_service_gets_the_latch() {
        let normal = node(
            "[service kurafsd]\nparent = init\nprogram = /boot/bin/kurafsd\n",
            "kurafsd",
        );
        assert!(gets_latch(&normal));
        let with_test_args = node(
            "[service kurafsd]\nparent = init\nprogram = /boot/bin/kurafsd\n\
             args = exit_after_commit 2\n",
            "kurafsd",
        );
        assert!(gets_latch(&with_test_args));
        let rescue = node(
            "[service kurafsd]\nparent = init\nprogram = /boot/bin/kurafsd\nargs = rescue\n",
            "kurafsd",
        );
        assert!(!gets_latch(&rescue));
        let other = node(
            "[service ramfsd]\nparent = init\nprogram = /boot/bin/ramfsd\n",
            "ramfsd",
        );
        assert!(!gets_latch(&other));
        let mut renamed = normal.clone();
        renamed.name = String::from("kurafsd2");
        assert!(!gets_latch(&renamed));
        let mut late_rescue = normal;
        late_rescue.args = vec![String::from("mount_read_only"), String::from("rescue")];
        assert!(!gets_latch(&late_rescue));
    }

    #[test]
    fn only_a_served_trial_marks_the_login_without_changing_desktop_access() {
        let login = node(
            "[service logind]\nparent = init\nprogram = /sys/services/logind\n",
            "logind",
        );
        let mut trial = encode_trial([1; 16]);
        let good = trial;
        trial[1] = 0;
        for args in [
            vec![],
            vec!["graphical"],
            vec!["graphical", "--desktop-capacity"],
            vec!["graphical", "other"],
        ] {
            let mut template = login.clone();
            template.args = args.iter().map(|&s| String::from(s)).collect();
            let desktop = args == ["graphical"] || args == ["graphical", "--desktop-capacity"];
            for bytes in [
                None,
                Some([0; LATCH_LEN]),
                Some(encode([1; 16])),
                Some(trial),
                Some(good),
            ] {
                let mut nodes = [template.clone()];
                mark_trial_login(&mut nodes, bytes.as_ref()).unwrap();
                let mut expected = template.args.clone();
                if bytes == Some(good) {
                    expected.push(TRIAL_BOOT_ARG.into());
                }
                assert_eq!(nodes[0].args, expected);
                assert_eq!(graphical_login(&nodes[0]), desktop);
                assert!(!gets_latch(&nodes[0]));
            }
        }
        for args in [
            vec![TRIAL_BOOT_ARG.into()],
            vec!["arg".into(); sumi_config::ARGS_MAX],
        ] {
            let mut nodes = [login.clone()];
            nodes[0].args = args.clone();
            assert!(mark_trial_login(&mut nodes, Some(&good)).is_err());
            assert_eq!(nodes[0].args, args);
        }
        let mut nodes = [login.clone(), login];
        nodes[0].program = Some("/sys/services/other".into());
        nodes[1].name = "other".into();
        mark_trial_login(&mut nodes, Some(&good)).unwrap();
        assert!(nodes.iter().all(|node| node.args.is_empty()));
    }

    #[test]
    fn the_latch_is_writable_only_while_it_holds_nothing() {
        assert_eq!(
            latch_rights(Some(&[0; LATCH_LEN]), false),
            EMPTY_LATCH_RIGHTS
        );
        let mut damaged = [0; LATCH_LEN];
        damaged[31] = 9;
        for lent in [false, true] {
            assert_eq!(
                latch_rights(Some(&encode([0xa1; 16])), lent),
                SET_LATCH_RIGHTS
            );
            assert_eq!(latch_rights(Some(&encode([0; 16])), lent), SET_LATCH_RIGHTS);
            assert_eq!(
                latch_rights(Some(&encode_trial([1; 16])), lent),
                SET_LATCH_RIGHTS
            );
            assert_eq!(latch_rights(Some(&damaged), lent), SET_LATCH_RIGHTS);
            assert_eq!(latch_rights(None, lent), SET_LATCH_RIGHTS);
        }
        assert_eq!(SET_LATCH_RIGHTS & rights::WRITE, 0);
        assert_ne!(EMPTY_LATCH_RIGHTS & rights::WRITE, 0);
        for r in [EMPTY_LATCH_RIGHTS, SET_LATCH_RIGHTS] {
            assert_eq!(r & (rights::MAP | rights::DUPLICATE), 0);
            assert_ne!(r & rights::TRANSFER, 0);
        }
    }

    /// Only the first start of a boot is lent the latch writable: once a writable duplicate
    /// went out, an empty latch is lent read-only (its start recorded nothing), so a restart
    /// takes it as none and never starts a trial armed since.
    #[test]
    fn the_latch_is_lent_writable_once_a_boot() {
        assert_eq!(latch_rights(Some(&[0; LATCH_LEN]), true), SET_LATCH_RIGHTS);
        // As `init` keeps the flag across the boot's starts.
        let mut lent = false;
        let mut given = vec![];
        for _ in 0..3 {
            let r = latch_rights(Some(&[0; LATCH_LEN]), lent);
            lent |= r & rights::WRITE != 0;
            given.push(r);
        }
        assert_eq!(
            given,
            [EMPTY_LATCH_RIGHTS, SET_LATCH_RIGHTS, SET_LATCH_RIGHTS]
        );
    }
}
