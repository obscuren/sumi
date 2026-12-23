//! The connection that the shell in a Suzuri window gives `open`, `tell` and
//! `security`. The shell sends an [`Offer`] on its `app-issuer` channel, with
//! one end of a new channel and a wait-only handle to the process. The program
//! has the other end from its start, as [`HANDLE`].
//!
//! An offer proves nothing. `appd` compares the process with the kernel's stamp
//! on each message and with the code that the process runs.
//!
//! What a program can meet, and has to be able to say:
//! - no [`HANDLE`]: it was not started by the shell of a Suzuri window;
//! - [`BUSY`] in place of its first answer: too many connections at once. The
//!   channel may be closed before the program writes, so it has to read even
//!   if its first write fails;
//! - an [`Answer`](super::control::Answer), for example `Denied` while the
//!   screen is locked or the session is ending;
//! - a closed channel: no answer will come. If a request was sent, its outcome
//!   is unknown.
use crate::{BAD_MESSAGE, Status};

/// The program's startup handle.
pub const HANDLE: &str = "apps";
/// The only message on a connection over the limit. The connection then closes.
pub const BUSY: &[u8; 4] = b"STB1";

/// The process ID that the shell got from its spawn. The message has two
/// handles: the channel, then the process with `WAIT | TRANSFER`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Offer(pub u64);
impl Offer {
    /// Only for the `app-issuer` channel. The test issuer's own channel uses
    /// the same four bytes for a tray.
    pub const PREFIX: &'static [u8; 4] = b"ST01";
    pub const SIZE: usize = 12;
    pub fn encode(self) -> [u8; Self::SIZE] {
        let mut b = [0; Self::SIZE];
        b[..4].copy_from_slice(Self::PREFIX);
        b[4..].copy_from_slice(&self.0.to_le_bytes());
        b
    }
    pub fn decode(b: &[u8], handles: usize) -> Result<Self, Status> {
        let pid = b.strip_prefix(Self::PREFIX).ok_or(BAD_MESSAGE)?;
        let pid = u64::from_le_bytes(pid.try_into().map_err(|_| BAD_MESSAGE)?);
        if handles != 2 || pid == 0 {
            return Err(BAD_MESSAGE);
        }
        Ok(Self(pid))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_offer_names_one_process_and_carries_two_handles() {
        let b = Offer(47).encode();
        assert_eq!(b, *b"ST01\x2f\0\0\0\0\0\0\0");
        assert_eq!(Offer::decode(&b, 2), Ok(Offer(47)));
        for handles in [0, 1, 3] {
            assert_eq!(Offer::decode(&b, handles), Err(BAD_MESSAGE));
        }
        for n in 0..b.len() {
            assert_eq!(Offer::decode(&b[..n], 2), Err(BAD_MESSAGE));
        }
        let mut long = b.to_vec();
        long.push(0);
        assert_eq!(Offer::decode(&long, 2), Err(BAD_MESSAGE));
        for i in 0..4 {
            let mut other = b;
            other[i] ^= 1;
            assert_eq!(Offer::decode(&other, 2), Err(BAD_MESSAGE));
        }
        assert_eq!(Offer::decode(&Offer(0).encode(), 2), Err(BAD_MESSAGE));
        assert_eq!(
            Offer::decode(&Offer(u64::MAX).encode(), 2),
            Ok(Offer(u64::MAX))
        );
    }

    /// A program reads `BUSY` where it expects an answer.
    #[test]
    fn too_many_at_once_is_no_other_answer() {
        assert!(super::super::control::Answer::decode(BUSY).is_err());
        assert!(super::super::action::Message::decode(BUSY, 0).is_err());
        assert!(super::super::permissions::Record::decode(BUSY).is_err());
        assert!(Offer::decode(BUSY, 2).is_err());
    }
}
