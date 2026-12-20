//! Who gets Damage alerts (owner ruling 2026-12-19, "Admins only"; K-I4), host-compiled.
//!
//! The administrators are whoever `privd`'s policy (`/boot/etc/policy.conf`, the shared
//! parser `sumi_policy`) lets approve [`ACTION`], `kura.maintenance` (`group=admin` in the
//! shipped file): the same file, the same parser and the same first-match rule
//! (`Policy::decide`). A session is an administrator when its stamped identity matches that
//! rule: the uid and the groups the kernel's stamp carries (`Who::from_stamp`), never what a
//! message says, and never uid 0 as such (N10: root is matched like anyone). Unlike `privd`,
//! `kurafsd` does not also ask `accountd` for the current groups: `accountd` keeps its files on
//! `kurafsd`, so the stamp is the only source that cannot wait on itself. A user removed
//! from the group keeps getting Damage alerts until their sessions log in again (K-I4 gap).
//!
//! The policy's names are resolved at start from the `etc` volume's `passwd` and `group`
//! (`accountd`'s public copies; never `/boot`'s since KuraFS 6M-2). **Fail safe:** a policy that
//! cannot be read or parsed, or a name not found, makes nobody (or that line's nobody) an
//! administrator, so Damage reaches no one; the reason is logged. The policy is read once per
//! start: a change waits for a restart (K-I4 gap).
use sumi_accounts::files::{parse_group, parse_passwd};
use sumi_kurafs_serve::health::Audience;
use sumi_policy::Policy;
use sumi_ramfs::Who;

/// The action whose rule names the administrators: approving Kura maintenance.
pub const ACTION: &str = "kura.maintenance";

/// The administrators' rule, as read at start.
#[derive(Debug, Default)]
pub struct Admins {
    /// Empty when the policy could not be read: no line, so nobody matches.
    policy: Policy,
}

impl Admins {
    /// The policy's `text` (or why it could not be read), with its names resolved from the
    /// `passwd` and `group` texts; and the lines to log: why nobody is an administrator, or
    /// which names match nobody.
    pub fn load(text: Result<&str, String>, passwd: &str, group: &str) -> (Admins, Vec<String>) {
        let mut log = Vec::new();
        let parsed = text
            .and_then(|t| sumi_policy::parse(t).map_err(|(line, e)| format!("line {line}: {e:?}")));
        let mut policy = match parsed {
            Ok(p) => p,
            Err(why) => {
                log.push(format!("{why}; Damage alerts reach nobody"));
                return (Admins::default(), log);
            }
        };
        let users = parse_passwd(passwd).unwrap_or_default();
        let groups = parse_group(group).unwrap_or_default();
        let missing = policy.resolve(
            |name| users.iter().find(|u| u.name == name).map(|u| u.uid),
            |name| groups.iter().find(|g| g.name == name).map(|g| g.gid),
        );
        for name in missing {
            log.push(format!("no {name}: its lines name no administrator"));
        }
        (Admins { policy }, log)
    }

    /// The audience of a session acting as `who` (its stamp's identity).
    pub fn audience(&self, who: &Who) -> Audience {
        match self.policy.decide(ACTION, who.uid, &who.groups) {
            Some(_) => Audience::Admins,
            None => Audience::Everyone,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIPPED: &str = include_str!("../../../user/conf/policy.conf");
    const PASSWD: &str = "root:0:0:root:/home/root:/bin/fude\n\
                          ada:1000:1000:Ada:/home/ada:/bin/fude\n\
                          bob:1001:1001:Bob:/home/bob:/bin/fude\n";
    const GROUP: &str = "root:0:\nadmin:10:ada\nada:1000:\nbob:1001:\n";

    #[test]
    fn the_shipped_policy_makes_the_admin_group_administrators() {
        let (admins, log) = Admins::load(Ok(SHIPPED), PASSWD, GROUP);
        assert!(log.is_empty(), "{log:?}");
        // The stamp's groups decide: the primary group first, then the others.
        assert_eq!(
            admins.audience(&Who::new(1000, 1000, &[10])),
            Audience::Admins
        );
        assert_eq!(admins.audience(&Who::new(1001, 10, &[])), Audience::Admins);
        assert_eq!(
            admins.audience(&Who::new(1001, 1001, &[])),
            Audience::Everyone
        );
        // Being listed in the group file is not enough: the stamp must carry it.
        assert_eq!(
            admins.audience(&Who::new(1000, 1000, &[])),
            Audience::Everyone
        );
        // Root is matched like anyone (N10).
        assert_eq!(admins.audience(&Who::new(0, 0, &[])), Audience::Everyone);
        assert_eq!(admins.audience(&Who::new(0, 0, &[10])), Audience::Admins);
    }

    #[test]
    fn an_unreadable_or_bad_policy_makes_nobody_an_administrator() {
        let admin = Who::new(1000, 1000, &[10]);
        let (admins, log) = Admins::load(Err("no such file".into()), PASSWD, GROUP);
        assert_eq!(admins.audience(&admin), Audience::Everyone);
        assert!(log[0].contains("no such file") && log[0].contains("reach nobody"));
        let (admins, log) = Admins::load(Ok("kura.maintenance group=admin bogus\n"), PASSWD, GROUP);
        assert_eq!(admins.audience(&admin), Audience::Everyone);
        assert!(log[0].starts_with("line 1"), "{log:?}");
        assert_eq!(Admins::default().audience(&admin), Audience::Everyone);
    }

    #[test]
    fn a_group_not_found_names_no_administrator() {
        let admin = Who::new(1000, 1000, &[10]);
        for group in ["", "root:0:\n", "not a group file"] {
            let (admins, log) = Admins::load(Ok(SHIPPED), PASSWD, group);
            assert_eq!(admins.audience(&admin), Audience::Everyone, "{group:?}");
            assert_eq!(log, ["no group admin: its lines name no administrator"]);
        }
    }

    #[test]
    fn only_the_maintenance_rule_counts() {
        let text = "kura.usage group=admin\nkura.maintenance user=bob\n";
        let (admins, _) = Admins::load(Ok(text), PASSWD, GROUP);
        assert_eq!(
            admins.audience(&Who::new(1000, 1000, &[10])),
            Audience::Everyone
        );
        assert_eq!(
            admins.audience(&Who::new(1001, 1001, &[])),
            Audience::Admins
        );
    }
}
