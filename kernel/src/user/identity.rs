//! Who a process acts as: its user id and groups, stamped on every message it sends with its
//! pid and its job's app.
//!
//! The kernel grants nothing for any identity, root included; services decide from the stamp.

use sumi_abi::{Error, MAX_GROUPS, Stamp};

/// A user id, a primary group and up to [`MAX_GROUPS`] supplementary groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub uid: u32,
    pub gid: u32,
    /// The supplementary groups: the first `ngroups` entries; the rest are zero.
    pub groups: [u32; MAX_GROUPS],
    /// At most [`MAX_GROUPS`].
    pub ngroups: u32,
}

impl Identity {
    /// Root: uid 0, gid 0, no supplementary groups.
    pub const ROOT: Identity = Identity {
        uid: 0,
        gid: 0,
        groups: [0; MAX_GROUPS],
        ngroups: 0,
    };

    /// `uid` with primary group `gid` and supplementary `groups`; `Invalid` for more than
    /// [`MAX_GROUPS`] of them.
    pub fn new(uid: u32, gid: u32, groups: &[u32]) -> Result<Identity, Error> {
        if groups.len() > MAX_GROUPS {
            return Err(Error::Invalid);
        }
        let mut identity = Identity {
            uid,
            gid,
            groups: [0; MAX_GROUPS],
            ngroups: groups.len() as u32,
        };
        identity.groups[..groups.len()].copy_from_slice(groups);
        Ok(identity)
    }

    /// The stamp of a message sent by process `pid`, in app `app`, acting as this identity. It
    /// holds at most [`MAX_GROUPS`] groups, and zeros after the last.
    pub fn stamp(&self, pid: u64, app: u64) -> Stamp {
        let n = (self.ngroups as usize).min(MAX_GROUPS);
        let mut groups = [0; MAX_GROUPS];
        groups[..n].copy_from_slice(&self.groups[..n]);
        Stamp {
            pid,
            app,
            uid: self.uid,
            gid: self.gid,
            ngroups: n as u32,
            groups,
        }
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;

    ktest!(identity_groups_are_bounded, {
        let groups: [u32; MAX_GROUPS + 1] = core::array::from_fn(|i| i as u32 + 1);
        assert_eq!(
            Identity::new(5, 6, &groups).err(),
            Some(Error::Invalid),
            "17 groups"
        );
        let all = Identity::new(5, 6, &groups[..MAX_GROUPS]).unwrap();
        assert_eq!(all.ngroups as usize, MAX_GROUPS);
        let two = Identity::new(1000, 100, &[10, 20]).unwrap();
        let stamp = two.stamp(42, 9);
        assert_eq!(
            (stamp.pid, stamp.app, stamp.uid, stamp.gid, stamp.ngroups),
            (42, 9, 1000, 100, 2)
        );
        assert_eq!(stamp.groups[..2], [10, 20]);
        assert!(stamp.groups[2..].iter().all(|&g| g == 0));
        let root = Identity::ROOT.stamp(7, 1);
        assert_eq!((root.uid, root.gid, root.ngroups), (0, 0, 0));
        assert_eq!(root.groups, [0; MAX_GROUPS]);
    });

    ktest!(stamp_ignores_groups_past_the_count, {
        // The fields are public; a stamp still never shows more than `ngroups` groups, nor
        // more than MAX_GROUPS.
        let mut odd = Identity::new(1, 1, &[3]).unwrap();
        odd.groups[5] = 99;
        assert_eq!(odd.stamp(1, 1).groups[1..], [0; MAX_GROUPS - 1]);
        odd.ngroups = 1000;
        assert_eq!(odd.stamp(1, 1).ngroups as usize, MAX_GROUPS);
    });
}
