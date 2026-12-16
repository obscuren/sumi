//! Only a user gesture and a reply endpoint go to the session picker.
use super::{Error, Result};
pub const PREFIX: &[u8] = b"SPK1";
pub fn encode(epoch: u64, serial: u64) -> Result<[u8; 20]> {
    if epoch == 0 || serial == 0 {
        return Err(Error::Invalid);
    }
    let mut b = [0; 20];
    b[..4].copy_from_slice(PREFIX);
    b[4..12].copy_from_slice(&epoch.to_le_bytes());
    b[12..].copy_from_slice(&serial.to_le_bytes());
    Ok(b)
}
pub fn decode(b: &[u8], handles: usize) -> Result<(u64, u64)> {
    if handles != 1 || b.len() != 20 || !b.starts_with(PREFIX) {
        return Err(Error::Invalid);
    }
    let epoch = u64::from_le_bytes(b[4..12].try_into().unwrap());
    let serial = u64::from_le_bytes(b[12..].try_into().unwrap());
    if epoch == 0 || serial == 0 {
        return Err(Error::Invalid);
    }
    Ok((epoch, serial))
}
#[test]
fn no_caller_path_or_extra_handles() {
    let b = encode(1, 2).unwrap();
    assert_eq!(decode(&b, 1), Ok((1, 2)));
    for n in [0, 2] {
        assert!(decode(&b, n).is_err());
    }
    assert!(decode(&[&b[..], b"/home"].concat(), 1).is_err());
    assert!(encode(0, 2).is_err());
}

/// A proposed leaf and a bounded snapshot. Only the protected form can
/// authorise publication. A second handle carries the one-shot reply.
pub const SAVE: &[u8] = b"SPS1";
pub struct Save<'a> {
    pub epoch: u64,
    pub serial: u64,
    pub name: &'a str,
    pub size: usize,
}
impl<'a> Save<'a> {
    fn check(&self) -> Result<()> {
        if self.epoch == 0
            || self.serial == 0
            || self.size > sumi_proto::dir::publish::LIMIT
            || self.name.starts_with('.')
            || !sumi_proto::app::consent::picker::label(self.name)
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
    pub fn encode(&self) -> Result<Vec<u8>> {
        self.check()?;
        let mut b = SAVE.to_vec();
        b.extend(self.epoch.to_le_bytes());
        b.extend(self.serial.to_le_bytes());
        b.extend((self.size as u32).to_le_bytes());
        b.extend(self.name.as_bytes());
        Ok(b)
    }
    pub fn decode(b: &'a [u8], handles: usize) -> Result<Self> {
        if handles != 2 || b.len() < 25 || !b.starts_with(SAVE) {
            return Err(Error::Invalid);
        }
        let q = Self {
            epoch: u64::from_le_bytes(b[4..12].try_into().unwrap()),
            serial: u64::from_le_bytes(b[12..20].try_into().unwrap()),
            size: u32::from_le_bytes(b[20..24].try_into().unwrap()) as usize,
            name: std::str::from_utf8(&b[24..]).map_err(|_| Error::Invalid)?,
        };
        q.check()?;
        Ok(q)
    }
}
#[test]
fn export_is_one_leaf_and_exactly_two_handles() {
    let mut q = Save {
        epoch: 1,
        serial: 3,
        name: "test.txt",
        size: 0,
    };
    let b = q.encode().unwrap();
    assert_eq!(Save::decode(&b, 2).unwrap().name, "test.txt");
    assert!(Save::decode(&b, 1).is_err());
    q.size = sumi_proto::dir::publish::LIMIT + 1;
    assert!(q.encode().is_err());
    q.size = 5;
    for name in [".hidden", "/dir", "a/b", "..", ""] {
        q.name = name;
        assert!(q.encode().is_err());
    }
}
