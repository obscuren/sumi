//! Connection-local file authority. A broker restricts a freshly opened
//! connection and waits for acknowledgement before transferring it.
//! Already issued siblings are unaffected. Descendants inherit restrictions.
use super::{MKDIR, READ_DIR, RENAME, SET_MODE, UNLINK, WRITE_FLAGS};
use crate::{BAD_MESSAGE, HEADER_LEN, Header, OK, Status, file, from_error};
use sumi_abi::Error;
pub const CONFINE: u32 = 11;
const DENIED: Status = from_error(Error::AccessDenied);
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    #[default]
    Normal,
    Data,
    ReadOnly,
}
impl Access {
    pub fn request(self) -> Result<[u8; HEADER_LEN + 1], Status> {
        let mut b = [0; HEADER_LEN + 1];
        Header::new(CONFINE).encode(&mut b)?;
        b[HEADER_LEN] = match self {
            Self::Data => 1,
            Self::ReadOnly => 2,
            Self::Normal => return Err(BAD_MESSAGE),
        };
        Ok(b)
    }
    pub fn child(self, flags: u32) -> Result<Self, Status> {
        if self == Self::ReadOnly && flags & WRITE_FLAGS != 0 {
            Err(DENIED)
        } else {
            Ok(self)
        }
    }
    // Handle CONFINE directly. Otherwise only return a status when rejecting
    // a request. The ordinary service must still check flags and file modes.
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
            *self = match b[HEADER_LEN] {
                1 if *self == Self::ReadOnly => return Some(DENIED),
                1 => Self::Data,
                2 => Self::ReadOnly,
                _ => return Some(BAD_MESSAGE),
            };
            return Some(OK);
        }
        if *self == Self::Normal {
            return None;
        }
        match h.ordinal {
            READ_DIR | file::STAT | file::READ => None,
            // The same directory can already create, write and rename.
            // Compare-and-publish checks the prior version in one turn.
            super::publish::PUBLISH
            | super::publish::STAGE
            | MKDIR
            | UNLINK
            | RENAME
            | SET_MODE
            | file::WRITE
            | file::SET_SIZE
            | file::SET_TIMES
            | file::SYNC
                if *self == Self::Data =>
            {
                None
            }
            _ => Some(DENIED),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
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
