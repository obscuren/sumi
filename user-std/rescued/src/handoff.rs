//! What `init` tells `rescued` (KuraFS 6J-6): the cause and access of the rescue, one
//! [`RescueBoot`] on the bootstrap handle `rescue` (`sumi_config::RESCUE_HANDOFF`), then the
//! channel closes. `init` writes it once the rescue storage service has reported, at once for a
//! restarted `rescued`; a channel closed with no message, a message that does not decode, or no
//! handle at all is [`Told::Lost`]: the console says it was not told and gives the shell alone,
//! with a view that keeps no part of the pool.

use sumi_proto::rescue::RescueBoot;
use sumi_rescue::{Access, Cause};

/// The access a program `rescued` starts may use for `cause` and `access`: the menu's own hold
/// (`sumi_rescue::gate`: a cause that stops the disk holds the access to
/// [`Access::Stopped`]), so that the recovery shell's view passes the gate the menu's browsing
/// passes, never more (contract: "the one gate of the menu and the recovery shell").
pub fn usable(cause: Cause, access: Access) -> Access {
    if cause.stops() {
        Access::Stopped
    } else {
        access
    }
}

/// What `rescued` knows of the rescue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Told {
    /// `init` has not written yet: the rescue storage service has not reported.
    Waiting,
    /// The cause and access, as `init` logs them (`boot: rescue for <cause>, access <access>`).
    Known(Cause, Access),
    /// `init` closed the channel without a message that decodes, or gave none.
    Lost,
}

impl Told {
    /// The access the console may use ([`usable`]): `None` unless known (then nothing of the
    /// pool is read).
    pub fn access(self) -> Option<Access> {
        match self {
            Told::Known(c, a) => Some(usable(c, a)),
            Told::Waiting | Told::Lost => None,
        }
    }

    /// What one message on the channel tells, once [`Told::Waiting`]: [`Told::Known`] for a
    /// [`RescueBoot`] whose bytes name a cause and an access, else [`Told::Lost`] (a message
    /// that does not decode is never read as a cause). Anything that comes after the first
    /// word changes nothing: `init` writes once.
    pub fn after(self, message: &[u8]) -> Told {
        if self != Told::Waiting {
            return self;
        }
        RescueBoot::decode(message)
            .ok()
            .and_then(|m| {
                Some(Told::Known(
                    Cause::from_byte(m.cause)?,
                    Access::from_byte(m.access)?,
                ))
            })
            .unwrap_or(Told::Lost)
    }

    /// The channel closed (or was never given): [`Told::Lost`] unless already told.
    pub fn closed(self) -> Told {
        match self {
            Told::Waiting => Told::Lost,
            told => told,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_proto::HEADER_LEN;
    use sumi_proto::rescue::{ACCESS_MAX, CAUSE_MAX};

    fn message(cause: Cause, access: Access) -> Vec<u8> {
        let mut b = [0u8; 64];
        let n = RescueBoot {
            cause: cause.byte(),
            access: access.byte(),
        }
        .encode(&mut b)
        .unwrap();
        b[..n].to_vec()
    }

    /// Every cause and access `init` can send arrives as itself; the wire's bounds are the
    /// model's.
    #[test]
    fn every_cause_and_access_arrives() {
        assert_eq!(usize::from(CAUSE_MAX), Cause::ALL.len());
        assert_eq!(usize::from(ACCESS_MAX), Access::ALL.len());
        for cause in Cause::ALL {
            for access in Access::ALL {
                let told = Told::Waiting.after(&message(cause, access));
                assert_eq!(told, Told::Known(cause, access));
                assert_eq!(told.access(), Some(usable(cause, access)));
            }
        }
    }

    /// What the console may read is what the menu lets it browse, for every cause and access:
    /// a cause that stops the disk reads nothing, whatever the access says.
    #[test]
    fn the_console_reads_what_the_menu_browses() {
        use sumi_rescue::{Action, Install, gate};
        for cause in Cause::ALL {
            for access in Access::ALL {
                let reads = usable(cause, access).no_read().is_none();
                let browses = gate(Action::Browse, cause, access, Install::Established).is_none();
                assert_eq!(reads, browses, "{cause:?} {access:?}");
            }
        }
        assert_eq!(usable(Cause::Damaged, Access::Admitted), Access::Stopped);
        assert_eq!(usable(Cause::Asked, Access::ReadOnly), Access::ReadOnly);
        // 6L-2b: a pool that names no default system is not served, but its files may be read.
        let nds = usable(Cause::NoDefaultSystem, Access::ReadOnly);
        assert_eq!(nds, Access::ReadOnly);
        assert!(nds.no_read().is_none());
    }

    /// A message that does not decode is lost, never a guess; the first word stands; a closed
    /// channel before it is lost, after it changes nothing.
    #[test]
    fn only_a_whole_message_is_known_and_the_first_word_stands() {
        let good = message(Cause::NoSystem, Access::Admitted);
        for len in 0..good.len() {
            assert_eq!(Told::Waiting.after(&good[..len]), Told::Lost, "{len}");
        }
        let mut longer = good.clone();
        longer.push(0);
        assert_eq!(Told::Waiting.after(&longer), Told::Lost);
        let mut bad = good.clone();
        bad[HEADER_LEN] = 0;
        assert_eq!(Told::Waiting.after(&bad), Told::Lost);
        let known = Told::Waiting.after(&good);
        assert_eq!(known.after(&message(Cause::Asked, Access::Stopped)), known);
        assert_eq!(known.closed(), known);
        assert_eq!(Told::Lost.after(&good), Told::Lost);
        assert_eq!(Told::Waiting.closed(), Told::Lost);
        assert_eq!(Told::Waiting.access(), None);
        assert_eq!(Told::Lost.access(), None);
    }
}
