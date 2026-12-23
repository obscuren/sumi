//! Shared session protocols for client and broker. Issuer bindings and
//! decisions live on the session side of the channel.
pub mod association;
pub mod ending;
pub mod kura;
pub mod link;
pub mod notice;
pub mod open;
pub mod picker;
pub mod program;
pub mod restore;
pub mod root;
pub mod semantics;
pub mod transfer;
pub mod tray;
pub mod wire;
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Peer {
    pub session: u64,
    pub uid: u32,
    pub app: u64,
    pub pid: u64,
}
impl Peer {
    pub fn valid(self) -> bool {
        self.session != 0 && self.app != 0 && self.pid != 0
    }
    pub fn related(self, other: Self) -> bool {
        self.valid() && other.valid() && self.session == other.session && self.uid == other.uid
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Invalid,
    Stale,
    Denied,
    TooLarge,
    Unavailable,
}
pub type Result<T> = std::result::Result<T, Error>;
