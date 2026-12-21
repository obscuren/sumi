//! Display capabilities are selected at open, never by user ID.
//! The runtime strips untrusted forwarding and rejects NODE on child opens.
use sumi_proto::{NOT_FOUND, Stamp, Status, UNSUPPORTED, dir};

/// What a connection is, by how it was opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// `/svc/display`.
    Screen,
    /// The `marks` node: only an open of `""` on it.
    MarksNode,
    NoticeNode,
    Notice,
    /// `/admin/display/marks`.
    Marks,
    /// The `prompt` node: only an open of `""` on it.
    PromptNode,
    /// `/admin/display/prompt`.
    Prompt,
    ConsentNode,
    Consent(Stamp),
    DesktopNode,
    Desktop(sumi_proto::Stamp),
    /// The `startup-key` node (KuraFS 6J-3): only an open of `""` on it, forwarded.
    StartupKeyNode,
    /// `/admin/display/startup-key`, which only `init`'s view keeps
    /// (`sumi_config::STARTUP_KEY_NODE`). Only this path can ask for
    /// `STARTUP_KEY` or `SHOW_RECOVERY_LOG`.
    StartupKey,
}
impl Access {
    /// None denotes the supervisor's outgoing endpoint. Unknown connection
    /// IDs must be rejected before this call.
    pub fn open(
        parent: Option<Self>,
        path: &str,
        flags: u32,
        opener: Option<&Stamp>,
    ) -> Result<Self, Status> {
        match (parent, path, flags) {
            (None, "", f) if f & dir::NODE == 0 => Ok(Self::Screen),
            (None, node, dir::NODE) if opener.is_none() => match node {
                "notice" => Ok(Self::NoticeNode),
                "marks" => Ok(Self::MarksNode),
                "prompt" => Ok(Self::PromptNode),
                "consent" => Ok(Self::ConsentNode),
                "desktop" => Ok(Self::DesktopNode),
                "startup-key" => Ok(Self::StartupKeyNode),
                _ => Err(NOT_FOUND),
            },
            (Some(Self::ConsentNode), "", 0) => opener
                .filter(|s| s.pid != 0)
                .copied()
                .map(Self::Consent)
                .ok_or(NOT_FOUND),
            (Some(Self::DesktopNode), "", 0) => opener
                .filter(|s| s.pid != 0)
                .copied()
                .map(Self::Desktop)
                .ok_or(NOT_FOUND),
            (Some(Self::NoticeNode), "", 0) if opener.is_some() => Ok(Self::Notice),
            (Some(Self::StartupKeyNode), "", 0) if opener.is_some() => Ok(Self::StartupKey),
            (Some(Self::MarksNode), "", _) => Ok(Self::Marks),
            (Some(Self::PromptNode), "", _) => Ok(Self::Prompt),
            (
                Some(
                    Self::Screen
                    | Self::Marks
                    | Self::Prompt
                    | Self::Consent(_)
                    | Self::Desktop(_)
                    | Self::StartupKey,
                ),
                _,
                _,
            ) => Err(UNSUPPORTED),
            _ => Err(NOT_FOUND),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_forwarded_leaf_on_the_private_notice_mount() {
        let sender = Stamp {
            pid: 7,
            ..Default::default()
        };
        let node = Access::open(None, "notice", dir::NODE, None).unwrap();
        assert_eq!(
            Access::open(Some(node), "", 0, Some(&sender)),
            Ok(Access::Notice)
        );
        assert!(Access::open(None, "notice", dir::NODE, Some(&sender)).is_err());
        assert!(Access::open(Some(Access::Screen), "notice", 0, Some(&sender)).is_err());
        assert!(Access::open(Some(node), "", 0, None).is_err());
    }
    #[test]
    fn only_a_forwarded_leaf_on_the_startup_key_node() {
        let init = Stamp {
            pid: 1,
            ..Default::default()
        };
        let node = Access::open(None, "startup-key", dir::NODE, None).unwrap();
        assert_eq!(node, Access::StartupKeyNode);
        assert_eq!(
            Access::open(Some(node), "", 0, Some(&init)),
            Ok(Access::StartupKey)
        );
        for (parent, path, flags, stamp) in [
            // Only the supervisor opens the node (nsd forwards no NODE open, and a forwarded
            // open carries a stamp).
            (None, "startup-key", dir::NODE, Some(&init)),
            (None, "startup-key", 0, None),
            (None, "startup-key", 0, Some(&init)),
            // Only "" on the node, forwarded, with no flags.
            (Some(node), "", 0, None),
            (Some(node), "x", 0, Some(&init)),
            (Some(node), "", dir::NODE, Some(&init)),
            // Not through a screen, another node or the leaf itself.
            (Some(Access::Screen), "startup-key", 0, Some(&init)),
            (Some(Access::NoticeNode), "", 0, Some(&init)),
            (Some(Access::StartupKey), "", 0, Some(&init)),
        ] {
            let got = Access::open(parent, path, flags, stamp);
            assert_ne!(got, Ok(Access::StartupKey), "{parent:?} {path:?} {flags}");
            if parent != Some(Access::NoticeNode) {
                assert!(got.is_err(), "{parent:?} {path:?} {flags}");
            }
        }
    }

    #[test]
    fn only_the_protected_issuer_node_forwards_consent() {
        let owner = Stamp {
            pid: 3,
            app: 2,
            ..Default::default()
        };
        let node = Access::open(None, "consent", dir::NODE, None).unwrap();
        assert_eq!(
            Access::open(Some(node), "", 0, Some(&owner)),
            Ok(Access::Consent(owner))
        );
        assert!(Access::open(Some(node), "", 0, None).is_err());
        assert!(Access::open(Some(Access::Screen), "consent", 0, Some(&owner)).is_err());
        assert!(Access::open(Some(Access::Consent(owner)), "", 0, Some(&owner)).is_err());
    }
    #[test]
    fn only_a_forwarded_leaf_on_the_supervisors_node() {
        let sender = Stamp {
            pid: 1 << 40,
            app: 17,
            ..Default::default()
        };
        let node = Access::open(None, "desktop", dir::NODE, None).unwrap();
        assert_eq!(
            Access::open(Some(node), "", 0, Some(&sender)),
            Ok(Access::Desktop(sender))
        );
        for (parent, path, flags, stamp) in [
            (None, "desktop", dir::NODE, Some(&sender)),
            (None, "desktop", 0, None),
            (Some(node), "", 0, None),
            (Some(node), "child", 0, Some(&sender)),
            (Some(node), "", dir::NODE, Some(&sender)),
            (Some(Access::Screen), "desktop", dir::NODE, None),
            (Some(Access::Screen), "", 0, Some(&sender)),
        ] {
            assert!(Access::open(parent, path, flags, stamp).is_err());
        }
    }
}
