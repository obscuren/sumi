//! Private session endpoints. The server owns the peer mapping and
//! directions. Never accept a caller identity from a request body.
use super::{
    Error, Peer, Result,
    semantics::{PART, Request, Snapshot, Surface, Synthetic},
};
use sumi_proto::window::admission::{Binding, Evidence, Purpose};
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Message {
    Start(u64),
    /// Only for a snapshot that fits one part. Larger ones fail with `TooLarge`.
    Publish(Snapshot),
    Inspect,
    Invoke(Request),
    Perform(Synthetic),
    Denied,
    Applied,
    Cancelled,
    Input(Evidence),
    Document(String),
    Save(String),
    Saved,
    Fetch(u64),
    Data(u64, String),
    Insert(u64, String),
    Accepted(u64),
    Offered(u64),
    Ready,
    End,
    Primary(bool),
    Selected(u64),
    FetchPrimary(u64, u64),
    DragMotion,
    DragRelease,
    DragCancel,
    Preview(bool),
    FetchDrag(u64),
    DropText(u64, String),
    /// Offer rich bytes alongside plain text or prefer them on paste.
    RichInput(Evidence),
    FetchRich(u64),
    RichData(u64, Vec<u8>),
    InsertRich(u64, Vec<u8>),
    MoveInput(Evidence),
    DropMove(u64, String),
    /// Destination confirms successful publication for this fetch ticket.
    Published(u64),
    /// Broker confirms the original move gesture and its fetch ticket.
    Moved(u64, u64),
    /// Endpoint understands DropMove. No grant or acceptance is implied.
    MoveSupport,
    /// Opt in to gesture-bound fetch and cancellation replies.
    DragCopy(Evidence),
    DragMove(Evidence),
    /// Original press serial and broker transfer ticket.
    FetchSelection(u64, u64),
    DragCancelled(u64),
    /// Negative response to one broker transfer ticket.
    Refused(u64),
}
/// The longest text, rich bytes or part of a snapshot in one message.
const MAX: usize = PART;
const MAX_WIRE: usize = MAX + 32;
fn get<const N: usize>(b: &mut &[u8]) -> Result<[u8; N]> {
    b.split_off(..N)
        .ok_or(Error::Invalid)?
        .try_into()
        .map_err(|_| Error::Invalid)
}
fn number(b: &mut &[u8]) -> Result<u64> {
    let n = u64::from_le_bytes(get(b)?);
    if n == 0 {
        return Err(Error::Invalid);
    }
    Ok(n)
}
fn read_bytes<'a>(b: &mut &'a [u8]) -> Result<&'a [u8]> {
    let len = u16::from_le_bytes(get(b)?) as usize;
    if len > MAX {
        return Err(Error::TooLarge);
    }
    b.split_off(..len).ok_or(Error::Invalid)
}
fn read_text(b: &mut &[u8]) -> Result<String> {
    let bytes = read_bytes(b)?;
    Ok(std::str::from_utf8(bytes)
        .map_err(|_| Error::Invalid)?
        .into())
}
fn write_bytes(b: &mut Vec<u8>, s: &[u8]) -> Result<()> {
    if s.len() > MAX {
        return Err(Error::TooLarge);
    }
    b.extend((s.len() as u16).to_le_bytes());
    b.extend(s);
    Ok(())
}
fn request(b: &mut &[u8]) -> Result<Request> {
    let surface = Surface {
        session: number(b)?,
        generation: number(b)?,
        window: number(b)?,
    };
    let q = Request {
        surface,
        revision: number(b)?,
        node: number(b)?,
        action: get::<1>(b)?[0],
    };
    if !q.action.is_power_of_two() {
        return Err(Error::Invalid);
    }
    Ok(q)
}
fn write_request(b: &mut Vec<u8>, q: Request) {
    for n in [
        q.surface.session,
        q.surface.generation,
        q.surface.window,
        q.revision,
        q.node,
    ] {
        b.extend(n.to_le_bytes())
    }
    b.push(q.action)
}
impl Message {
    pub fn encode(&self) -> Result<Vec<u8>> {
        use Message::*;
        let mut b = b"SX01".to_vec();
        b.push(match self {
            Start(_) => 1,
            Publish(_) => 2,
            Inspect => 3,
            Invoke(_) => 4,
            Perform(_) => 5,
            Denied => 6,
            Applied => 7,
            Cancelled => 8,
            Input(_) => 9,
            Document(_) => 10,
            Save(_) => 11,
            Saved => 12,
            Fetch(_) => 13,
            Data(..) => 14,
            Insert(..) => 15,
            Accepted(_) => 16,
            Offered(_) => 17,
            Ready => 18,
            End => 19,
            Primary(false) => 20,
            Primary(true) => 21,
            Selected(_) => 22,
            FetchPrimary(..) => 23,
            DragMotion => 24,
            DragRelease => 25,
            DragCancel => 26,
            Preview(false) => 27,
            Preview(true) => 28,
            FetchDrag(_) => 29,
            DropText(..) => 30,
            RichInput(_) => 31,
            FetchRich(_) => 32,
            RichData(..) => 33,
            InsertRich(..) => 34,
            MoveInput(q) if q.purpose != Purpose::Drag => return Err(Error::Invalid),
            MoveInput(_) => 35,
            DropMove(..) => 36,
            Published(_) => 37,
            Moved(..) => 38,
            MoveSupport => 39,
            DragCopy(q) | DragMove(q) if q.purpose != Purpose::Drag || q.serial == 0 => {
                return Err(Error::Invalid);
            }
            DragCopy(_) => 40,
            DragMove(_) => 41,
            FetchSelection(..) => 42,
            DragCancelled(_) => 43,
            Refused(_) => 44,
        });
        match self {
            Start(n) | Fetch(n) | FetchRich(n) | Offered(n) | Accepted(n) | Selected(n)
            | FetchDrag(n) | Published(n) | DragCancelled(n) | Refused(n) => {
                if *n == 0 {
                    return Err(Error::Invalid);
                }
                b.extend(n.to_le_bytes())
            }
            FetchPrimary(id, v) | Moved(id, v) | FetchSelection(id, v) => {
                if *id == 0 || *v == 0 {
                    return Err(Error::Invalid);
                }
                b.extend(id.to_le_bytes());
                b.extend(v.to_le_bytes());
            }
            Publish(s) => match s.parts()?.as_slice() {
                [part] => b.extend(part),
                _ => return Err(Error::TooLarge),
            },
            Invoke(q) => write_request(&mut b, *q),
            Perform(s) => {
                b.extend(s.caller.uid.to_le_bytes());
                b.extend(s.caller.app.to_le_bytes());
                b.extend(s.caller.pid.to_le_bytes());
                if s.caller.session != s.request.surface.session {
                    return Err(Error::Invalid);
                }
                write_request(&mut b, s.request)
            }
            RichData(n, bytes) | InsertRich(n, bytes) => {
                if *n == 0 || bytes.is_empty() {
                    return Err(Error::Invalid);
                }
                b.extend(n.to_le_bytes());
                write_bytes(&mut b, bytes)?;
            }
            Input(q) | RichInput(q) | MoveInput(q) | DragCopy(q) | DragMove(q) => {
                b.extend(&q.encode(Binding::default())[52..])
            }
            Document(s) | Save(s) => write_bytes(&mut b, s.as_bytes())?,
            Data(n, s) | Insert(n, s) | DropText(n, s) | DropMove(n, s) => {
                if *n == 0 {
                    return Err(Error::Invalid);
                }
                b.extend(n.to_le_bytes());
                write_bytes(&mut b, s.as_bytes())?;
            }
            _ => {}
        }
        Ok(b)
    }
    pub fn decode(mut b: &[u8]) -> Result<Self> {
        use Message::*;
        if b.len() > MAX_WIRE || get::<4>(&mut b)? != *b"SX01" {
            return Err(Error::Invalid);
        }
        let tag = get::<1>(&mut b)?[0];
        let msg = match tag {
            1 => Start(number(&mut b)?),
            2 => return Snapshot::from_part(b).map(Publish),
            3 => Inspect,
            4 => Invoke(request(&mut b)?),
            5 => {
                let uid = u32::from_le_bytes(get(&mut b)?);
                let app = number(&mut b)?;
                let pid = number(&mut b)?;
                let request = request(&mut b)?;
                let caller = Peer {
                    session: request.surface.session,
                    uid,
                    app,
                    pid,
                };
                Perform(Synthetic { caller, request })
            }
            6 => Denied,
            7 => Applied,
            8 => Cancelled,
            9 | 31 | 35 | 40 | 41 => {
                let mut buf = Evidence {
                    purpose: sumi_proto::window::admission::Purpose::Active,
                    epoch: 0,
                    serial: 0,
                }
                .encode(Binding::default());
                buf[52..].copy_from_slice(&get::<18>(&mut b)?);
                let proof = Evidence::decode(&buf).map_err(|_| Error::Invalid)?;
                if matches!(tag, 35 | 40 | 41) {
                    if proof.purpose != Purpose::Drag {
                        return Err(Error::Invalid);
                    }
                    match tag {
                        35 => MoveInput(proof),
                        _ if proof.serial == 0 => return Err(Error::Invalid),
                        40 => DragCopy(proof),
                        _ => DragMove(proof),
                    }
                } else if tag == 31 {
                    RichInput(proof)
                } else {
                    Input(proof)
                }
            }
            10 => Document(read_text(&mut b)?),
            11 => Save(read_text(&mut b)?),
            12 => Saved,
            13 => Fetch(number(&mut b)?),
            14 => Data(number(&mut b)?, read_text(&mut b)?),
            15 => Insert(number(&mut b)?, read_text(&mut b)?),
            16 => Accepted(number(&mut b)?),
            17 => Offered(number(&mut b)?),
            18 => Ready,
            19 => End,
            20 => Primary(false),
            21 => Primary(true),
            22 => Selected(number(&mut b)?),
            23 => FetchPrimary(number(&mut b)?, number(&mut b)?),
            24 => DragMotion,
            25 => DragRelease,
            26 => DragCancel,
            27 => Preview(false),
            28 => Preview(true),
            29 => FetchDrag(number(&mut b)?),
            30 => DropText(number(&mut b)?, read_text(&mut b)?),
            32 => FetchRich(number(&mut b)?),
            33 | 34 => {
                let id = number(&mut b)?;
                let bytes = read_bytes(&mut b)?;
                if bytes.is_empty() {
                    return Err(Error::Invalid);
                }
                if tag == 33 {
                    RichData(id, bytes.into())
                } else {
                    InsertRich(id, bytes.into())
                }
            }
            36 => DropMove(number(&mut b)?, read_text(&mut b)?),
            37 => Published(number(&mut b)?),
            38 => Moved(number(&mut b)?, number(&mut b)?),
            39 => MoveSupport,
            42 => FetchSelection(number(&mut b)?, number(&mut b)?),
            43 => DragCancelled(number(&mut b)?),
            44 => Refused(number(&mut b)?),
            _ => return Err(Error::Invalid),
        };
        if !b.is_empty() {
            return Err(Error::Invalid);
        }
        Ok(msg)
    }
}
#[cfg(target_os = "sumi")]
pub mod channel {
    use super::*;
    use sumi_rt::{
        Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, channel_read, channel_write, wait_one,
    };
    pub fn send(h: Handle, m: &Message) -> Result<()> {
        channel_write(h, &m.encode()?, &[]).map_err(|_| Error::Unavailable)
    }
    pub fn receive(
        h: Handle,
        expected: Option<sumi_proto::Stamp>,
        until: u64,
    ) -> Result<(sumi_proto::Stamp, Message)> {
        wait_one(h, SIG_READABLE | SIG_PEER_CLOSED, until).map_err(|_| Error::Unavailable)?;
        let mut b = vec![0; MAX_WIRE];
        let mut info = MsgInfo::default();
        channel_read(h, &mut b, &mut [], &mut info).map_err(|_| Error::Unavailable)?;
        if info.stamp.pid == 0 || info.handles != 0 || expected.is_some_and(|s| s != info.stamp) {
            return Err(Error::Denied);
        }
        Ok((info.stamp, Message::decode(&b[..info.bytes as usize])?))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use Message::*;
    #[test]
    fn a_snapshot_goes_in_one_message_or_not_at_all() {
        use crate::semantics::{Node, Role, state};
        let surface = Surface {
            session: 1,
            generation: 2,
            window: 3,
        };
        let mut s = Snapshot::new(surface, 1);
        s.nodes = vec![Node::new(1, None, Role::Group)];
        let row = |id| Node {
            label: "x".repeat(1_000),
            ..Node::new(id, Some(1), Role::Row)
        };
        // As long as one part can be.
        s.nodes.extend((2..49).map(row));
        let b = Publish(s.clone()).encode().unwrap();
        assert!(b.len() > MAX - 2_000 && b.len() < MAX_WIRE);
        assert_eq!(Message::decode(&b), Ok(Publish(s.clone())));
        for i in (0..b.len()).step_by(7) {
            assert!(Message::decode(&b[..i]).is_err());
        }
        // One of two parts is not a snapshot.
        s.nodes.extend((49..60).map(row));
        assert_eq!(Publish(s.clone()).encode(), Err(Error::TooLarge));
        let mut half = b"SX01\x02".to_vec();
        half.extend(&s.parts().unwrap()[0]);
        assert_eq!(Message::decode(&half), Err(Error::Invalid));
        // Nor can a wrong one be sent.
        s.nodes.truncate(2);
        s.nodes[1].states = state::PRIVATE;
        assert_eq!(Publish(s).encode(), Err(Error::Invalid));
    }
    #[test]
    fn strict_frames() {
        let q = Request {
            surface: Surface {
                session: 1,
                generation: 2,
                window: 3,
            },
            node: 4,
            revision: 6,
            action: 2,
        };
        for msg in [
            Inspect,
            Invoke(q),
            Perform(Synthetic {
                request: q,
                caller: Peer {
                    session: 1,
                    uid: 0,
                    app: 2,
                    pid: 3,
                },
            }),
            Input(Evidence {
                purpose: sumi_proto::window::admission::Purpose::Paste,
                epoch: 7,
                serial: 8,
            }),
            Save("draft".into()),
            Data(14, "café".into()),
            Fetch(22),
            RichInput(Evidence {
                purpose: sumi_proto::window::admission::Purpose::Paste,
                epoch: 7,
                serial: 8,
            }),
            FetchRich(23),
            RichData(23, vec![0, 255]),
            InsertRich(23, vec![0, 255]),
            Primary(false),
            Primary(true),
            Selected(9),
            FetchPrimary(1, 9),
            DragMotion,
            DragRelease,
            DragCancel,
            Preview(true),
            Preview(false),
            FetchDrag(7),
            DropText(1, "copy".into()),
            MoveInput(Evidence {
                purpose: Purpose::Drag,
                epoch: 7,
                serial: 8,
            }),
            DropMove(2, "move".into()),
            Published(2),
            Moved(8, 2),
            MoveSupport,
            DragCopy(Evidence {
                purpose: Purpose::Drag,
                epoch: 7,
                serial: 8,
            }),
            DragMove(Evidence {
                purpose: Purpose::Drag,
                epoch: 7,
                serial: 8,
            }),
            FetchSelection(8, 2),
            DragCancelled(8),
            Refused(2),
            End,
        ] {
            let mut b = msg.encode().unwrap();
            assert_eq!(Message::decode(&b), Ok(msg));
            for i in 0..b.len() {
                assert!(Message::decode(&b[..i]).is_err());
            }
            b.push(0);
            assert!(Message::decode(&b).is_err())
        }
        let paste = Evidence {
            purpose: Purpose::Paste,
            epoch: 7,
            serial: 8,
        };
        assert!(MoveInput(paste).encode().is_err());
        let mut forged = Input(paste).encode().unwrap();
        for tag in [35, 40, 41] {
            forged[4] = tag;
            assert!(Message::decode(&forged).is_err());
        }
        assert!(DragCopy(paste).encode().is_err());
        assert!(DragMove(paste).encode().is_err());
        assert!(FetchSelection(0, 2).encode().is_err());
        assert!(DragCancelled(0).encode().is_err());
        assert!(Refused(0).encode().is_err());
        assert!(Published(0).encode().is_err());
        assert!(Moved(8, 0).encode().is_err());
        assert!(Data(1, "x".repeat(MAX + 1)).encode().is_err());
        assert!(RichData(0, vec![1]).encode().is_err());
        assert!(RichData(1, vec![]).encode().is_err());
        assert!(InsertRich(1, vec![0; MAX + 1]).encode().is_err());
        let max = RichData(1, vec![255; MAX]);
        assert_eq!(Message::decode(&max.encode().unwrap()), Ok(max));
    }
}
