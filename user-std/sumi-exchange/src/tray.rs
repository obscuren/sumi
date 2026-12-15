//! Tiny monochrome icons fit a 12 px cell. No image decoders, shared
//! memory or application-provided executable data in the host.
use super::{Error, Result};
pub const MAX: usize = 544;
pub const COUNT: usize = 6;
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Item {
    pub key: u32,
    pub label: String,
    pub icon: [u16; 12],
}
impl Item {
    pub fn valid(&self) -> bool {
        self.key != 0
            && !self.label.trim().is_empty()
            && self.label.len() <= 48
            && !self.label.chars().any(|c| {
                c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
            })
            && self.icon.iter().all(|&row| row < 4096)
    }
    fn put(&self, b: &mut Vec<u8>) -> Result<()> {
        if !self.valid() {
            return Err(Error::Invalid);
        }
        b.extend(self.key.to_le_bytes());
        b.push(self.label.len() as u8);
        b.extend(self.label.as_bytes());
        for r in self.icon {
            b.extend(r.to_le_bytes());
        }
        Ok(())
    }
    fn read(b: &mut &[u8]) -> Result<Self> {
        let key = u32::from_le_bytes(read(b)?);
        let [len] = read(b)?;
        let label = std::str::from_utf8(b.split_off(..len as usize).ok_or(Error::Invalid)?)
            .map_err(|_| Error::Invalid)?
            .into();
        let mut icon = [0; 12];
        for r in &mut icon {
            *r = u16::from_le_bytes(read(b)?);
        }
        Ok(Self { key, label, icon })
    }
}
fn read<const N: usize>(b: &mut &[u8]) -> Result<[u8; N]> {
    b.split_off(..N)
        .ok_or(Error::Invalid)?
        .try_into()
        .map_err(|_| Error::Invalid)
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Message {
    Post(Item),
    Remove(u32),
    Stay(u32),
    Snapshot(Vec<(u64, Item)>),
    Activate(u64),
    Quit(u64),
    Ack(bool),
}
impl Message {
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut b = b"ST02".to_vec();
        match self {
            Self::Post(item) => {
                b.push(1);
                item.put(&mut b)?;
            }
            Self::Stay(k) if *k != 0 => {
                b.push(7);
                b.extend(k.to_le_bytes());
            }
            Self::Remove(k) if *k != 0 => {
                b.push(2);
                b.extend(k.to_le_bytes());
            }
            Self::Snapshot(items) if items.len() <= COUNT => {
                b.push(3);
                b.push(items.len() as u8);
                for (i, (token, item)) in items.iter().enumerate() {
                    if *token == 0 || items[..i].iter().any(|(t, _)| t == token) {
                        return Err(Error::Invalid);
                    }
                    b.extend(token.to_le_bytes());
                    item.put(&mut b)?;
                }
            }
            Self::Activate(k) | Self::Quit(k) if *k != 0 => {
                b.push(if matches!(self, Self::Activate(_)) {
                    4
                } else {
                    5
                });
                b.extend(k.to_le_bytes());
            }
            Self::Ack(ok) => {
                b.push(6);
                b.push(*ok as u8);
            }
            _ => return Err(Error::Invalid),
        }
        if b.len() > MAX {
            return Err(Error::TooLarge);
        }
        Ok(b)
    }
    pub fn decode(mut b: &[u8]) -> Result<Self> {
        if b.len() > MAX || read::<4>(&mut b)? != *b"ST02" {
            return Err(Error::Invalid);
        }
        let result = match read(&mut b)? {
            [1] => Self::Post(Item::read(&mut b)?),
            [7] => Self::Stay(u32::from_le_bytes(read(&mut b)?)),
            [2] => Self::Remove(u32::from_le_bytes(read(&mut b)?)),
            [3] => {
                let [n] = read(&mut b)?;
                if n as usize > COUNT {
                    return Err(Error::Invalid);
                }
                let mut rows = vec![];
                for _ in 0..n {
                    rows.push((u64::from_le_bytes(read(&mut b)?), Item::read(&mut b)?));
                }
                Self::Snapshot(rows)
            }
            [4] => Self::Activate(u64::from_le_bytes(read(&mut b)?)),
            [5] => Self::Quit(u64::from_le_bytes(read(&mut b)?)),
            [6] => Self::Ack(match read(&mut b)? {
                [0] => false,
                [1] => true,
                _ => return Err(Error::Invalid),
            }),
            _ => return Err(Error::Invalid),
        };
        if !b.is_empty() {
            return Err(Error::Invalid);
        }
        result.encode()?;
        Ok(result)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn item() -> Item {
        Item {
            key: 1,
            label: "Counter".into(),
            icon: [0x181; 12],
        }
    }
    #[test]
    fn no_forged_ids_overlong_labels_bad_icons_or_trailing_bytes() {
        for m in [
            Message::Post(item()),
            Message::Remove(1),
            Message::Stay(1),
            Message::Snapshot(vec![(1, item())]),
            Message::Activate(1),
            Message::Quit(1),
            Message::Ack(true),
        ] {
            let mut b = m.encode().unwrap();
            assert_eq!(Message::decode(&b).unwrap(), m);
            for n in 0..b.len() {
                assert!(Message::decode(&b[..n]).is_err());
            }
            b.push(0);
            assert!(Message::decode(&b).is_err());
        }
        let mut bad = item();
        bad.icon[0] = 0xffff;
        assert!(Message::Post(bad).encode().is_err());
        assert!(Message::Remove(0).encode().is_err());
        assert!(
            Message::Snapshot(vec![(1, item()), (1, item())])
                .encode()
                .is_err()
        );
        assert!(
            Message::Post(Item {
                label: "x".repeat(49),
                ..item()
            })
            .encode()
            .is_err()
        );
    }
}
