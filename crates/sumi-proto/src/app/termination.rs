//! The private instance route carries one vote per participant. Authority
//! to commit or force always stays with the trusted session coordinator.
use super::{Instance, VERSION};
use crate::{
    BAD_MESSAGE, Header, Status,
    header::{Reader, Writer},
};
pub const TERMINATION: u32 = 0x150c;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Attempt {
    pub session: u64,
    pub number: u64,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reason {
    Logout,
    Shutdown,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Step {
    Prepare(Reason),
    Pending,
    Ready,
    Cancel,
    Abort,
    Commit,
    Force,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Message {
    pub instance: Instance,
    pub attempt: Attempt,
    pub step: Step,
}
const STEPS: [Step; 8] = [
    Step::Prepare(Reason::Logout),
    Step::Prepare(Reason::Shutdown),
    Step::Pending,
    Step::Ready,
    Step::Cancel,
    Step::Abort,
    Step::Commit,
    Step::Force,
];
impl Message {
    fn checked(self) -> Result<Self, Status> {
        if self.instance.session == 0
            || self.instance.serial == 0
            || self.attempt.number == 0
            || self.attempt.session != self.instance.session
        {
            return Err(BAD_MESSAGE);
        }
        Ok(self)
    }
    pub fn encode(self, b: &mut [u8]) -> Result<usize, Status> {
        self.checked()?;
        let mut w = Writer::new(b);
        w.header(&Header::new(TERMINATION))?;
        w.u16(VERSION)?;
        w.u16(
            STEPS
                .iter()
                .position(|v| *v == self.step)
                .ok_or(BAD_MESSAGE)? as u16
                + 1,
        )?;
        w.u32(0)?;
        w.u64(self.instance.session)?;
        w.u64(self.instance.serial)?;
        w.u64(self.attempt.number)?;
        Ok(w.len())
    }
    pub fn decode(b: &[u8], handles: usize) -> Result<Self, Status> {
        let mut r = Reader::new(b);
        if handles != 0 || r.header()? != Header::new(TERMINATION) || r.u16()? != VERSION {
            return Err(BAD_MESSAGE);
        }
        let step = *STEPS
            .get(r.u16()?.wrapping_sub(1) as usize)
            .ok_or(BAD_MESSAGE)?;
        if r.u32()? != 0 {
            return Err(BAD_MESSAGE);
        }
        let session = r.u64()?;
        let instance = Instance {
            session,
            serial: r.u64()?,
        };
        let attempt = Attempt {
            session,
            number: r.u64()?,
        };
        r.end()?;
        Self {
            instance,
            attempt,
            step,
        }
        .checked()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_framing_session_and_steps() {
        let mut b = [0; super::super::SIZE + 1];
        for step in STEPS {
            let mut q = Message {
                instance: Instance {
                    session: 1,
                    serial: 3,
                },
                attempt: Attempt {
                    session: 1,
                    number: 4,
                },
                step,
            };
            let n = q.encode(&mut b).unwrap();
            assert_eq!(n, super::super::SIZE);
            assert_eq!(Message::decode(&b[..n], 0), Ok(q));
            for len in 0..n {
                assert_eq!(Message::decode(&b[..len], 0), Err(BAD_MESSAGE))
            }
            assert!(Message::decode(&b, 0).is_err());
            assert!(Message::decode(&b[..n], 1).is_err());
            for offset in [16, 18, 20, 24, 32, 40] {
                let mut bad = b;
                bad[offset] = if offset == 20 { 1 } else { 0 };
                assert_eq!(Message::decode(&bad[..n], 0), Err(BAD_MESSAGE))
            }
            q.attempt.session = 2;
            assert!(q.encode(&mut b).is_err())
        }
    }
}
