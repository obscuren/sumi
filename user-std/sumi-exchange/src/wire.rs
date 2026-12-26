//! Private session endpoints. The server owns the peer mapping and
//! directions. Never accept a caller identity from a request body.
use super::{
    Error, Peer, Result,
    find::Query,
    semantics::{PART, Request, Snapshot, Surface, Synthetic},
};
use std::fmt;
use sumi_proto::window::admission::{Binding, Evidence, Purpose};
#[derive(Clone, Eq, PartialEq)]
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
    /// This endpoint answers `Describe`. Without it the broker never sends one.
    Describes,
    /// What is in this window? Serial, the window's id in `windowd`, and which part is wanted. Part 0
    /// asks for a new description. The others are of that one, under the same serial.
    Describe(u64, u64, u16),
    /// The part that was asked for. How many there are is in it.
    Described(u64, Vec<u8>),
    /// Which windows are there?
    Windows(u64),
    WindowRows(u64, Vec<WindowRow>),
    /// What is in the window of this row? As `Describe`, with [`WindowRow::window`].
    Read(u64, u64, u16),
    ReadPart(u64, Vec<u8>),
    /// There is no list, or no description. From an app or from the broker.
    ReadFailed(u64, ReadError),
    /// This endpoint answers `Find`. Without it the broker never sends one.
    Finds,
    /// Which rows of a table are these? Serial, the window's id in `windowd`, and which part of the answer is
    /// wanted, as in `Describe`. The question goes along each time, and only that of part 0 counts.
    Find(u64, u64, u16, Query),
    /// The part that was asked for, of [`find::parts`](super::find::parts). A refusal of the question is an
    /// answer too. If there is none, it is a `ReadFailed`.
    Found(u64, Vec<u8>),
    /// As `Find`, from a reader to the broker, with [`WindowRow::window`].
    Seek(u64, u64, u16, Query),
    SeekPart(u64, Vec<u8>),
}
/// It says how much there is, and never a text, a title or the bytes of an answer. What has no line of its own
/// here goes by its number.
impl fmt::Debug for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use Message::*;
        let (name, serial, len) = match self {
            Data(n, text) => ("Data", n, text.len()),
            Insert(n, text) => ("Insert", n, text.len()),
            DropText(n, text) => ("DropText", n, text.len()),
            DropMove(n, text) => ("DropMove", n, text.len()),
            RichData(n, bytes) => ("RichData", n, bytes.len()),
            InsertRich(n, bytes) => ("InsertRich", n, bytes.len()),
            Described(n, bytes) => ("Described", n, bytes.len()),
            ReadPart(n, bytes) => ("ReadPart", n, bytes.len()),
            Found(n, bytes) => ("Found", n, bytes.len()),
            SeekPart(n, bytes) => ("SeekPart", n, bytes.len()),
            WindowRows(n, rows) => return write!(f, "WindowRows({n}, {} rows)", rows.len()),
            Windows(n) => return write!(f, "Windows({n})"),
            Describe(n, window, part) => return write!(f, "Describe({n}, {window}, {part})"),
            Read(n, window, part) => return write!(f, "Read({n}, {window}, {part})"),
            Find(n, window, part, q) => return write!(f, "Find({n}, {window}, {part}, {q:?})"),
            Seek(n, window, part, q) => return write!(f, "Seek({n}, {window}, {part}, {q:?})"),
            ReadFailed(n, why) => return write!(f, "ReadFailed({n}, {why:?})"),
            _ => {
                let tag = self.encode().ok().and_then(|b| b.get(4).copied());
                return write!(f, "Message {}", tag.unwrap_or(0));
            }
        };
        write!(f, "{name}({serial}, {len} bytes)")
    }
}
/// One window in the list that a reader gets. The title and the name are texts of the app.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WindowRow {
    /// Names the window when it is read.
    pub window: u64,
    pub title: String,
    pub app: String,
    pub minimized: bool,
    /// On the desktop that the person looks at.
    pub here: bool,
    /// The app can say what is in it.
    pub describes: bool,
    /// Tells the window from others that had its id. 0 if there is nothing to read.
    pub generation: u64,
}
/// Why a window was not read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReadError {
    /// This program may not read windows.
    Denied = 1,
    /// The window is closed, or its app is about to end.
    Gone,
    /// The app does not say what is in its windows, or cannot for this one.
    NotDescribed,
    /// The app did not answer in time, or has this description no more.
    NoAnswer,
    /// The screen is locked, a question of the system is open, the reader is not in front, or the
    /// window is not on the desktop: minimised, on another one, or without a picture so far.
    NotNow,
    /// What the app said is no valid description.
    Bad,
    /// Another window is being read, or too many were read just before.
    Busy,
}
impl ReadError {
    const ALL: [Self; 7] = [
        Self::Denied,
        Self::Gone,
        Self::NotDescribed,
        Self::NoAnswer,
        Self::NotNow,
        Self::Bad,
        Self::Busy,
    ];
}
/// How many windows a list has at most, and how long a text in it is.
const ROWS: usize = 8;
const ROW_TEXT: usize = 128;
/// The longest text, rich bytes or part of a snapshot in one message.
const MAX: usize = PART;
const MAX_WIRE: usize = MAX + 32;
pub(super) fn get<const N: usize>(b: &mut &[u8]) -> Result<[u8; N]> {
    b.split_off(..N)
        .ok_or(Error::Invalid)?
        .try_into()
        .map_err(|_| Error::Invalid)
}
pub(super) fn number(b: &mut &[u8]) -> Result<u64> {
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
pub(super) fn read_text(b: &mut &[u8]) -> Result<String> {
    let bytes = read_bytes(b)?;
    Ok(std::str::from_utf8(bytes)
        .map_err(|_| Error::Invalid)?
        .into())
}
pub(super) fn write_bytes(b: &mut Vec<u8>, s: &[u8]) -> Result<()> {
    if s.len() > MAX {
        return Err(Error::TooLarge);
    }
    b.extend((s.len() as u16).to_le_bytes());
    b.extend(s);
    Ok(())
}
fn read_row(b: &mut &[u8]) -> Result<WindowRow> {
    let window = number(b)?;
    let mut text = || {
        let text = read_text(b)?;
        if text.len() > ROW_TEXT {
            return Err(Error::TooLarge);
        }
        Ok(text)
    };
    let (title, app) = (text()?, text()?);
    let [flags] = get(b)?;
    if flags > 7 {
        return Err(Error::Invalid);
    }
    Ok(WindowRow {
        window,
        title,
        app,
        minimized: flags & 1 != 0,
        here: flags & 2 != 0,
        describes: flags & 4 != 0,
        generation: u64::from_le_bytes(get(b)?),
    })
}
fn write_row(b: &mut Vec<u8>, row: &WindowRow) -> Result<()> {
    if row.window == 0 {
        return Err(Error::Invalid);
    }
    b.extend(row.window.to_le_bytes());
    for text in [&row.title, &row.app] {
        write_bytes(b, &text.as_bytes()[..text.floor_char_boundary(ROW_TEXT)])?
    }
    b.push(row.minimized as u8 | (row.here as u8) << 1 | (row.describes as u8) << 2);
    b.extend(row.generation.to_le_bytes());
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
            Describes => 45,
            Describe(..) => 46,
            Described(..) => 47,
            Windows(_) => 48,
            WindowRows(..) => 49,
            Read(..) => 50,
            ReadPart(..) => 51,
            ReadFailed(..) => 52,
            Finds => 70,
            Find(..) => 71,
            Found(..) => 72,
            Seek(..) => 73,
            SeekPart(..) => 74,
        });
        match self {
            Start(n) | Fetch(n) | FetchRich(n) | Offered(n) | Accepted(n) | Selected(n)
            | FetchDrag(n) | Published(n) | DragCancelled(n) | Refused(n) | Windows(n) => {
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
            RichData(n, bytes)
            | InsertRich(n, bytes)
            | Described(n, bytes)
            | ReadPart(n, bytes)
            | Found(n, bytes)
            | SeekPart(n, bytes) => {
                if *n == 0 || bytes.is_empty() {
                    return Err(Error::Invalid);
                }
                b.extend(n.to_le_bytes());
                write_bytes(&mut b, bytes)?;
            }
            Describe(n, window, part) | Read(n, window, part) => {
                if *n == 0 || *window == 0 {
                    return Err(Error::Invalid);
                }
                b.extend(n.to_le_bytes());
                b.extend(window.to_le_bytes());
                b.extend(part.to_le_bytes());
            }
            Find(n, window, part, q) | Seek(n, window, part, q) => {
                if *n == 0 || *window == 0 {
                    return Err(Error::Invalid);
                }
                b.extend(n.to_le_bytes());
                b.extend(window.to_le_bytes());
                b.extend(part.to_le_bytes());
                q.write(&mut b)?
            }
            WindowRows(n, rows) => {
                if *n == 0 {
                    return Err(Error::Invalid);
                }
                if rows.len() > ROWS {
                    return Err(Error::TooLarge);
                }
                b.extend(n.to_le_bytes());
                b.push(rows.len() as u8);
                for row in rows {
                    write_row(&mut b, row)?
                }
            }
            ReadFailed(n, why) => {
                if *n == 0 {
                    return Err(Error::Invalid);
                }
                b.extend(n.to_le_bytes());
                b.push(*why as u8);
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
            33 | 34 | 47 | 51 | 72 | 74 => {
                let id = number(&mut b)?;
                let bytes = read_bytes(&mut b)?;
                if bytes.is_empty() {
                    return Err(Error::Invalid);
                }
                match tag {
                    33 => RichData(id, bytes.into()),
                    34 => InsertRich(id, bytes.into()),
                    47 => Described(id, bytes.into()),
                    51 => ReadPart(id, bytes.into()),
                    72 => Found(id, bytes.into()),
                    _ => SeekPart(id, bytes.into()),
                }
            }
            36 => DropMove(number(&mut b)?, read_text(&mut b)?),
            37 => Published(number(&mut b)?),
            38 => Moved(number(&mut b)?, number(&mut b)?),
            39 => MoveSupport,
            42 => FetchSelection(number(&mut b)?, number(&mut b)?),
            43 => DragCancelled(number(&mut b)?),
            44 => Refused(number(&mut b)?),
            45 => Describes,
            46 | 50 => {
                let (id, window) = (number(&mut b)?, number(&mut b)?);
                let part = u16::from_le_bytes(get(&mut b)?);
                if tag == 46 {
                    Describe(id, window, part)
                } else {
                    Read(id, window, part)
                }
            }
            48 => Windows(number(&mut b)?),
            49 => {
                let id = number(&mut b)?;
                let [count] = get(&mut b)?;
                if usize::from(count) > ROWS {
                    return Err(Error::TooLarge);
                }
                let rows = (0..count).map(|_| read_row(&mut b));
                WindowRows(id, rows.collect::<Result<_>>()?)
            }
            52 => {
                let id = number(&mut b)?;
                let [why] = get(&mut b)?;
                let why = ReadError::ALL.into_iter().find(|e| *e as u8 == why);
                ReadFailed(id, why.ok_or(Error::Invalid)?)
            }
            70 => Finds,
            71 | 73 => {
                let (id, window) = (number(&mut b)?, number(&mut b)?);
                let part = u16::from_le_bytes(get(&mut b)?);
                let q = Query::read(&mut b)?;
                if tag == 71 {
                    Find(id, window, part, q)
                } else {
                    Seek(id, window, part, q)
                }
            }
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
    fn row() -> WindowRow {
        WindowRow {
            window: 7,
            title: "Orders – café".into(),
            app: "Print Shop".into(),
            minimized: false,
            here: true,
            describes: true,
            generation: 3,
        }
    }
    #[test]
    fn the_new_messages_decode_back() {
        let hidden = WindowRow {
            minimized: true,
            here: false,
            describes: false,
            generation: 0,
            ..row()
        };
        let mut all = vec![
            (45, Describes),
            (46, Describe(1, 2, 3)),
            (47, Described(1, vec![0, 255])),
            (48, Windows(1)),
            (49, WindowRows(1, vec![])),
            (49, WindowRows(1, vec![row(), hidden])),
            (49, WindowRows(1, vec![row(); 8])),
            (50, Read(1, 2, u16::MAX)),
            (51, ReadPart(1, vec![0, 255])),
        ];
        // Written out: another program can be built with other numbers.
        let why = [
            ReadError::Denied,
            ReadError::Gone,
            ReadError::NotDescribed,
            ReadError::NoAnswer,
            ReadError::NotNow,
            ReadError::Bad,
            ReadError::Busy,
        ];
        for (code, why) in why.into_iter().enumerate() {
            let b = ReadFailed(9, why).encode().unwrap();
            assert_eq!(b.last(), Some(&(code as u8 + 1)));
            all.push((52, ReadFailed(9, why)))
        }
        for (tag, msg) in all {
            let mut b = msg.encode().unwrap();
            assert_eq!(b[4], tag);
            assert_eq!(Message::decode(&b), Ok(msg));
            for i in 0..b.len() {
                assert!(Message::decode(&b[..i]).is_err());
            }
            b.push(0);
            assert!(Message::decode(&b).is_err())
        }
        for wrong in [
            Describe(0, 2, 0),
            Describe(1, 0, 0),
            Read(0, 2, 0),
            Read(1, 0, 0),
            Described(0, vec![1]),
            Described(1, vec![]),
            ReadPart(0, vec![1]),
            ReadPart(1, vec![]),
            Windows(0),
            WindowRows(0, vec![]),
            WindowRows(1, vec![row(); 9]),
            WindowRows(1, vec![WindowRow { window: 0, ..row() }]),
            ReadFailed(0, ReadError::Gone),
        ] {
            assert!(wrong.encode().is_err(), "{wrong:?}");
        }
        for code in [0, 8, 255] {
            let mut b = ReadFailed(9, ReadError::Gone).encode().unwrap();
            *b.last_mut().unwrap() = code;
            assert_eq!(Message::decode(&b), Err(Error::Invalid));
        }
        // No window has the number 0.
        for (msg, window) in [
            (Describe(1, 2, 0), 13),
            (Read(1, 2, 0), 13),
            (WindowRows(1, vec![row()]), 14),
        ] {
            let mut b = msg.encode().unwrap();
            b[window..window + 8].fill(0);
            assert_eq!(Message::decode(&b), Err(Error::Invalid), "{msg:?}");
        }
        // What nobody here would write.
        let good = WindowRows(1, vec![row()]).encode().unwrap();
        let mut b = good.clone();
        b[13] = 9;
        assert_eq!(Message::decode(&b), Err(Error::TooLarge));
        let mut b = good;
        let flags = b.len() - 9;
        b[flags] |= 8;
        assert_eq!(Message::decode(&b), Err(Error::Invalid));
    }
    #[test]
    fn a_debug_line_tells_no_content() {
        let row = WindowRow {
            title: "Heron".into(),
            app: "Heron".into(),
            ..WindowRow::default()
        };
        let text = || "Heron".to_owned();
        let bytes = || text().into_bytes();
        for (m, says) in [
            (Found(9, bytes()), "Found(9, 5 bytes)"),
            (SeekPart(9, bytes()), "SeekPart(9, 5 bytes)"),
            (Described(9, bytes()), "Described(9, 5 bytes)"),
            (ReadPart(9, bytes()), "ReadPart(9, 5 bytes)"),
            (RichData(9, bytes()), "RichData(9, 5 bytes)"),
            (InsertRich(9, bytes()), "InsertRich(9, 5 bytes)"),
            (Data(9, text()), "Data(9, 5 bytes)"),
            (Insert(9, text()), "Insert(9, 5 bytes)"),
            (DropText(9, text()), "DropText(9, 5 bytes)"),
            (DropMove(9, text()), "DropMove(9, 5 bytes)"),
            (WindowRows(9, vec![row]), "WindowRows(9, 1 rows)"),
            (ReadFailed(9, ReadError::Gone), "ReadFailed(9, Gone)"),
            (Read(9, 7, 2), "Read(9, 7, 2)"),
            (Document(text()), "Message 10"),
            (Describes, "Message 45"),
        ] {
            assert_eq!(format!("{m:?}"), says);
        }
    }
    #[test]
    fn the_numbers_are_pinned() {
        use crate::{
            find::{By, Filter, Query, Test, Value},
            semantics::Worth,
        };
        let q = Query {
            table: 6,
            filters: vec![Filter {
                column: 9,
                test: Test::AtLeast,
                value: Value::Amount(
                    20_000,
                    Worth {
                        digits: 2,
                        unit: "EUR".into(),
                    },
                ),
            }],
            sort: Some((By::Column(9), true)),
            first: 10,
            ..Query::default()
        };
        let longest = Query {
            filters: (1..5)
                .map(|column| Filter {
                    column,
                    test: Test::Contains,
                    value: Value::Text("é".repeat(128)),
                })
                .collect(),
            ..q.clone()
        };
        for (tag, msg) in [
            (70, Finds),
            (71, Find(1, 2, 3, q.clone())),
            (71, Find(1, 2, u16::MAX, longest)),
            (72, Found(1, vec![0, 255])),
            (72, Found(1, vec![255; PART])),
            (73, Seek(1, 2, 3, q.clone())),
            (74, SeekPart(1, vec![0, 255])),
        ] {
            let mut b = msg.encode().unwrap();
            assert_eq!(b[4], tag);
            assert_eq!(Message::decode(&b).as_ref(), Ok(&msg));
            for i in (0..b.len()).step_by(1 + b.len() / 2_000) {
                assert!(Message::decode(&b[..i]).is_err());
            }
            b.push(0);
            assert!(Message::decode(&b).is_err())
        }
        // Another program can be built with other numbers, so the whole question is written out.
        let b = Find(1, 2, 3, q.clone()).encode().unwrap();
        let mut bytes = b"SX01\x47".to_vec();
        bytes.extend([1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 3, 0]);
        bytes.extend([6, 0, 0, 0, 0, 0, 0, 0, 1]);
        bytes.extend([9, 0, 0, 0, 0, 0, 0, 0, 3, 1, 0x20, 0x4e, 0, 0, 0, 0, 0, 0]);
        bytes.extend([2, 3, 0, b'E', b'U', b'R']);
        bytes.extend([1, 1, 9, 0, 0, 0, 0, 0, 0, 0]);
        bytes.extend([0; 16]);
        bytes.extend([10, 0, 0, 0, 0, 0, 0]);
        assert_eq!(b, bytes);
        let bad = Query {
            table: 0,
            ..q.clone()
        };
        for wrong in [
            Find(0, 2, 0, q.clone()),
            Find(1, 0, 0, q.clone()),
            Seek(0, 2, 0, q.clone()),
            Seek(1, 0, 0, q),
            Find(1, 2, 0, bad),
            Found(0, vec![1]),
            Found(1, vec![]),
            SeekPart(0, vec![1]),
            SeekPart(1, vec![]),
        ] {
            assert!(wrong.encode().is_err(), "{wrong:?}");
        }
        // Those of rounds 3 and 4, and the one that stays free.
        for tag in (53..=69).chain(75..=77) {
            assert_eq!(
                Message::decode(&[b'S', b'X', b'0', b'1', tag]),
                Err(Error::Invalid)
            );
        }
    }
    #[test]
    fn a_long_text_in_a_list_is_cut_at_a_letter() {
        let long = WindowRow {
            title: format!("x{}", "é".repeat(100)),
            app: "a".repeat(129),
            ..row()
        };
        let b = WindowRows(1, vec![long]).encode().unwrap();
        let cut = WindowRow {
            title: format!("x{}", "é".repeat(63)),
            app: "a".repeat(128),
            ..row()
        };
        assert_eq!(Message::decode(&b), Ok(WindowRows(1, vec![cut])));
        // A sender that does not cut is refused.
        let mut b = b"SX01\x31".to_vec();
        b.extend(1u64.to_le_bytes());
        b.push(1);
        b.extend(7u64.to_le_bytes());
        write_bytes(&mut b, &[b'x'; 129]).unwrap();
        write_bytes(&mut b, b"Shop").unwrap();
        b.push(0);
        b.extend(3u64.to_le_bytes());
        assert_eq!(Message::decode(&b), Err(Error::TooLarge));
    }
    #[test]
    fn a_part_of_48_kib_fits_a_message() {
        for msg in [
            Described(u64::MAX, vec![255; 48 * 1024]),
            ReadPart(u64::MAX, vec![255; 48 * 1024]),
        ] {
            let b = msg.encode().unwrap();
            assert!(b.len() <= MAX_WIRE);
            assert_eq!(Message::decode(&b), Ok(msg));
        }
        let more = vec![0; 48 * 1024 + 1];
        assert_eq!(Described(1, more).encode(), Err(Error::TooLarge));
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
