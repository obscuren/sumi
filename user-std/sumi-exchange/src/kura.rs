//! The panel's storage line (6I-11c). appd, which has the session's
//! /home, sends the panel one `KURA` item at a time: a pool alert or the
//! catch-up state (id zero), or an owner notice (its notice id). The
//! panel, which has no namespace, answers `KACK` with the same id once it
//! has drawn the item. Both are fixed layouts, little-endian:
//!
//! - `KURA`, id u64, length u8, text (1 to [`TEXT_MAX`] bytes of UTF-8,
//!   no control or format character: `sumi_proto`'s `hidden`, which
//!   [`Item::new`] escapes as `\u{…}`, as the storage service does);
//! - `KACK`, id u64.

/// The longest text, in bytes.
pub const TEXT_MAX: usize = 96;
/// The longest `KURA` message.
pub const MAX: usize = 4 + 8 + 1 + TEXT_MAX;
const ITEM: &[u8; 4] = b"KURA";
const ACK: &[u8; 4] = b"KACK";
use sumi_proto::kura::notice::{cut_shown, escape_hidden, hidden};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Item {
    /// Zero for an alert, else the owner notice's id.
    pub id: u64,
    pub text: String,
}

fn valid(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= TEXT_MAX && !text.chars().any(hidden)
}

impl Item {
    /// `text` with its hidden characters escaped, cut to [`TEXT_MAX`]
    /// bytes at a character and never inside an escape; None if it is
    /// blank.
    pub fn new(id: u64, text: &str) -> Option<Self> {
        let text = escape_hidden(text);
        let text = cut_shown(&text, TEXT_MAX);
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
        // A decoder refuses what the constructor never sends.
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
    fn hidden_characters_are_escaped_and_never_decoded() {
        // Controls and format characters (bidi overrides and isolates,
        // zero-width, tags) are shown as escapes, never drawn raw, so a
        // notice is still shown and acknowledged rather than refused.
        for (c, code) in [
            ('\n', "a"),
            ('\u{202e}', "202e"),
            ('\u{2066}', "2066"),
            ('\u{200b}', "200b"),
            ('\u{e0041}', "e0041"),
        ] {
            let item = Item::new(4, &format!("x{c}y.txt damaged")).unwrap();
            assert_eq!(item.text, format!("x\\u{{{code}}}y.txt damaged"));
            assert_eq!(Item::decode(&item.encode()), Some(item));
            let mut b = Item::new(4, "x").unwrap().encode();
            b.pop();
            b[12] = c.len_utf8() as u8;
            b.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
            assert_eq!(Item::decode(&b), None, "{code}");
        }
        // The cut comes after the escapes, and never splits one: "a" and
        // 8-byte escapes, so 96 falls inside one and the cut goes to 89.
        let item = Item::new(0, &"\u{202e}".repeat(40)).unwrap();
        assert!(item.text.len() <= TEXT_MAX && item.text.starts_with("\\u{202e}"));
        let item = Item::new(0, &format!("a{}", "\u{202e}".repeat(40))).unwrap();
        assert_eq!(item.text.len(), 89);
        assert!(item.text.ends_with("\\u{202e}"), "{}", item.text);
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
