//! Dedicated login-owner channel. No file handles, app names, passwords
//! or command lines. The issuer and application routes reject these frames.
use super::{Error, Result};
use sumi_proto::app::termination::Attempt;
pub const MAX: usize = 32 + 32 * 8;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Logout,
    Shutdown,
    Abort,
    Commit,
    Force,
    Progress,
    Cancelled,
    Finished,
    Refused,
}
const TYPES: [Kind; 9] = [
    Kind::Logout,
    Kind::Shutdown,
    Kind::Abort,
    Kind::Commit,
    Kind::Force,
    Kind::Progress,
    Kind::Cancelled,
    Kind::Finished,
    Kind::Refused,
];
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Frame {
    pub serial: u64,
    pub kind: Kind,
    pub attempt: Option<Attempt>,
    /// Live instance serials, sorted, still awaiting a final response.
    pub blockers: Vec<u64>,
    pub pending: u8,
}
impl Frame {
    pub fn request(serial: u64, kind: Kind, attempt: Option<Attempt>) -> Self {
        Self {
            serial,
            kind,
            attempt,
            blockers: vec![],
            pending: 0,
        }
    }
    fn check(&self) -> Result<()> {
        if self.serial == 0
            || self
                .attempt
                .is_some_and(|a| a.session == 0 || a.number == 0)
            || (self.kind != Kind::Refused
                && self.attempt.is_none() != matches!(self.kind, Kind::Logout | Kind::Shutdown))
            || self.blockers.len() > 32
            || self.pending as usize > self.blockers.len()
            || (!self.blockers.is_empty() && self.kind != Kind::Progress)
            || self.blockers.first() == Some(&0)
            || self.blockers.windows(2).any(|p| p[0] >= p[1])
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
    pub fn encode(&self) -> Result<Vec<u8>> {
        self.check()?;
        let mut b = b"SE01".to_vec();
        b.extend([
            TYPES
                .iter()
                .position(|k| *k == self.kind)
                .ok_or(Error::Invalid)? as u8,
            self.blockers.len() as u8,
            self.pending,
            0,
        ]);
        for v in [
            self.serial,
            self.attempt.map_or(0, |a| a.session),
            self.attempt.map_or(0, |a| a.number),
        ] {
            b.extend(v.to_le_bytes())
        }
        for v in &self.blockers {
            b.extend(v.to_le_bytes())
        }
        Ok(b)
    }
    pub fn decode(b: &[u8]) -> Result<Self> {
        if !(32..=MAX).contains(&b.len())
            || &b[..4] != b"SE01"
            || b[7] != 0
            || b.len() != 32 + 8 * usize::from(b[5])
        {
            return Err(Error::Invalid);
        }
        let kind = *TYPES.get(b[4] as usize).ok_or(Error::Invalid)?;
        let mut it = b[8..]
            .as_chunks::<8>()
            .0
            .iter()
            .copied()
            .map(u64::from_le_bytes);
        let serial = it.next().unwrap();
        let session = it.next().unwrap();
        let number = it.next().unwrap();
        let attempt = (session != 0 || number != 0).then_some(Attempt { session, number });
        let m = Self {
            serial,
            kind,
            attempt,
            blockers: it.collect(),
            pending: b[6],
        };
        m.check()?;
        Ok(m)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_framing_distinguishes_new_attempts_and_decisions() {
        for kind in TYPES {
            let begin = matches!(kind, Kind::Logout | Kind::Shutdown);
            let mut q = Frame::request(
                2,
                kind,
                (!begin).then_some(Attempt {
                    session: 3,
                    number: 4,
                }),
            );
            if kind == Kind::Progress {
                q.blockers = vec![2, 6];
                q.pending = 1
            }
            let b = q.encode().unwrap();
            assert_eq!(Frame::decode(&b), Ok(q.clone()));
            for n in 0..b.len() {
                assert!(Frame::decode(&b[..n]).is_err())
            }
            let mut bad = b;
            bad[7] = 1;
            assert!(Frame::decode(&bad).is_err());
            q.blockers = vec![6, 6];
            assert!(q.encode().is_err());
        }
        assert!(Frame::request(1, Kind::Force, None).encode().is_err())
    }
}
