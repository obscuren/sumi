//! The one event that is longer than the others: a file that the user opened.
//! After the packet come one byte for `writable`, one for the length of the
//! name, and the name.
use super::{Packet, SIZE};
use crate::{
    BAD_MESSAGE, Status,
    header::{Reader, Writer},
    window::title_char,
};
use alloc::string::String;

/// The longest name, in bytes.
pub const NAME_MAX: usize = 255;
/// Room for every event, with or without a document.
pub const DOCUMENT_MAX: usize = SIZE + 2 + NAME_MAX;
/// What a document without a name is called.
pub const UNNAMED: &str = "Selected document";

/// What an app learns about an opened file, beside its connection. The name has
/// no folder and is only for showing. It gives no access and proves nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Document<'a> {
    /// Whether the app may replace the contents. The file service decides.
    pub writable: bool,
    /// Never use it as a path. It can be `..`, and it may differ from the real name.
    pub name: &'a str,
}

/// Apps put the name in a window title, so it follows the rule for titles.
/// Control characters can steer a terminal, and direction characters can make
/// `txt.exe` read as `exe.txt`.
fn clean(c: char) -> bool {
    title_char(c) && c != '/'
}

/// Whether an app can receive this name as it is.
pub fn deliverable(name: &str) -> bool {
    (1..=NAME_MAX).contains(&name.len()) && name.chars().all(clean)
}

/// The name as an app may see it. Always deliverable.
pub fn label(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        let c = if clean(c) {
            c
        } else {
            char::REPLACEMENT_CHARACTER
        };
        if out.len() + c.len_utf8() > NAME_MAX {
            break;
        }
        out.push(c);
    }
    if out.is_empty() {
        out.push_str(UNNAMED);
    }
    out
}

impl<'a> Document<'a> {
    fn check(self) -> Result<Self, Status> {
        if deliverable(self.name) {
            Ok(self)
        } else {
            Err(BAD_MESSAGE)
        }
    }
    /// Only for the delivery of a document. Returns the length.
    pub fn encode(self, packet: &Packet, out: &mut [u8]) -> Result<usize, Status> {
        self.check()?;
        if !packet.carries_document() {
            return Err(BAD_MESSAGE);
        }
        let mut w = Writer::new(out);
        packet.write(&mut w)?;
        w.bool(self.writable)?;
        w.str8(self.name, NAME_MAX)?;
        Ok(w.len())
    }
    pub(super) fn read(r: &mut Reader<'a>) -> Result<Self, Status> {
        Self {
            writable: r.bool()?,
            name: r.str8(NAME_MAX)?,
        }
        .check()
    }
    pub fn decode(bytes: &'a [u8], handles: usize) -> Result<(Packet, Self), Status> {
        let (packet, document) = Packet::receive(bytes, handles)?;
        Ok((packet, document.ok_or(BAD_MESSAGE)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Event, Instance, Intent, Reply};
    use alloc::{string::ToString, vec, vec::Vec};

    fn packet(event: Event) -> Packet {
        Packet {
            instance: Instance {
                session: 3,
                serial: 1 << 40,
            },
            request: u64::from(!matches!(event, Event::Ready(_))) * 7,
            event,
        }
    }
    fn opened() -> Packet {
        packet(Event::Deliver(Intent::Documents))
    }
    /// The bytes of a delivery whose name was not checked.
    fn raw(writable: u8, len: u8, name: &[u8]) -> Vec<u8> {
        let mut b = vec![0; DOCUMENT_MAX];
        let n = Document {
            writable: false,
            name: "x",
        }
        .encode(&opened(), &mut b)
        .unwrap();
        assert_eq!(n, SIZE + 3);
        b.truncate(SIZE);
        b.extend([writable, len]);
        b.extend(name);
        b
    }

    #[test]
    fn a_delivered_document_carries_its_name() {
        let long = "n".repeat(NAME_MAX);
        for name in ["犬 notes.txt", "-x", ".hidden", " ", "a\\b", &long] {
            for writable in [false, true] {
                let d = Document { writable, name };
                let mut b = [0; DOCUMENT_MAX + 1];
                let n = d.encode(&opened(), &mut b).unwrap();
                assert_eq!(n, SIZE + 2 + name.len());
                assert_eq!(Document::decode(&b[..n], 1), Ok((opened(), d)));
                assert_eq!(Packet::receive(&b[..n], 1), Ok((opened(), Some(d))));
                for bad in (0..n).chain([n + 1]) {
                    assert_eq!(Document::decode(&b[..bad], 1), Err(BAD_MESSAGE), "{bad}");
                    assert_eq!(Packet::receive(&b[..bad], 1), Err(BAD_MESSAGE), "{bad}");
                }
                for handles in [0, 2] {
                    assert_eq!(Document::decode(&b[..n], handles), Err(BAD_MESSAGE));
                    assert_eq!(Packet::receive(&b[..n], handles), Err(BAD_MESSAGE));
                }
                // Too small a buffer is an error, not a cut name.
                assert!(d.encode(&opened(), &mut b[..n - 1]).is_err());
            }
        }
    }

    #[test]
    fn a_name_that_is_not_one_clean_name_is_refused() {
        let long = "n".repeat(NAME_MAX + 1);
        let bad = [
            "",
            &long,
            "a/b",
            "/",
            "a\0b",
            "a\nb",
            "\x1b[31m",
            "a\x7f",
            "a\u{9b}b",
            "a\u{61c}b",
            "a\u{200e}",
            "a\u{200f}",
            "a\u{2028}b",
            "a\u{2029}b",
            "a\u{202a}",
            "a\u{202e}txt.exe",
            "a\u{2066}",
            "a\u{2069}",
        ];
        for name in bad {
            let d = Document {
                writable: false,
                name,
            };
            assert_eq!(
                d.encode(&opened(), &mut [0; 400]),
                Err(BAD_MESSAGE),
                "{name:?}"
            );
            // The length is one byte, so 256 bytes can only claim to be 0.
            let b = raw(0, name.len() as u8, name.as_bytes());
            assert_eq!(Document::decode(&b, 1), Err(BAD_MESSAGE), "{name:?}");
        }
        assert!(Document::decode(&raw(1, 2, b"ok"), 1).is_ok());
        for b in [
            raw(2, 2, b"ok"),
            raw(0, 1, &[0xff]),
            raw(0, 2, "犬".as_bytes()),
            raw(0, 255, b"ok"),
        ] {
            assert_eq!(Document::decode(&b, 1), Err(BAD_MESSAGE));
        }
    }

    #[test]
    fn only_a_delivered_document_is_longer() {
        let intents = [
            Intent::Launch,
            Intent::New,
            Intent::Url,
            Intent::Action,
            Intent::Login,
            Intent::Restore,
            Intent::Direct,
            Intent::Reopen,
            Intent::Quit,
        ];
        let others = intents.map(Event::Deliver).into_iter().chain([
            Event::Context(Intent::Documents),
            Event::Ready(Intent::ALL),
            Event::Complete(Reply::Handled),
        ]);
        let d = Document {
            writable: false,
            name: "a",
        };
        for event in others {
            let p = packet(event);
            let mut b = [0; DOCUMENT_MAX];
            assert_eq!(p.encode(&mut b), Ok(SIZE));
            assert_eq!(Packet::receive(&b[..SIZE], p.handles()), Ok((p, None)));
            assert_eq!(Document::decode(&b[..SIZE], p.handles()), Err(BAD_MESSAGE));
            // No other event can carry a name.
            assert_eq!(d.encode(&p, &mut b), Err(BAD_MESSAGE));
            b[SIZE..SIZE + 3].copy_from_slice(&[0, 1, b'a']);
            assert_eq!(
                Packet::receive(&b[..SIZE + 3], p.handles()),
                Err(BAD_MESSAGE)
            );
        }
        // The old form without a name is gone in both directions.
        assert_eq!(opened().encode(&mut [0; DOCUMENT_MAX]), Err(BAD_MESSAGE));
        let whole = raw(0, 1, b"a");
        for b in [&whole[..SIZE], &whole[..]] {
            assert_eq!(Packet::decode(b, 1), Err(BAD_MESSAGE));
        }
    }

    #[test]
    fn label_makes_any_file_name_deliverable() {
        for (name, shown) in [
            ("犬 notes.txt", "犬 notes.txt"),
            ("-rf", "-rf"),
            ("a\x1b[2Jb", "a\u{fffd}[2Jb"),
            ("a\u{202e}txt.exe", "a\u{fffd}txt.exe"),
            ("a\u{2028}b\u{2029}", "a\u{fffd}b\u{fffd}"),
            ("a/b\0", "a\u{fffd}b\u{fffd}"),
            ("\n", "\u{fffd}"),
            ("", UNNAMED),
        ] {
            assert_eq!(label(name), shown);
        }
        // A replacement is longer than what it replaces, so the cut comes after it.
        assert_eq!(label(&"\n".repeat(255)), "\u{fffd}".repeat(85));
        assert_eq!(label(&"é".repeat(200)), "é".repeat(127));
        let mut names: Vec<_> = (0..=char::MAX as u32)
            .filter_map(char::from_u32)
            .map(|c| c.to_string())
            .collect();
        names.extend((250..260).flat_map(|n| ["a", "é", "犬", "🐕", "\r"].map(|c| c.repeat(n))));
        names.extend((250..256).map(|n| "a".repeat(n) + "🐕犬"));
        for name in names {
            let name = label(&name);
            let d = Document {
                writable: false,
                name: &name,
            };
            let mut b = [0; DOCUMENT_MAX];
            let n = d.encode(&opened(), &mut b).unwrap();
            assert_eq!(Document::decode(&b[..n], 1), Ok((opened(), d)));
            // Cleaning a clean name changes nothing.
            assert_eq!(label(&name), name);
        }
    }

    #[test]
    fn a_deliverable_name_can_be_a_window_title() {
        for c in (0..=char::MAX as u32).filter_map(char::from_u32) {
            let name = c.to_string();
            // Only the folder separator is refused in a name but not in a title.
            assert_eq!(deliverable(&name), title_char(c) && c != '/', "{c:?}");
            assert!(label(&name).chars().all(title_char), "{c:?}");
        }
    }

    #[test]
    fn damaged_bytes_never_panic() {
        // Every single changed byte either is refused or gives a deliverable name.
        let good = raw(1, 5, "a犬.".as_bytes());
        for i in 0..good.len() {
            for v in 0..=255 {
                let mut b = good.clone();
                b[i] = v;
                if let Ok((p, d)) = Document::decode(&b, 1) {
                    assert_eq!(p.event, Event::Deliver(Intent::Documents));
                    assert!(deliverable(d.name));
                }
            }
        }
    }
}
