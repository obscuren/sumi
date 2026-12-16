//! Private login service → desktop broker. An approval always transfers
//! one new endpoint for the exact shell process. No screen ticket travels.
use super::Peer;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Link {
    pub serial: u64,
    pub shell: Option<Peer>,
}
pub const PREFIX: &[u8; 4] = b"SLK1";
impl Link {
    pub fn encode(self) -> [u8; 40] {
        let mut b = [0; 40];
        b[..4].copy_from_slice(PREFIX);
        b[4..12].copy_from_slice(&self.serial.to_le_bytes());
        if let Some(p) = self.shell {
            b[12..20].copy_from_slice(&p.session.to_le_bytes());
            b[20..24].copy_from_slice(&p.uid.to_le_bytes());
            b[24..32].copy_from_slice(&p.app.to_le_bytes());
            b[32..40].copy_from_slice(&p.pid.to_le_bytes());
        }
        b
    }
    pub fn decode(b: &[u8], transfer: bool) -> Option<Self> {
        if b.len() != 40 || !b.starts_with(PREFIX) {
            return None;
        }
        let serial = u64::from_le_bytes(b[4..12].try_into().ok()?);
        if serial == 0 {
            return None;
        }
        let shell = if transfer {
            let p = Peer {
                session: u64::from_le_bytes(b[12..20].try_into().ok()?),
                uid: u32::from_le_bytes(b[20..24].try_into().ok()?),
                app: u64::from_le_bytes(b[24..32].try_into().ok()?),
                pid: u64::from_le_bytes(b[32..40].try_into().ok()?),
            };
            if !p.valid() {
                return None;
            }
            Some(p)
        } else if b[12..].iter().all(|v| *v == 0) {
            None
        } else {
            return None;
        };
        Some(Self { serial, shell })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_console_shell_or_unlink() {
        for shell in [
            None,
            Some(Peer {
                session: 1,
                uid: 0,
                app: 2,
                pid: 3,
            }),
        ] {
            let m = Link { serial: 7, shell };
            let mut b = m.encode();
            assert_eq!(Link::decode(&b, shell.is_some()), Some(m));
            assert_eq!(Link::decode(&b, shell.is_none()), None);
            for n in 0..b.len() {
                assert_eq!(Link::decode(&b[..n], shell.is_some()), None);
            }
            b[4..12].fill(0);
            assert_eq!(Link::decode(&b, shell.is_some()), None);
        }
    }
}
