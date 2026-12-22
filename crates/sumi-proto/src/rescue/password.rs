//! Password-only recovery. A tree caller may request one protected
//! operation. Only private, init-connected services exchange verification
//! requests and verdicts.
//! The password travels on its own one-shot channel using accounts::Verify.
//! Public requests contain neither credentials nor verdicts.
//!
//! Version 1 is fixed by these ordinals. Incompatible versions
//! must allocate new ordinals. Every length below includes the 16-byte
//! header. Extra bytes, flags or handles are errors.
//!
//! - BEGIN_READ is a u32 length and a canonical request of at most
//!   1024 bytes (1044 total). Only a matching bare OK (16 bytes) allows
//!   prompting. Repeat the inner question with a nonzero transaction
//!   and one password receiver. A detailed status uses at most
//!   [`crate::kura::MAX`] bytes each way. A rewind question uses 57
//!   bytes and its answer at most [`crate::kura::rescue::REWIND_MAX`].
//!   Source action review and application each require this handshake.
//!   Their answers use at most [`crate::kura::rescue::ACTION_MAX`] bytes.
//!   Private export selection and execution each repeat an EXPORT
//!   request within the same 1024-byte cap. Their replies use at most
//!   [`crate::kura::rescue::EXPORT_MAX`] bytes.
//! - The password receiver holds one [`crate::accounts::Verify`] event
//!   (at most 309 bytes, zero handles). VERIFY_READ uses 72 bytes,
//!   transaction zero and three handles. VERDICT uses 20 bytes,
//!   transaction zero and no handles. No public connection takes it.
//! - For a private export, VERIFY_OWNER uses the same three handles
//!   and event header, with a different ordinal and one length-prefixed
//!   login appended (74–105 bytes total). Only OWNER_VERDICT is valid
//!   on its dedicated reply channel (20 bytes, no handles, txid zero).
//!   A system verdict cannot stand in for an owner's, or vice versa.
//! - A private refusal closes the reply channel. Storage returns bare
//!   AccessDenied on protected failure. A client cancelling or timing
//!   out closes its connection and returns CANCELLED. Transport loss
//!   may return UNAVAILABLE. Bad envelopes return BAD_MESSAGE. Never
//!   retry an unsupported ordinal on an older route, interpret a
//!   closure as consent or resume an interrupted proof.

use super::*;

/// Init gives the verifier a management channel and each rescue storage
/// instance a fresh endpoint. Only init can add a mount to the verifier,
/// with an empty message carrying its peer.
pub const VERIFY_PORT: &str = "rescue:verify";

/// Begin one protected request on this connection. The inner ordinal fixes the scope.
pub const BEGIN_READ: u32 = 0x1922;
/// Supply verification inputs over the private mount channel.
pub const VERIFY_READ: u32 = 0x1923;
/// The dedicated private channel accepts this affirmative reply only.
pub const VERDICT: u32 = 0x1924;
/// Request an owner's own password for a single private operation.
pub const VERIFY_OWNER: u32 = 0x1925;
/// Positive private owner decision on the dedicated reply channel.
pub const OWNER_VERDICT: u32 = 0x1926;

/// No handles. The embedded, canonical request must have txid zero.
/// The receiver restricts the operation to a report, a rewind question
/// or one private export or source action step. An OK reply permits the password prompt only.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct BeginRead<'a> {
    /// Encoded PoolStatus, RewindAsk, ActionAsk or ExportAsk, including its clean header.
    pub request: &'a [u8],
}

impl<'a> Body<'a> for BeginRead<'a> {
    const ORDINAL: u32 = BEGIN_READ;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.blob(self.request, crate::kura::MAX)
    }
    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let request = r.blob(crate::kura::MAX)?;
        let inner = Header::decode(request)?;
        if h.status != OK || inner != Header::new(inner.ordinal) {
            return Err(BAD_MESSAGE);
        }
        Ok(Self { request })
    }
}
codec!(BeginRead<'a>);

/// Private request carrying three handles in order: a read-only VMO
/// containing the four account files, the caller's password channel
/// and a fresh reply channel. The verifier compares the kernel stamp
/// on the password to the requester's pid, app and rescue credentials.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct VerifyRead {
    /// Kernel sender process of the repeated request.
    pub pid: u64,
    /// Kernel application identity of that sender.
    pub app: u64,
    /// Exclusive deadline in monotonic nanoseconds.
    pub deadline: u64,
    /// Byte lengths of passwd, group, hashes and retired in that order.
    /// The receiver limits the checked sum to 16 MiB.
    pub sizes: [u64; 4],
}

impl VerifyRead {
    fn write_fields(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        for n in [self.pid, self.app, self.deadline]
            .into_iter()
            .chain(self.sizes)
        {
            w.u64(n)?;
        }
        Ok(())
    }
    fn read_fields(r: &mut Reader<'_>) -> Result<Self, Status> {
        let req = Self {
            pid: r.u64()?,
            app: r.u64()?,
            deadline: r.u64()?,
            sizes: [r.u64()?, r.u64()?, r.u64()?, r.u64()?],
        };
        if req.pid == 0 || req.app == 0 || req.deadline == 0 {
            return Err(BAD_MESSAGE);
        }
        Ok(req)
    }
}
impl<'a> Body<'a> for VerifyRead {
    const ORDINAL: u32 = VERIFY_READ;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.write_fields(w)
    }
    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if *h != Header::new(VERIFY_READ) {
            return Err(BAD_MESSAGE);
        }
        Self::read_fields(r)
    }
}
codec!(VerifyRead);

/// A separate private operation. Storage binds the requested login
/// before asking for a password. The verifier must match the account
/// named in the concealed proof and check its canonical home mapping.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct VerifyOwner<'a> {
    /// Identical handle order, deadlines and caller checks to [`VerifyRead`].
    pub read: VerifyRead,
    /// One UTF-8 login, 1–32 bytes. Account syntax is checked by the services.
    pub name: &'a str,
}

impl<'a> Body<'a> for VerifyOwner<'a> {
    const ORDINAL: u32 = VERIFY_OWNER;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if self.name.is_empty() {
            return Err(BAD_MESSAGE);
        }
        self.read.write_fields(w)?;
        w.str8(self.name, crate::accounts::NAME_LEN_MAX)
    }
    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if *h != Header::new(VERIFY_OWNER) {
            return Err(BAD_MESSAGE);
        }
        let read = VerifyRead::read_fields(r)?;
        let name = r.str8(crate::accounts::NAME_LEN_MAX)?;
        if name.is_empty() {
            return Err(BAD_MESSAGE);
        }
        Ok(Self { read, name })
    }
}
codec!(VerifyOwner<'a>);

/// Only a positive maintenance decision has a message. The dedicated
/// reply endpoint identifies the single pending operation. Close it
/// without a message for every refusal, including missing accounts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Verdict {
    /// Verified person allowed by the boot maintenance policy.
    pub uid: u32,
}

impl<'a> Body<'a> for Verdict {
    const ORDINAL: u32 = VERDICT;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u32(self.uid)
    }
    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if *h != Header::new(VERDICT) {
            return Err(BAD_MESSAGE);
        }
        Ok(Self { uid: r.u32()? })
    }
}
codec!(Verdict);

/// One verified owner. Storage must still check this uid against the
/// selected home on the current root before opening any selected file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnerVerdict {
    /// Verified uid from the current private account record.
    pub uid: u32,
}

impl<'a> Body<'a> for OwnerVerdict {
    const ORDINAL: u32 = OWNER_VERDICT;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u32(self.uid)
    }
    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if *h != Header::new(OWNER_VERDICT) {
            return Err(BAD_MESSAGE);
        }
        Ok(Self { uid: r.u32()? })
    }
}
codec!(OwnerVerdict);

/// Only a matching, header-only BEGIN_READ reply permits prompting.
/// Refusal statuses from old peers propagate without any fallback.
pub fn prompt_reply(sent: Header, bytes: &[u8], handles: u32) -> Result<(), Status> {
    let reply = Header::decode(bytes)?;
    if sent.ordinal != BEGIN_READ
        || sent.txid == 0
        || sent.status != OK
        || sent.flags != 0
        || reply != sent.reply(reply.status)
        || bytes.len() != crate::HEADER_LEN
        || handles != 0
    {
        return Err(BAD_MESSAGE);
    }
    if reply.status != OK {
        return Err(reply.status);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kura::{Op, Request};
    #[test]
    fn owner_events_are_exact_and_incompatible_with_maintenance() {
        let read = VerifyRead {
            pid: 7,
            app: 9,
            deadline: 32,
            sizes: [1, 2, 3, 4],
        };
        let mut buf = [0; 128];
        let n = read.encode(&mut buf).unwrap();
        assert!(VerifyOwner::decode(&buf[..n]).is_err());
        for name in ["", "abcdefghijklmnopqrstuvwxyz0123456"] {
            assert!(VerifyOwner { read, name }.encode(&mut buf).is_err());
        }
        for name in ["a", "abcdefghijklmnopqrstuvwxyz012345"] {
            let ask = VerifyOwner { read, name };
            let n = ask.encode(&mut buf).unwrap();
            assert_eq!(n, 73 + name.len());
            assert!(VerifyOwner::decode(&buf[..n]) == Ok(ask));
            assert!(VerifyRead::decode(&buf[..n]).is_err());
            assert!(VerifyRead::decode(&buf[..72]).is_err());
            for m in 0..n {
                assert!(VerifyOwner::decode(&buf[..m]).is_err());
            }
            assert!(VerifyOwner::decode(&buf[..n + 1]).is_err());
            for i in [0, 4, 8, 12] {
                buf[i] ^= 1;
                assert!(VerifyOwner::decode(&buf[..n]).is_err());
                buf[i] ^= 1;
            }
            buf[72] = 0;
            assert!(VerifyOwner::decode(&buf[..73]).is_err());
        }

        let n = Verdict { uid: 1000 }.encode(&mut buf).unwrap();
        assert!(OwnerVerdict::decode(&buf[..n]).is_err());
        let ok = OwnerVerdict { uid: 1000 };
        let n = ok.encode(&mut buf).unwrap();
        assert_eq!(n, 20);
        assert_eq!(OwnerVerdict::decode(&buf[..n]), Ok(ok));
        assert!(Verdict::decode(&buf[..n]).is_err());
        for m in 0..n {
            assert!(OwnerVerdict::decode(&buf[..m]).is_err());
        }
        assert!(OwnerVerdict::decode(&buf[..n + 1]).is_err());
        for i in [0, 4, 8, 12] {
            buf[i] ^= 1;
            assert!(OwnerVerdict::decode(&buf[..n]).is_err());
            buf[i] ^= 1;
        }
    }

    #[test]
    fn old_peers_cannot_authorize_a_prompt_or_supply_a_verdict() {
        let mut sent = Header::new(BEGIN_READ);
        sent.txid = 41;
        let mut b = [0; 20];
        let n = sent.reply(crate::UNSUPPORTED).encode(&mut b).unwrap();
        assert_eq!(prompt_reply(sent, &b[..n], 0), Err(crate::UNSUPPORTED));
        assert!(Verdict::decode(&b[..n]).is_err());
        let mut legacy = Header::new(crate::kura::MANAGE);
        legacy.txid = sent.txid;
        legacy.encode(&mut b).unwrap();
        assert_eq!(prompt_reply(sent, &b[..n], 0), Err(BAD_MESSAGE));
        assert!(Verdict::decode(&b).is_err());
        assert_eq!(prompt_reply(sent, &[], 0), Err(BAD_MESSAGE));
        assert!(Verdict::decode(&[]).is_err());
        sent.reply(OK).encode(&mut b).unwrap();
        assert_eq!(prompt_reply(sent, &b[..n], 1), Err(BAD_MESSAGE));
        assert_eq!(prompt_reply(sent, &b, 0), Err(BAD_MESSAGE));
        assert_eq!(prompt_reply(sent, &b[..n], 0), Ok(()));
    }

    #[test]
    fn exact_password_channels_and_clean_inner_request() {
        let mut buf = [0; 128];
        let mut inner = [0; 1024];
        let n = Request::new(Op::PoolStatus).encode(&mut inner).unwrap();
        let start = BeginRead {
            request: &inner[..n],
        };
        let m = start.encode(&mut buf).unwrap();
        assert!(BeginRead::decode(&buf[..m]) == Ok(start));
        inner[0] = 4;
        let m = BeginRead {
            request: &inner[..n],
        }
        .encode(&mut buf)
        .unwrap();
        assert!(BeginRead::decode(&buf[..m]).is_err());
        let check = VerifyRead {
            pid: 7,
            app: 9,
            deadline: 32,
            sizes: [1, 2, 3, 4],
        };
        let n = check.encode(&mut buf).unwrap();
        assert_eq!(n, 72);
        assert!(VerifyRead::decode(&buf[..n]) == Ok(check));
        for m in 0..n {
            assert!(VerifyRead::decode(&buf[..m]).is_err());
        }
        assert!(VerifyRead::decode(&buf[..n + 1]).is_err());
        buf[0] = 1;
        assert!(VerifyRead::decode(&buf[..n]).is_err());
        let ok = Verdict { uid: 1000 };
        let n = ok.encode(&mut buf).unwrap();
        assert_eq!(n, 20);
        assert_eq!(Verdict::decode(&buf[..n]), Ok(ok));
        for m in 0..n {
            assert!(Verdict::decode(&buf[..m]).is_err());
        }
        assert!(Verdict::decode(&buf[..n + 1]).is_err());
        for i in [0, 4, 8, 12] {
            buf[i] ^= 1;
            assert!(Verdict::decode(&buf[..n]).is_err());
            buf[i] ^= 1;
        }
    }
}
