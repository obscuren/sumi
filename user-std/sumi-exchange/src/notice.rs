//! Desktop notices. The broker derives source labels and action
//! targets. Senders can replace only their own local numeric keys.
use super::{Error, Result};
pub const MAX: usize = 1024;
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Notice {
    pub key: u32,
    pub title: String,
    pub detail: String,
    pub progress: Option<u8>,
    pub seconds: u16,
    /// One declared zero-argument user action. No arbitrary command text.
    pub action: Option<String>,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Preview {
    pub token: u64,
    pub source: String,
    pub notice: Notice,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Message {
    Post(Notice),
    Withdraw(u32),
    Quiet(bool),
    Dismiss(u64),
    Click(u64),
    Display(Option<Preview>),
}
fn good(s: &str, n: usize) -> bool {
    s.len() <= n
        && !s
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
}
fn string(b: &mut Vec<u8>, s: &str) {
    b.extend((s.len() as u16).to_le_bytes());
    b.extend(s.as_bytes());
}
fn read<const N: usize>(b: &mut &[u8]) -> Result<[u8; N]> {
    b.split_off(..N)
        .ok_or(Error::Invalid)?
        .try_into()
        .map_err(|_| Error::Invalid)
}
fn text(b: &mut &[u8]) -> Result<String> {
    let n = u16::from_le_bytes(read(b)?) as usize;
    Ok(std::str::from_utf8(b.split_off(..n).ok_or(Error::Invalid)?)
        .map_err(|_| Error::Invalid)?
        .into())
}
impl Notice {
    fn put(&self, b: &mut Vec<u8>) -> Result<()> {
        if self.key == 0
            || self.title.trim().is_empty()
            || !good(&self.title, 96)
            || !good(&self.detail, 512)
            || self.progress.is_some_and(|p| p > 100)
            || !(1..=300).contains(&self.seconds)
            || self.action.as_ref().is_some_and(|a| {
                a.len() > 63
                    || !a.starts_with(|c: char| c.is_ascii_lowercase())
                    || !a
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            })
        {
            return Err(Error::Invalid);
        }
        b.extend(self.key.to_le_bytes());
        b.extend(self.seconds.to_le_bytes());
        b.push(self.progress.unwrap_or(255));
        string(b, &self.title);
        string(b, &self.detail);
        string(b, self.action.as_deref().unwrap_or(""));
        Ok(())
    }
    fn get(b: &mut &[u8]) -> Result<Self> {
        let key = u32::from_le_bytes(read(b)?);
        let seconds = u16::from_le_bytes(read(b)?);
        let [p] = read(b)?;
        let title = text(b)?;
        let detail = text(b)?;
        let action = text(b)?;
        Ok(Self {
            key,
            seconds,
            progress: (p != 255).then_some(p),
            title,
            detail,
            action: (!action.is_empty()).then_some(action),
        })
    }
}
impl Message {
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut b = b"SN01".to_vec();
        match self {
            Self::Post(m) => {
                b.push(1);
                m.put(&mut b)?;
            }
            Self::Withdraw(k) if *k != 0 => {
                b.push(2);
                b.extend(k.to_le_bytes());
            }
            Self::Quiet(q) => {
                b.push(3);
                b.push(*q as u8);
            }
            Self::Dismiss(k) | Self::Click(k) if *k != 0 => {
                b.push(if matches!(self, Self::Click(_)) { 4 } else { 5 });
                b.extend(k.to_le_bytes());
            }
            Self::Display(None) => b.push(6),
            Self::Display(Some(p))
                if p.token != 0 && !p.source.trim().is_empty() && good(&p.source, 255) =>
            {
                b.push(7);
                b.extend(p.token.to_le_bytes());
                string(&mut b, &p.source);
                p.notice.put(&mut b)?;
            }
            _ => return Err(Error::Invalid),
        }
        if b.len() > MAX {
            return Err(Error::TooLarge);
        }
        Ok(b)
    }
    pub fn decode(mut b: &[u8]) -> Result<Self> {
        if b.len() > MAX || read::<4>(&mut b)? != *b"SN01" {
            return Err(Error::Invalid);
        }
        let result = match read(&mut b)? {
            [1] => Self::Post(Notice::get(&mut b)?),
            [2] => Self::Withdraw(u32::from_le_bytes(read(&mut b)?)),
            [3] => Self::Quiet(match read(&mut b)? {
                [0] => false,
                [1] => true,
                _ => return Err(Error::Invalid),
            }),
            [4] => Self::Click(u64::from_le_bytes(read(&mut b)?)),
            [5] => Self::Dismiss(u64::from_le_bytes(read(&mut b)?)),
            [6] => Self::Display(None),
            [7] => Self::Display(Some(Preview {
                token: u64::from_le_bytes(read(&mut b)?),
                source: text(&mut b)?,
                notice: Notice::get(&mut b)?,
            })),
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
    fn sample() -> Notice {
        Notice {
            key: 7,
            title: "Copy".into(),
            detail: "Halfway".into(),
            progress: Some(50),
            seconds: 10,
            action: Some("show".into()),
        }
    }
    #[test]
    fn invalid_progress_expiry_action_and_malformed_text_are_rejected() {
        for bad in [
            Notice { key: 0, ..sample() },
            Notice {
                seconds: 0,
                ..sample()
            },
            Notice {
                progress: Some(101),
                ..sample()
            },
            Notice {
                action: Some("quit; reboot".into()),
                ..sample()
            },
            Notice {
                title: "fake\nlabel".into(),
                ..sample()
            },
        ] {
            assert!(Message::Post(bad).encode().is_err());
        }
        for m in [
            Message::Post(sample()),
            Message::Withdraw(1),
            Message::Quiet(true),
            Message::Dismiss(2),
            Message::Click(1),
            Message::Display(Some(Preview {
                token: 1,
                source: "Notes".into(),
                notice: sample(),
            })),
            Message::Display(None),
        ] {
            let mut b = m.encode().unwrap();
            assert_eq!(Message::decode(&b).unwrap(), m);
            for n in 0..b.len() {
                assert!(Message::decode(&b[..n]).is_err());
            }
            b.push(0);
            assert!(Message::decode(&b).is_err());
        }
    }
}
