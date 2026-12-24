//! Connection-local file authority. A broker restricts a freshly opened
//! connection and waits for acknowledgement before transferring it.
//! Already issued siblings are unaffected. Descendants inherit restrictions.
use super::publish::{PUBLISH, Part, STAGE};
use super::{MKDIR, READ_DIR, RENAME, SET_MODE, UNLINK, WRITE_FLAGS};
use crate::{BAD_MESSAGE, HEADER_LEN, Header, OK, Status, file, from_error};
use sumi_abi::Error;
pub const CONFINE: u32 = 11;
const DENIED: Status = from_error(Error::AccessDenied);
/// What a connection may still do. A level only ever changes to one that allows less.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    #[default]
    Normal,
    /// Read and change data, here and below, but get no code.
    Data,
    /// List and read, here and below.
    ReadOnly,
    /// Read this one file and replace its whole contents (`file::Replace`).
    Replace,
    /// Read this one file. `ReadOnly` asked of a `Replace` connection ends here, because
    /// `ReadOnly` can list a folder and open what is in it, and `Replace` cannot.
    ReadFile,
}
impl Access {
    /// The CONFINE message that asks for this level. A service that does not know the level
    /// answers `BAD_MESSAGE`, one without CONFINE `UNSUPPORTED`. The connection then keeps
    /// the level it had, so only `OK` means that it is limited.
    pub fn request(self) -> Result<[u8; HEADER_LEN + 1], Status> {
        let mut b = [0; HEADER_LEN + 1];
        Header::new(CONFINE).encode(&mut b)?;
        b[HEADER_LEN] = match self {
            Self::Data => 1,
            Self::ReadOnly => 2,
            Self::Replace => 3,
            Self::Normal | Self::ReadFile => return Err(BAD_MESSAGE),
        };
        Ok(b)
    }
    pub fn child(self, flags: u32) -> Result<Self, Status> {
        match self {
            Self::Replace | Self::ReadFile => Err(DENIED),
            Self::ReadOnly if flags & WRITE_FLAGS != 0 => Err(DENIED),
            Self::Normal | Self::Data | Self::ReadOnly => Ok(self),
        }
    }
    fn narrowed(self, level: u8) -> Result<Self, Status> {
        match (level, self) {
            (1, Self::Normal | Self::Data) => Ok(Self::Data),
            (2, Self::Normal | Self::Data | Self::ReadOnly) => Ok(Self::ReadOnly),
            (2, Self::Replace | Self::ReadFile) => Ok(Self::ReadFile),
            (3, Self::Normal | Self::Data | Self::Replace) => Ok(Self::Replace),
            (1..=3, _) => Err(DENIED),
            _ => Err(BAD_MESSAGE),
        }
    }
    // Every level but Normal lists what it allows, so a request that is not
    // named here, or not known yet, is refused.
    fn allows(self, ordinal: u32) -> bool {
        match self {
            Self::Normal => true,
            // The same directory can already create, write and rename.
            // Compare-and-publish checks the prior version in one turn.
            Self::Data => matches!(
                ordinal,
                READ_DIR
                    | file::STAT
                    | file::READ
                    | PUBLISH
                    | STAGE
                    | MKDIR
                    | UNLINK
                    | RENAME
                    | SET_MODE
                    | file::WRITE
                    | file::SET_SIZE
                    | file::SET_TIMES
                    | file::SYNC
                    | file::REPLACE
            ),
            Self::ReadOnly => matches!(ordinal, READ_DIR | file::STAT | file::READ),
            Self::Replace => {
                matches!(ordinal, file::STAT | file::READ | file::REPLACE | STAGE)
            }
            Self::ReadFile => matches!(ordinal, file::STAT | file::READ),
        }
    }
    // The first part starts with the header of the request that the parts
    // make. A part that does not decode is left to the service to refuse.
    fn allows_part(self, b: &[u8]) -> bool {
        match Part::decode(b) {
            Ok(p) if p.offset == 0 => Header::decode(p.data).is_ok_and(|h| {
                matches!(h.ordinal, PUBLISH | file::REPLACE) && self.allows(h.ordinal)
            }),
            _ => true,
        }
    }
    // Handle CONFINE directly. Otherwise only return a status when rejecting
    // a request. The ordinary service must still check flags and file modes.
    // It also asks again about a request that it put together from parts: the
    // connection may have been narrowed after the first one.
    pub fn intercept(&mut self, h: Header, b: &[u8], handles: usize) -> Option<Status> {
        if h.ordinal == CONFINE {
            if h.txid == 0
                || h.flags != 0
                || h.status != OK
                || handles != 0
                || b.len() != HEADER_LEN + 1
            {
                return Some(BAD_MESSAGE);
            }
            return Some(match self.narrowed(b[HEADER_LEN]) {
                Ok(level) => {
                    *self = level;
                    OK
                }
                Err(status) => status,
            });
        }
        if *self == Self::Normal {
            return None;
        }
        let allowed = self.allows(h.ordinal) && (h.ordinal != STAGE || self.allows_part(b));
        (!allowed).then_some(DENIED)
    }
}
#[cfg(test)]
mod tests {
    use super::super::publish::{CHUNK, LIMIT, MAX_REQUEST, Prior, Publish};
    use super::*;
    use alloc::vec::Vec;
    fn narrow(a: &mut Access, to: Access) -> Option<Status> {
        let mut b = to.request().unwrap();
        crate::header::set_txid(&mut b, 4).unwrap();
        a.intercept(Header::decode(&b).unwrap(), &b, 0)
    }
    #[test]
    fn data_tree_never_issues_code_or_unknown_authority() {
        let mut a = Access::Normal;
        assert_eq!(narrow(&mut a, Access::Data), Some(OK));
        let mut f = a
            .child(super::super::DIRECTORY)
            .unwrap()
            .child(WRITE_FLAGS)
            .unwrap();
        for op in [file::GET_SNAPSHOT, file::GET_SLICE, file::GET_VMO, 0xff] {
            assert_eq!(f.intercept(Header::new(op), &[], 0), Some(DENIED))
        }
        for op in [
            file::WRITE,
            file::READ,
            MKDIR,
            RENAME,
            super::super::publish::PUBLISH,
            super::super::publish::STAGE,
        ] {
            assert_eq!(f.intercept(Header::new(op), &[], 0), None)
        }
    }
    #[test]
    fn read_only_is_inherited_and_cannot_be_relaxed() {
        let mut a = Access::Normal;
        assert_eq!(narrow(&mut a, Access::ReadOnly), Some(OK));
        let mut child = a.child(0).unwrap();
        assert_eq!(narrow(&mut child, Access::Data), Some(DENIED));
        for flag in [
            super::super::WRITE,
            super::super::TRUNCATE,
            super::super::CREATE,
            super::super::EXCLUSIVE,
        ] {
            assert_eq!(child.child(flag), Err(DENIED))
        }
        for op in [
            file::SET_TIMES,
            file::SET_SIZE,
            file::WRITE,
            SET_MODE,
            RENAME,
            UNLINK,
            MKDIR,
            super::super::publish::PUBLISH,
            super::super::publish::STAGE,
            file::GET_SNAPSHOT,
        ] {
            assert_eq!(child.intercept(Header::new(op), &[], 0), Some(DENIED))
        }
        for op in [READ_DIR, file::STAT, file::READ] {
            assert_eq!(child.intercept(Header::new(op), &[], 0), None)
        }
    }
    #[test]
    fn a_replace_connection_reads_and_replaces_only() {
        let mut a = Access::Normal;
        assert_eq!(narrow(&mut a, Access::Replace), Some(OK));
        for op in [file::STAT, file::READ, file::REPLACE, STAGE] {
            assert_eq!(a.intercept(Header::new(op), &[], 0), None);
        }
        for op in [
            file::WRITE,
            file::SET_SIZE,
            file::SET_TIMES,
            file::SYNC,
            SET_MODE,
            RENAME,
            UNLINK,
            MKDIR,
            READ_DIR,
            PUBLISH,
            file::GET_SNAPSHOT,
            file::GET_SLICE,
            file::GET_VMO,
            0xff,
        ] {
            assert_eq!(a.intercept(Header::new(op), &[], 0), Some(DENIED));
        }
        assert_eq!(a.child(0), Err(DENIED));
        assert_eq!(narrow(&mut a, Access::Data), Some(DENIED));
        assert_eq!(narrow(&mut a, Access::ReadOnly), Some(OK)); // may still be narrowed
        assert_eq!(narrow(&mut a, Access::Replace), Some(DENIED)); // never widened
    }
    #[test]
    fn data_may_replace_and_read_only_may_not() {
        for (level, answer) in [(Access::Data, None), (Access::ReadOnly, Some(DENIED))] {
            let mut a = Access::Normal;
            assert_eq!(narrow(&mut a, level), Some(OK));
            for op in [file::REPLACE, STAGE] {
                assert_eq!(a.intercept(Header::new(op), &[], 0), answer);
            }
        }
    }
    /// What a level lets through: the requests, and the opens by their flags.
    fn allowed(mut a: Access) -> Vec<(bool, u32)> {
        let requests = (0..0x2000)
            .chain([u32::MAX])
            .filter(|&op| op != CONFINE && a.intercept(Header::new(op), &[], 0).is_none())
            .collect::<Vec<_>>();
        let opens = (0..=super::super::OPEN_FLAGS).filter(|&flags| a.child(flags).is_ok());
        requests
            .into_iter()
            .map(|op| (false, op))
            .chain(opens.map(|flags| (true, flags)))
            .collect()
    }
    /// Every level that any row of requests can reach, and every step between them.
    /// `ReadOnly` lists folders and opens files, `Replace` does neither: read-only access
    /// asked of a `Replace` connection must not bring them back.
    #[test]
    fn no_row_of_confinements_ever_adds_a_right() {
        let mut seen = alloc::vec![Access::Normal];
        let mut i = 0;
        while let Some(&from) = seen.get(i) {
            i += 1;
            for to in [Access::Data, Access::ReadOnly, Access::Replace] {
                let mut a = from;
                match narrow(&mut a, to) {
                    Some(OK) => {
                        let before = allowed(from);
                        assert!(
                            allowed(a).iter().all(|r| before.contains(r)),
                            "{from:?}, {to:?}"
                        );
                        assert!(allowed(a).iter().all(|r| {
                            let mut asked = Access::Normal;
                            narrow(&mut asked, to);
                            allowed(asked).contains(r)
                        }));
                    }
                    other => {
                        assert_eq!(other, Some(DENIED));
                        assert_eq!(a, from);
                    }
                }
                if !seen.contains(&a) {
                    seen.push(a);
                }
            }
        }
        assert_eq!(seen.len(), 5);
        // A child has its folder's level.
        for a in seen {
            for flags in 0..=super::super::OPEN_FLAGS {
                assert!(a.child(flags).is_ok_and(|c| c == a) || a.child(flags) == Err(DENIED));
            }
        }
    }
    /// A service built before a level existed answers as this one does to 4: it refuses, and
    /// the connection keeps the level it had. So whoever asked for `Replace` learns that the
    /// connection is not limited, and never takes it for a limited one.
    #[test]
    fn an_unknown_level_is_refused_and_changes_nothing() {
        assert_eq!(Access::Data.request().unwrap()[HEADER_LEN], 1);
        assert_eq!(Access::ReadOnly.request().unwrap()[HEADER_LEN], 2);
        assert_eq!(Access::Replace.request().unwrap()[HEADER_LEN], 3);
        for a in [Access::Normal, Access::ReadFile] {
            assert_eq!(a.request(), Err(BAD_MESSAGE));
        }
        for level in [
            Access::Normal,
            Access::Data,
            Access::ReadOnly,
            Access::Replace,
            Access::ReadFile,
        ] {
            for number in (4..=u8::MAX).chain([0]) {
                let mut b = Access::Replace.request().unwrap();
                crate::header::set_txid(&mut b, 4).unwrap();
                b[HEADER_LEN] = number;
                let mut a = level;
                let h = Header::decode(&b).unwrap();
                assert_eq!(a.intercept(h, &b, 0), Some(BAD_MESSAGE));
                assert_eq!(a, level);
            }
        }
    }
    /// The messages of `whole` in parts.
    fn parts(whole: &[u8]) -> Vec<Vec<u8>> {
        let part = |(i, data)| {
            let mut b = alloc::vec![0; sumi_abi::MSG_MAX_BYTES];
            let n = Part {
                token: 1,
                offset: (i * CHUNK) as u32,
                total: whole.len() as u32,
                data,
            }
            .encode(&mut b)
            .unwrap();
            b.truncate(n);
            b
        };
        whole.chunks(CHUNK).enumerate().map(part).collect()
    }
    fn ask(mut a: Access, b: &[u8]) -> Option<Status> {
        a.intercept(Header::decode(b).unwrap(), b, 0)
    }
    #[test]
    fn parts_carry_only_what_the_level_allows_whole() {
        let bytes = alloc::vec![8; LIMIT];
        let prior = Prior {
            service: 3,
            file: 4,
            mtime_ns: 5,
            bytes: &bytes,
        };
        let mut b = alloc::vec![0; MAX_REQUEST];
        let n = Publish {
            name: "draft.txt",
            prior: Some(prior),
            bytes: &bytes,
        }
        .encode(&mut b)
        .unwrap();
        let publish = b[..n].to_vec();
        let n = file::Replace {
            prior,
            bytes: &bytes,
        }
        .encode(&mut b)
        .unwrap();
        let replace = b[..n].to_vec();
        for (level, whole, answer) in [
            (Access::Normal, &publish, None),
            (Access::Normal, &replace, None),
            (Access::Data, &publish, None),
            (Access::Data, &replace, None),
            (Access::Replace, &publish, Some(DENIED)),
            (Access::Replace, &replace, None),
            (Access::ReadOnly, &publish, Some(DENIED)),
            (Access::ReadOnly, &replace, Some(DENIED)),
            (Access::ReadFile, &publish, Some(DENIED)),
            (Access::ReadFile, &replace, Some(DENIED)),
        ] {
            // The first part shows which request it is. The service asks again about the
            // whole, which covers a level that changed after the first part.
            assert_eq!(ask(level, &parts(whole)[0]), answer, "{level:?}");
            assert_eq!(ask(level, whole), answer, "{level:?}");
        }
        // The later parts have no header of their own. They only ever continue a first one.
        for part in &parts(&replace)[1..] {
            assert_eq!(ask(Access::Replace, part), None);
        }
        // Nothing else goes in parts, not even what the level allows whole.
        for op in [
            CONFINE,
            STAGE,
            MKDIR,
            file::STAT,
            file::READ,
            file::WRITE,
            0xff,
        ] {
            let mut whole = replace.clone();
            whole[4..8].copy_from_slice(&u32::to_le_bytes(op));
            for level in [Access::Data, Access::Replace] {
                assert_eq!(ask(level, &parts(&whole)[0]), Some(DENIED), "{op}");
            }
        }
    }
    #[test]
    fn reject_malformed_confinement_without_changing_the_connection() {
        let mut b = Access::ReadOnly.request().unwrap();
        let mut a = Access::Normal;
        let mut h = Header::decode(&b).unwrap();
        assert_eq!(a.intercept(h, &b, 0), Some(BAD_MESSAGE));
        h.txid = 1;
        assert_eq!(a.intercept(h, &b, 1), Some(BAD_MESSAGE));
        assert_eq!(a.intercept(h, &b[..HEADER_LEN], 0), Some(BAD_MESSAGE));
        b[HEADER_LEN] = 0;
        assert_eq!(a.intercept(h, &b, 0), Some(BAD_MESSAGE));
        assert_eq!(a, Access::Normal);
    }
}
