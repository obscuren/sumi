//! Private broker admission. One connection reserves one surface family.
//! The launch binding is valid only for the lifetime of that connection.
use crate::{BAD_MESSAGE, Header, Status};
pub const PATH: &str = "/admin/window/admission";
pub const TAKE: u32 = 0x1301;
pub const BIND: u32 = 0x1302;
pub const EXIT: u32 = 0x1303;
/// Sent after BIND, before a client can say Hello. The lease owner
/// supplies the exact approved operations. Later packets can only narrow.
pub const SCOPE: u32 = 0x1313;
pub fn scope(b: Binding, rights: u16) -> Result<[u8; 54], Status> {
    if rights & !crate::app::consent::ALL != 0 {
        return Err(BAD_MESSAGE);
    }
    let mut out = [0; 54];
    out[..52].copy_from_slice(&b.encode(Header::new(SCOPE)));
    out[52..].copy_from_slice(&rights.to_le_bytes());
    Ok(out)
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    pub generation: u64,
    pub launch: u64,
    pub pid: u64,
    pub app: u64,
    pub uid: u32,
}
impl Binding {
    pub fn encode(self, header: Header) -> [u8; 52] {
        let mut b = [0; 52];
        header.encode(&mut b).unwrap();
        for (i, n) in [self.generation, self.launch, self.pid, self.app]
            .into_iter()
            .enumerate()
        {
            b[16 + i * 8..24 + i * 8].copy_from_slice(&n.to_le_bytes());
        }
        b[48..].copy_from_slice(&self.uid.to_le_bytes());
        b
    }
    pub fn decode(bytes: &[u8]) -> Result<Self, Status> {
        if bytes.len() != 52 {
            return Err(BAD_MESSAGE);
        }
        let n = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        Ok(Self {
            generation: n(16),
            launch: n(24),
            pid: n(32),
            app: n(40),
            uid: u32::from_le_bytes(bytes[48..].try_into().unwrap()),
        })
    }
    pub fn matches(self, s: &crate::Stamp) -> bool {
        self.pid != 0 && self.pid == s.pid && self.app == s.app && self.uid == s.uid
    }
}
