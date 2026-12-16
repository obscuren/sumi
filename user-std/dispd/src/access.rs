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
            (Some(Self::MarksNode), "", _) => Ok(Self::Marks),
            (Some(Self::PromptNode), "", _) => Ok(Self::Prompt),
            (
                Some(
                    Self::Screen | Self::Marks | Self::Prompt | Self::Consent(_) | Self::Desktop(_),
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
