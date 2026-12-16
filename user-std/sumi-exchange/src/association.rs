//! Fude-only handler preferences. Paths never cross this connection.
use super::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Set(u64),
    Clear,
    Open,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request<'a> {
    pub serial: u64,
    pub operation: Operation,
    pub mime: &'a str,
}

pub fn valid(mime: &str) -> bool {
    mime.len() <= 128
        && mime.split_once('/').is_some_and(|(a, b)| {
            [a, b].iter().all(|v| {
                !v.is_empty()
                    && v.bytes().all(|c| {
                        c.is_ascii_lowercase() || c.is_ascii_digit() || b".+-_".contains(&c)
                    })
            })
        })
}

impl<'a> Request<'a> {
    pub const PREFIX: &'static [u8] = b"SAO1";
    pub fn encode(self, b: &mut [u8]) -> Result<usize> {
        let n = 21 + self.mime.len();
        if self.serial == 0 || !valid(self.mime) || n > b.len() {
            return Err(Error::Invalid);
        }
        let (op, id) = match self.operation {
            Operation::Set(0) => return Err(Error::Invalid),
            Operation::Set(id) => (1, id),
            Operation::Clear => (2, 0),
            Operation::Open => (3, 0),
        };
        b[..4].copy_from_slice(Self::PREFIX);
        b[4] = op;
        b[5..13].copy_from_slice(&self.serial.to_le_bytes());
        b[13..21].copy_from_slice(&id.to_le_bytes());
        b[21..n].copy_from_slice(self.mime.as_bytes());
        Ok(n)
    }
    pub fn decode(b: &'a [u8], handles: usize) -> Result<Self> {
        if b.len() < 21 || !b.starts_with(Self::PREFIX) {
            return Err(Error::Invalid);
        }
        let serial = u64::from_le_bytes(b[5..13].try_into().unwrap());
        let id = u64::from_le_bytes(b[13..21].try_into().unwrap());
        let operation = match (b[4], id, handles) {
            (1, 1.., 0) => Operation::Set(id),
            (2, 0, 0) => Operation::Clear,
            (3, 0, 1) => Operation::Open,
            _ => return Err(Error::Invalid),
        };
        let mime = std::str::from_utf8(&b[21..]).map_err(|_| Error::Invalid)?;
        if serial == 0 || !valid(mime) {
            return Err(Error::Invalid);
        }
        Ok(Self {
            serial,
            operation,
            mime,
        })
    }
}
#[test]
fn association_checks_type_key_and_handle_count() {
    for operation in [Operation::Set(42), Operation::Clear, Operation::Open] {
        let mut b = [0; 200];
        let q = Request {
            serial: 9,
            operation,
            mime: "text/plain",
        };
        let n = q.encode(&mut b).unwrap();
        let h = usize::from(operation == Operation::Open);
        assert_eq!(Request::decode(&b[..n], h), Ok(q));
        assert!(Request::decode(&b[..n], 1 - h).is_err());
        assert!(Request::decode(&b[..n + 1], h).is_err());
        for mime in ["", "text/", "/plain", "text/plain/path", "image/*"] {
            assert!(Request { mime, ..q }.encode(&mut b).is_err());
        }
    }
}
