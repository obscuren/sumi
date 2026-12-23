//! What an app gets with a request: a connection, or a file with its name.
use sumi_proto::{
    BAD_MESSAGE, Status,
    app::{Document, Packet, label},
};

pub struct Transfer<H> {
    handle: H,
    name: Option<String>,
}
impl<H> Transfer<H> {
    pub fn connection(handle: H) -> Self {
        Self { handle, name: None }
    }
    /// Takes any name. The app gets its clean form.
    pub fn document(file: H, name: &str) -> Self {
        Self {
            handle: file,
            name: Some(label(name)),
        }
    }
    /// What the app learns about the file. None for a connection.
    pub fn details(&self) -> Option<Document<'_>> {
        self.name.as_deref().map(|name| Document {
            // Always false until apps can save to an opened file.
            writable: false,
            name,
        })
    }
    pub fn handle(&self) -> &H {
        &self.handle
    }
    pub fn into_handle(self) -> H {
        self.handle
    }
}

/// The message for an app. It is refused if the event and what goes with it do
/// not belong together, so a file never travels without its name.
pub fn encode<H>(
    packet: Packet,
    transfer: Option<&Transfer<H>>,
    out: &mut [u8],
) -> Result<usize, Status> {
    if let Some(document) = transfer.and_then(Transfer::details) {
        return document.encode(&packet, out);
    }
    if packet.handles() != usize::from(transfer.is_some()) {
        return Err(BAD_MESSAGE);
    }
    packet.encode(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_proto::app::{DOCUMENT_MAX, Event, Instance, Intent, SIZE};

    fn send(event: Event, t: Option<Transfer<()>>) -> Result<(Packet, Option<String>), Status> {
        let p = Packet {
            instance: Instance {
                session: 1,
                serial: 2,
            },
            request: 3,
            event,
        };
        let mut b = [0; DOCUMENT_MAX];
        let n = encode(p, t.as_ref(), &mut b)?;
        let (got, document) = Packet::receive(&b[..n], usize::from(t.is_some())).unwrap();
        assert_eq!(got, p);
        assert!(document.is_none_or(|d| !d.writable));
        assert!(document.is_some() || n == SIZE);
        Ok((got, document.map(|d| d.name.to_owned())))
    }

    #[test]
    fn an_app_gets_the_clean_name_of_an_opened_file() {
        let long = "犬".repeat(200);
        for (name, shown) in [
            ("犬 notes.txt", "犬 notes.txt"),
            ("a\x1b[2J\n.txt", "a\u{fffd}[2J\u{fffd}.txt"),
            ("a\u{202e}b", "a\u{fffd}b"),
            ("", sumi_proto::app::UNNAMED),
            (&long, &long[..255]),
        ] {
            let sent = send(
                Event::Deliver(Intent::Documents),
                Some(Transfer::document((), name)),
            );
            assert_eq!(sent.unwrap().1.as_deref(), Some(shown));
        }
    }

    #[test]
    fn a_file_and_its_name_never_travel_apart() {
        let documents = Event::Deliver(Intent::Documents);
        assert_eq!(send(documents, None), Err(BAD_MESSAGE));
        assert_eq!(
            send(documents, Some(Transfer::connection(()))),
            Err(BAD_MESSAGE)
        );
        for event in [
            Event::Context(Intent::Documents),
            Event::Deliver(Intent::Action),
            Event::Deliver(Intent::Reopen),
        ] {
            assert_eq!(
                send(event, Some(Transfer::document((), "a"))),
                Err(BAD_MESSAGE)
            );
        }
        let action = Event::Deliver(Intent::Action);
        assert!(send(action, Some(Transfer::connection(()))).is_ok());
        assert_eq!(send(action, None), Err(BAD_MESSAGE));
        let reopen = Event::Deliver(Intent::Reopen);
        assert!(send(reopen, None).is_ok());
        assert_eq!(
            send(reopen, Some(Transfer::connection(()))),
            Err(BAD_MESSAGE)
        );
    }
}
