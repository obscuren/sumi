//! A snapshot on its way: parts of whole records, each small enough for one message.
use super::*;

/// How long a part is at most.
pub const PART: usize = 48 * 1024;
/// How long all parts of a snapshot are together at most.
pub const TOTAL: usize = 1 << 20;
/// How many parts a snapshot has at most.
pub const PARTS: usize = 32;
const MAGIC: &[u8; 4] = b"SMT2";
const HEADER: usize = 44;
/// The kind and the length before each record.
const RECORD: usize = 5;
/// Records from here on are for later versions, and a reader that does not know them goes on.
const LATER: u8 = 128;
/// What a column is worth, right after the node of its header. Readers from before this go on without it.
const WORTH: u8 = 130;

/// What a snapshot is made of, in the order of the kinds.
#[derive(Clone, Copy)]
pub(super) enum Record<'a> {
    /// The open thing, the subject without its items, and the number of commands not given.
    Subject(&'a Snapshot),
    Item(&'a Item),
    Command(&'a CommandNote),
    Node(&'a Node),
    Worth(u64, &'a Worth),
}
/// Takes the bytes of a record, or only counts them.
trait Out {
    fn put(&mut self, b: &[u8]);
    fn text(&mut self, s: &str) {
        self.put(&(s.len() as u16).to_le_bytes());
        self.put(s.as_bytes())
    }
    fn thing(&mut self, t: &Thing) {
        self.text(&t.kind);
        self.text(&t.media);
        self.text(&t.name)
    }
}
impl Out for Vec<u8> {
    fn put(&mut self, b: &[u8]) {
        self.extend(b)
    }
}
struct Size(usize);
impl Out for Size {
    fn put(&mut self, b: &[u8]) {
        self.0 += b.len()
    }
}
impl Record<'_> {
    fn kind(self) -> u8 {
        match self {
            Self::Subject(_) => 1,
            Self::Item(_) => 2,
            Self::Command(_) => 3,
            Self::Node(_) => 4,
            Self::Worth(..) => WORTH,
        }
    }
    /// How long its body is.
    pub(super) fn size(self) -> usize {
        let mut size = Size(0);
        self.write(&mut size);
        size.0
    }
    fn write(self, b: &mut impl Out) {
        match self {
            Self::Subject(s) => {
                b.put(&s.more_commands.to_le_bytes());
                b.put(&[s.open.is_some() as u8]);
                if let Some(t) = &s.open {
                    b.thing(t)
                }
                let mut place = |tag: u8, node: u64, total: u64| {
                    b.put(&[tag]);
                    b.put(&node.to_le_bytes());
                    b.put(&total.to_le_bytes())
                };
                match &s.subject {
                    Subject::Nothing => b.put(&[0]),
                    Subject::Items { node, total, .. } => place(1, *node, *total),
                    Subject::Text { node, text, total } => {
                        place(2, *node, *total);
                        b.text(text)
                    }
                }
            }
            Self::Item(i) => {
                b.put(&i.key.to_le_bytes());
                b.put(&[i.thing.is_some() as u8]);
                if let Some(t) = &i.thing {
                    b.thing(t)
                }
                b.put(&[i.cells.len() as u8]);
                for (column, text) in &i.cells {
                    b.text(column);
                    b.text(text)
                }
            }
            Self::Command(c) => {
                b.text(&c.id);
                b.text(&c.label);
                b.text(&c.what);
                b.put(&[c.effect as u8, c.undo as u8, c.enabled as u8]);
                b.put(&[c.arguments.len() as u8]);
                for (name, kind) in &c.arguments {
                    b.text(name);
                    b.put(&[*kind as u8])
                }
            }
            Self::Node(n) => {
                b.put(&n.id.to_le_bytes());
                b.put(&n.parent.unwrap_or(0).to_le_bytes());
                let there = [
                    n.bounds.is_some(),
                    n.value.is_some(),
                    n.position.is_some(),
                    n.rows.is_some(),
                    n.key.is_some(),
                    n.thing.is_some(),
                    n.enabled,
                    n.focused,
                ];
                let bits = there.iter().rev().fold(0, |b, there| b << 1 | *there as u8);
                b.put(&[n.role as u8, bits, n.actions]);
                b.put(&n.states.to_le_bytes());
                b.put(&n.more.to_le_bytes());
                b.text(&n.label);
                b.text(&n.description);
                if let Some(r) = n.bounds {
                    for v in [r.x, r.y, r.w, r.h] {
                        b.put(&v.to_le_bytes())
                    }
                }
                if let Some(value) = &n.value {
                    b.text(value)
                }
                let place = n.position.map(|p| [p.at, p.of]);
                for v in place.iter().flatten().chain(&n.rows).chain(&n.key) {
                    b.put(&v.to_le_bytes())
                }
                if let Some(t) = &n.thing {
                    b.thing(t)
                }
                b.put(&[n.cells.len() as u8]);
                n.cells.iter().for_each(|cell| b.text(cell))
            }
            Self::Worth(node, worth) => {
                b.put(&node.to_le_bytes());
                b.put(&[worth.digits]);
                b.text(&worth.unit)
            }
        }
    }
}
/// How records go into parts: each into the last one if it has room, and never in two pieces.
/// Whether a snapshot fits and how it is written follow from this alone.
#[derive(Default)]
pub(super) struct Packing {
    parts: usize,
    last: usize,
    total: usize,
}
impl Packing {
    /// Add a record with a body of this size. Returns whether it begins a part.
    pub(super) fn add(&mut self, body: usize) -> Result<bool> {
        let size = RECORD + body;
        let begins = self.parts == 0 || self.last + size > PART;
        if begins {
            self.parts += 1;
            self.last = HEADER;
            self.total += HEADER
        }
        self.last += size;
        self.total += size;
        if self.last > PART || self.parts > PARTS || self.total > TOTAL {
            return Err(Error::TooLarge);
        }
        Ok(begins)
    }
}
impl Node {
    pub(super) fn records(&self) -> impl Iterator<Item = Record<'_>> {
        let worth = self.worth.iter().map(|w| Record::Worth(self.id, w));
        std::iter::once(Record::Node(self)).chain(worth)
    }
}
impl Snapshot {
    /// All but the nodes.
    pub(super) fn head(&self) -> impl Iterator<Item = Record<'_>> {
        let items: &[Item] = match &self.subject {
            Subject::Items { items, .. } => items,
            _ => &[],
        };
        std::iter::once(Record::Subject(self))
            .chain(items.iter().map(Record::Item))
            .chain(self.commands.iter().map(Record::Command))
    }
    pub(super) fn records(&self) -> impl Iterator<Item = Record<'_>> {
        self.head().chain(self.nodes.iter().flat_map(Node::records))
    }
    /// The messages that carry it, in their order. Fails if `check` does, so nothing that is
    /// hidden can be written.
    pub fn parts(&self) -> Result<Vec<Vec<u8>>> {
        self.check()?;
        self.split()
    }
    pub(super) fn split(&self) -> Result<Vec<Vec<u8>>> {
        let mut packing = Packing::default();
        let mut parts: Vec<(Vec<u8>, u16)> = Vec::new();
        for r in self.records() {
            if packing.add(r.size())? {
                parts.push((vec![0; HEADER], 0))
            }
            let Some((b, records)) = parts.last_mut() else {
                return Err(Error::Invalid);
            };
            let start = b.len();
            b.extend([r.kind(), 0, 0, 0, 0]);
            r.write(b);
            let size = (b.len() - start - RECORD) as u32;
            b[start + 1..start + RECORD].copy_from_slice(&size.to_le_bytes());
            *records += 1;
        }
        let of = parts.len() as u16;
        let done = |(at, (mut b, records)): (usize, (Vec<u8>, u16))| {
            let header = Header {
                surface: self.surface,
                revision: self.revision,
                at: at as u16,
                of,
                cut_short: self.cut_short,
                records,
            };
            b[..HEADER].copy_from_slice(&header.write());
            b
        };
        Ok(parts.into_iter().enumerate().map(done).collect())
    }
    /// Read a snapshot that is whole in one part, of whatever window it names.
    pub(crate) fn from_part(part: &[u8]) -> Result<Self> {
        let surface = Header::read(&mut Reader(part))?.surface;
        Assembler::new(surface).push(part)?.ok_or(Error::Invalid)
    }
}
#[derive(Clone, Copy, Eq, PartialEq)]
struct Header {
    surface: Surface,
    revision: u64,
    at: u16,
    of: u16,
    cut_short: bool,
    records: u16,
}
impl Header {
    fn write(self) -> [u8; HEADER] {
        let mut b = [0; HEADER];
        let s = self.surface;
        b[..4].copy_from_slice(MAGIC);
        for (i, v) in [s.session, s.generation, s.window, self.revision]
            .into_iter()
            .enumerate()
        {
            b[4 + i * 8..][..8].copy_from_slice(&v.to_le_bytes())
        }
        for (i, v) in [self.at, self.of, self.cut_short as u16, self.records]
            .into_iter()
            .enumerate()
        {
            b[36 + i * 2..][..2].copy_from_slice(&v.to_le_bytes())
        }
        b
    }
    fn read(b: &mut Reader<'_>) -> Result<Self> {
        if b.take(4)? != MAGIC {
            return Err(Error::Invalid);
        }
        Ok(Self {
            surface: Surface {
                session: b.u64()?,
                generation: b.u64()?,
                window: b.u64()?,
            },
            revision: b.u64()?,
            at: b.u16()?,
            of: b.u16()?,
            cut_short: match b.u16()? {
                0 => false,
                1 => true,
                _ => return Err(Error::Invalid),
            },
            records: b.u16()?,
        })
    }
}
/// Reads what is left of a part. Every length is checked before anything is copied.
struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, size: usize) -> Result<&'a [u8]> {
        self.0.split_off(..size).ok_or(Error::Invalid)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.take(N)?.try_into().map_err(|_| Error::Invalid)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(u8::from_le_bytes(self.array()?))
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }
    fn flag(&mut self) -> Result<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Error::Invalid),
        }
    }
    fn text(&mut self, limit: usize) -> Result<String> {
        let size = self.u16()?.into();
        if size > limit {
            return Err(Error::TooLarge);
        }
        let text = std::str::from_utf8(self.take(size)?).map_err(|_| Error::Invalid)?;
        Ok(text.into())
    }
    fn list<T>(&mut self, limit: usize, one: fn(&mut Self) -> Result<T>) -> Result<Vec<T>> {
        let count = self.u8()?.into();
        if count > limit {
            return Err(Error::TooLarge);
        }
        (0..count).map(|_| one(self)).collect()
    }
    /// A field that may be missing.
    fn maybe<T>(
        &mut self,
        there: bool,
        f: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<Option<T>> {
        there.then(|| f(self)).transpose()
    }
    fn thing(&mut self) -> Result<Thing> {
        Ok(Thing {
            kind: self.text(KIND)?,
            media: self.text(MEDIA)?,
            name: self.text(NAME)?,
        })
    }
    fn end(&self) -> Result<()> {
        if !self.0.is_empty() {
            return Err(Error::Invalid);
        }
        Ok(())
    }
    /// The subject record, into a snapshot that says nothing yet.
    fn subject(&mut self, s: &mut Snapshot) -> Result<()> {
        s.more_commands = self.u16()?;
        let open = self.flag()?;
        s.open = self.maybe(open, Self::thing)?;
        s.subject = match self.u8()? {
            0 => Subject::Nothing,
            1 => Subject::Items {
                node: self.u64()?,
                total: self.u64()?,
                items: Vec::new(),
            },
            2 => {
                let (node, total) = (self.u64()?, self.u64()?);
                let text = self.text(SUBJECT)?;
                Subject::Text { node, text, total }
            }
            _ => return Err(Error::Invalid),
        };
        Ok(())
    }
    fn item(&mut self) -> Result<Item> {
        let key = self.u64()?;
        let there = self.flag()?;
        let thing = self.maybe(there, Self::thing)?;
        let cells = self.list(CELLS, |b| Ok((b.text(COLUMN)?, b.text(CELL)?)))?;
        Ok(Item { key, thing, cells })
    }
    fn command(&mut self) -> Result<CommandNote> {
        let (id, label) = (self.text(COMMAND_ID)?, self.text(COMMAND_TEXT)?);
        let what = self.text(COMMAND_TEXT)?;
        let effect = match self.u8()? {
            0 => Effect::Shows,
            1 => Effect::Changes,
            2 => Effect::Deletes,
            3 => Effect::SendsOut,
            _ => return Err(Error::Invalid),
        };
        let (undo, enabled) = (self.flag()?, self.flag()?);
        let arguments = self.list(ARGUMENTS, |b| {
            let name = b.text(ARGUMENT)?;
            let kind = match b.u8()? {
                0 => ArgumentKind::Text,
                1 => ArgumentKind::Number,
                2 => ArgumentKind::Flag,
                _ => return Err(Error::Invalid),
            };
            Ok((name, kind))
        })?;
        Ok(CommandNote {
            arguments,
            id,
            label,
            what,
            effect,
            undo,
            enabled,
        })
    }
    fn node(&mut self) -> Result<Node> {
        let id = self.u64()?;
        let parent = Some(self.u64()?).filter(|id| *id != 0);
        let role = Role::read(self.u8()?)?;
        let bits = self.u8()?;
        let there = |i: u8| bits >> i & 1 != 0;
        // Fields are read in the order they are written in here.
        Ok(Node {
            id,
            parent,
            role,
            actions: self.u8()?,
            states: self.u16()?,
            more: self.u64()?,
            label: self.text(LABEL)?,
            description: self.text(DESCRIPTION)?,
            bounds: self.maybe(there(0), |b| {
                Ok(Bounds {
                    x: b.u32()?,
                    y: b.u32()?,
                    w: b.u32()?,
                    h: b.u32()?,
                })
            })?,
            value: self.maybe(there(1), |b| b.text(VALUE))?,
            position: self.maybe(there(2), |b| {
                Ok(Position {
                    at: b.u64()?,
                    of: b.u64()?,
                })
            })?,
            rows: self.maybe(there(3), Self::u64)?,
            key: self.maybe(there(4), Self::u64)?,
            thing: self.maybe(there(5), Self::thing)?,
            cells: self.list(CELLS, |b| b.text(CELL))?,
            worth: None,
            enabled: there(6),
            focused: there(7),
        })
    }
}
/// Puts the parts of one snapshot together again.
///
/// Make a new one for each read. Two answers of a window can have the same revision and still
/// differ, as in where things are, so an assembler could not tell a late part of the last answer
/// from one of this.
///
/// The parts must come in order and without a gap. Whatever is wrong drops all that came before,
/// and then only a first part is taken. That is also so for the first part of a newer revision
/// while a set is not complete: it is refused with that set, and must be sent again. So the
/// assembler never holds more than one set, of at most [`TOTAL`]
/// bytes on the way and [`NODES`] nodes. It has no clock: whoever waits for the next part drops
/// the assembler when that takes too long.
pub struct Assembler {
    surface: Surface,
    begun: Option<Begun>,
}
/// A set of which parts are still to come.
struct Begun {
    next: Header,
    /// The kind of the last record.
    kind: u8,
    bytes: usize,
    snapshot: Snapshot,
}
impl Assembler {
    /// For one window. A part of any other is refused.
    pub fn new(surface: Surface) -> Self {
        Self {
            surface,
            begun: None,
        }
    }
    /// Take the next part. Returns the snapshot with the last one, checked, and is then empty.
    pub fn push(&mut self, part: &[u8]) -> Result<Option<Snapshot>> {
        // Taken out, so that every return below but the one for a good part drops the set.
        let begun = self.begun.take();
        if part.len() > PART {
            return Err(Error::TooLarge);
        }
        let mut b = Reader(part);
        let header = Header::read(&mut b)?;
        if header.surface != self.surface {
            return Err(Error::Stale);
        }
        let mut set = match begun {
            Some(set) => set,
            None if usize::from(header.of) > PARTS => return Err(Error::TooLarge),
            None => Begun::new(header),
        };
        let expected = Header {
            records: header.records,
            ..set.next
        };
        if header.revision != expected.revision {
            return Err(Error::Stale);
        }
        if header != expected || header.at >= header.of || header.records == 0 {
            return Err(Error::Invalid);
        }
        set.bytes += part.len();
        if set.bytes > TOTAL {
            return Err(Error::TooLarge);
        }
        for _ in 0..header.records {
            let kind = b.u8()?;
            let size = b.u32()? as usize;
            set.record(kind, b.take(size)?)?
        }
        b.end()?;
        set.next.at += 1;
        if set.next.at < set.next.of {
            self.begun = Some(set);
            return Ok(None);
        }
        // Without a subject record the last kind is still 0.
        if set.kind == 0 {
            return Err(Error::Invalid);
        }
        set.snapshot.check()?;
        Ok(Some(set.snapshot))
    }
}
impl Begun {
    fn new(first: Header) -> Self {
        Self {
            next: Header { at: 0, ..first },
            kind: 0,
            bytes: 0,
            snapshot: Snapshot {
                cut_short: first.cut_short,
                ..Snapshot::new(first.surface, first.revision)
            },
        }
    }
    fn record(&mut self, kind: u8, body: &[u8]) -> Result<()> {
        if kind == WORTH {
            let mut b = Reader(body);
            let id = b.u64()?;
            let worth = Worth {
                digits: b.u8()?,
                unit: b.text(UNIT * 4)?,
            };
            b.end()?;
            // `check` looks at the rest.
            let node = self.snapshot.nodes.last_mut();
            let node = node.filter(|n| n.id == id && n.worth.is_none());
            node.ok_or(Error::Invalid)?.worth = Some(worth);
            return Ok(());
        }
        if kind >= LATER {
            return Ok(());
        }
        // The subject comes once and first, and the others follow in the order of their kinds.
        if (kind == 1) != (self.kind == 0) || kind < self.kind {
            return Err(Error::Invalid);
        }
        self.kind = kind;
        let mut b = Reader(body);
        let s = &mut self.snapshot;
        match (kind, &mut s.subject) {
            (1, _) => b.subject(s)?,
            (2, Subject::Items { items, .. }) => add(items, ITEMS, b.item()?)?,
            (3, _) => add(&mut s.commands, COMMAND_COUNT, b.command()?)?,
            (4, _) => add(&mut s.nodes, NODES, b.node()?)?,
            _ => return Err(Error::Invalid),
        }
        b.end()
    }
}
fn add<T>(all: &mut Vec<T>, limit: usize, one: T) -> Result<()> {
    if all.len() >= limit {
        return Err(Error::TooLarge);
    }
    all.push(one);
    Ok(())
}
