//! Private test-only ordinals for a single fault in a disposable guest.
//! Absent in both production peers. The authenticated display service arms
//! the driver after Query and before the first seat import.
use super::{BAD_MESSAGE, HEADER_LEN, Header, Status};

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
#[repr(u32)]
pub enum Fault {
    Pin,
    Create,
    Attach,
    Transfer,
    Select,
    Flush,
    Detach,
    Unref,
    Unpin,
    Stuck,
    LostIrq,
    StaleFence,
}
impl Fault {
    pub const ALL: [Self; 12] = [
        Self::Pin,
        Self::Create,
        Self::Attach,
        Self::Transfer,
        Self::Select,
        Self::Flush,
        Self::Detach,
        Self::Unref,
        Self::Unpin,
        Self::Stuck,
        Self::LostIrq,
        Self::StaleFence,
    ];
    pub fn ordinal(self) -> u32 {
        super::SET_MODE + 0x100 + self as u32
    }
    pub fn from_ordinal(ord: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.ordinal() == ord)
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Pin => "fail-pin",
            Self::Create => "fail-create",
            Self::Attach => "fail-attach",
            Self::Transfer => "fail-transfer",
            Self::Select => "fail-select",
            Self::Flush => "fail-flush",
            Self::Detach => "fail-detach",
            Self::Unref => "fail-unref",
            Self::Unpin => "fail-unpin",
            Self::Stuck => "fail-stuck",
            Self::LostIrq => "fail-lost-irq",
            Self::StaleFence => "fail-stale-fence",
        }
    }
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.name() == name)
    }
    pub fn decode_request(self, msg: &[u8], handles: usize) -> Result<(), Status> {
        let h = Header::decode(msg)?;
        if msg.len() != HEADER_LEN
            || handles != 0
            || h.txid == 0
            || h != (Header {
                txid: h.txid,
                ..Header::new(self.ordinal())
            })
        {
            return Err(BAD_MESSAGE);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_named_header_only_request_can_arm_a_fixture() {
        for f in Fault::ALL {
            assert_eq!(Fault::named(f.name()), Some(f));
            assert_eq!(Fault::from_ordinal(f.ordinal()), Some(f));
            assert!(!super::super::pool::is_pool(f.ordinal()));
            let mut msg = [0; HEADER_LEN];
            Header::new(f.ordinal()).encode(&mut msg).unwrap();
            assert!(f.decode_request(&msg, 0).is_err());
            msg[0] = 1;
            f.decode_request(&msg, 0).unwrap();
            assert!(f.decode_request(&msg, 1).is_err());
            assert!(f.decode_request(&msg[..15], 0).is_err());
            assert!(f.decode_request(&[&msg[..], &[0]].concat(), 0).is_err());
            for offset in [4, 8, 12] {
                let mut bad = msg;
                bad[offset] ^= 1;
                assert!(f.decode_request(&bad, 0).is_err());
            }
        }
        assert!(Fault::from_ordinal(super::super::SET_MODE).is_none());
    }
}
