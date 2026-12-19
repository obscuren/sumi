//! The panel's storage line (6I-11c). appd, which has the session's
//! /home, sends the panel one `KURA` item at a time: a pool alert or the
//! catch-up state (id zero), or an owner notice (its notice id). The
//! panel, which has no namespace, answers `KACK` with the same id once it
//! has drawn the item. Both are fixed layouts, little-endian:
//!
//! - `KURA`, id u64, length u8, text (1 to [`TEXT_MAX`] bytes of UTF-8,
//!   no control characters);
//! - `KACK`, id u64.

/// The longest text, in bytes.
pub const TEXT_MAX: usize = 96;
/// The longest `KURA` message.
pub const MAX: usize = 4 + 8 + 1 + TEXT_MAX;
const ITEM: &[u8; 4] = b"KURA";
const ACK: &[u8; 4] = b"KACK";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Item {
    /// Zero for an alert, else the owner notice's id.
    pub id: u64,
    pub text: String,
}

fn valid(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= TEXT_MAX && !text.chars().any(char::is_control)
}

impl Item {
    /// `text` cut to [`TEXT_MAX`] bytes at a character; None if it is
    /// blank or holds a control character.
    pub fn new(id: u64, text: &str) -> Option<Self> {
        let mut end = text.len().min(TEXT_MAX);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let text = &text[..end];
        valid(text).then(|| Self {
            id,
            text: text.into(),
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(MAX);
        b.extend_from_slice(ITEM);
        b.extend_from_slice(&self.id.to_le_bytes());
        b.push(self.text.len() as u8);
        b.extend_from_slice(self.text.as_bytes());
        b
    }

    /// The whole of `b`, or None if it is anything else.
    pub fn decode(b: &[u8]) -> Option<Self> {
        let rest = b.strip_prefix(ITEM)?;
        let (id, rest) = rest.split_first_chunk::<8>()?;
        let (&len, text) = rest.split_first()?;
        if text.len() != len as usize {
            return None;
        }
        let text = core::str::from_utf8(text).ok()?;
        valid(text).then(|| Self {
            id: u64::from_le_bytes(*id),
            text: text.into(),
        })
    }
}

/// The panel's answer once it has drawn item `id`.
pub fn ack(id: u64) -> [u8; 12] {
    let mut b = [0; 12];
    b[..4].copy_from_slice(ACK);
    b[4..].copy_from_slice(&id.to_le_bytes());
    b
}

/// The id a `KACK` acknowledges, if `b` is exactly one.
pub fn acked(b: &[u8]) -> Option<u64> {
    let id = b.strip_prefix(ACK)?;
    Some(u64::from_le_bytes(id.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_round_trip_and_refuse_anything_else() {
        let item = Item::new(7, "notes.txt damaged").unwrap();
        let b = item.encode();
        assert_eq!(&b[..4], b"KURA");
        assert_eq!(b.len(), 13 + 17);
        assert_eq!(Item::decode(&b), Some(item));
        // Every prefix, one byte more, a wrong length and a wrong tag fail.
        for n in 0..b.len() {
            assert_eq!(Item::decode(&b[..n]), None);
        }
        assert_eq!(Item::decode(&[b.as_slice(), b"x"].concat()), None);
        let mut long = b.clone();
        long[12] += 1;
        assert_eq!(Item::decode(&long), None);
        let mut tag = b.clone();
        tag[..4].copy_from_slice(b"KACK");
        assert_eq!(Item::decode(&tag), None);
    }

    #[test]
    fn text_is_cut_at_a_character_and_must_be_printable() {
        let item = Item::new(0, &"é".repeat(60)).unwrap();
        assert_eq!(item.text.len(), TEXT_MAX);
        let item = Item::new(0, &format!("a{}", "é".repeat(60))).unwrap();
        assert_eq!(item.text.len(), TEXT_MAX - 1);
        assert_eq!(Item::new(0, ""), None);
        assert_eq!(Item::new(0, "  "), None);
        assert_eq!(Item::new(0, "a\nb"), None);
        // A decoder refuses what the constructor refuses.
        let mut b = Item::new(0, "ab").unwrap().encode();
        b[13] = b'\n';
        assert_eq!(Item::decode(&b), None);
        let mut b = Item::new(0, "ab").unwrap().encode();
        b[13] = 0xff;
        assert_eq!(Item::decode(&b), None);
        let mut b = Item::new(0, "a").unwrap().encode();
        b[12] = 0;
        b.pop();
        assert_eq!(Item::decode(&b), None);
    }

    #[test]
    fn acks_carry_exactly_one_id() {
        assert_eq!(acked(&ack(0)), Some(0));
        assert_eq!(acked(&ack(u64::MAX)), Some(u64::MAX));
        assert_eq!(acked(&ack(5)[..11]), None);
        assert_eq!(acked(&[ack(5).as_slice(), &[0]].concat()), None);
        assert_eq!(acked(&Item::new(5, "x").unwrap().encode()), None);
    }
}
