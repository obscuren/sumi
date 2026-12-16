//! Client for scoped file recovery. No terminal dependencies.

use sumi_proto::{BAD_MESSAGE, BUSY, NO_SPACE, NOT_FOUND, kura::recovery::*};
pub use sumi_proto::{
    Status,
    kura::recovery::{Browse, CHUNK, Found, Item, Member},
};
pub mod text;
pub type Id = [u8; 16];
pub type Result<T> = std::result::Result<T, Status>;
pub fn parse_id(s: &str) -> Result<Id> {
    if s.len() != 32
        || !s
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    {
        return Err(BAD_MESSAGE);
    }
    let id = u128::from_str_radix(s, 16).map_err(|_| BAD_MESSAGE)?;
    if id == 0 {
        return Err(BAD_MESSAGE);
    }
    Ok(id.to_be_bytes())
}
pub fn hex(id: Id) -> String {
    format!("{:032x}", u128::from_be_bytes(id))
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source(String);
impl Source {
    pub fn new(path: &str) -> Result<Self> {
        relative(path)?;
        Ok(Self(path.into()))
    }
    pub fn path(&self) -> &str {
        &self.0
    }
}
/// One transport is one scoped directory connection. Closing it cancels
/// the session and drops any server-side reader, including on client death.
pub trait Transport {
    fn exchange(&mut self, query: &Browse) -> Result<Found>;
}
pub struct Recovery<T> {
    pub transport: T,
    pub source: Source,
    pub live: Option<Item>,
    pub groups: Vec<Vec<Member>>,
    cursor: u64,
    revision: Option<u64>,
    pub complete: bool,
    pub selected: Option<Member>,
}
impl<T: Transport> Recovery<T> {
    pub fn new(source: Source, transport: T) -> Self {
        Self {
            transport,
            source,
            live: None,
            groups: vec![],
            cursor: 0,
            revision: None,
            complete: false,
            selected: None,
        }
    }
    pub fn history(&mut self) -> Result<bool> {
        if self.complete {
            return Ok(false);
        }
        let mut q = Browse::history(self.source.path());
        q.cursor = self.cursor;
        let res = self.transport.exchange(&q);
        let r = match res {
            Err(BUSY) => {
                self.invalidate();
                return Err(BUSY);
            }
            other => other?,
        };
        if let Some(rev) = self.revision
            && (rev != r.revision || r.live != self.live)
        {
            self.invalidate();
            return Err(BUSY);
        }
        if r.next != 0 && (r.next == q.cursor || r.saved.is_none()) {
            return Err(BAD_MESSAGE);
        }
        self.revision = Some(r.revision);
        self.live = r.live;
        self.cursor = r.next;
        self.complete = r.next == 0;
        let Some(member) = r.saved else {
            return Ok(false);
        };
        if let Some(row) = self.groups.last_mut()
            && !member.gap
            && !member.item.directory
            && row.last().is_some_and(|p| p.item == member.item)
        {
            row.push(member)
        } else {
            self.groups.push(vec![member]);
        }
        Ok(true)
    }
    pub fn invalidate(&mut self) {
        self.selected = None;
        self.live = None;
        self.groups.clear();
        self.cursor = 0;
        self.revision = None;
        self.complete = false;
    }
    pub fn select(&mut self, id: Id) -> Result<Member> {
        // Never keep a formerly selected version actionable if a new
        // selection fails, even when both versions have identical bytes.
        self.selected = None;
        let q = Browse {
            action: SELECT,
            id,
            ..Browse::history(self.source.path())
        };
        q.validate()?;
        let r = self.transport.exchange(&q)?;
        let member = r.saved.filter(|s| s.id == id).ok_or(NOT_FOUND)?;
        self.selected = Some(member.clone());
        self.live = r.live;
        Ok(member)
    }
    pub fn cancel(&mut self) -> Result<()> {
        if let Some(s) = self.selected.take() {
            self.transport.exchange(&Browse {
                action: RELEASE,
                id: s.id,
                ..Browse::history(self.source.path())
            })?;
        }
        Ok(())
    }
    fn part(&mut self, action: u8, child: &str, current: bool, cursor: u64) -> Result<Found> {
        let id = self.selected.as_ref().ok_or(NOT_FOUND)?.id;
        let q = Browse {
            action,
            path: self.source.0.clone(),
            child: child.into(),
            current,
            cursor,
            id,
        };
        q.validate()?;
        self.transport.exchange(&q)
    }
    pub fn stat(&mut self, child: &str, current: bool) -> Result<Option<Item>> {
        match self.part(STAT, child, current, 0) {
            Err(NOT_FOUND) if current => Ok(None),
            r => r?.live.map(Some).ok_or(BAD_MESSAGE),
        }
    }
    /// Picker-only listing. Never feed these filtered rows into a comparison.
    pub fn readable_children(&mut self, path: &str, cursor: u64) -> Result<Found> {
        self.part(NAVIGATE, path, false, cursor)
    }
    pub fn children(&mut self, path: &str, current: bool, cursor: u64) -> Result<Found> {
        self.part(LIST, path, current, cursor)
    }
    pub fn read(&mut self, path: &str, current: bool, offset: u64) -> Result<Vec<u8>> {
        Ok(self.part(READ, path, current, offset)?.data)
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Change {
    Added,
    Removed,
    Modified,
    Type,
    Same,
}
#[derive(Clone, Debug)]
pub struct Effect {
    pub path: String,
    pub change: Change,
    pub saved: Option<Item>,
    pub current: Option<Item>,
    pub content_changed: bool,
    pub blocked: bool,
}
impl Effect {
    pub fn action(&self, merge: bool) -> &'static str {
        if merge {
            if self.blocked {
                return "skip branch";
            }
            if self.change == Change::Type {
                return "keep type conflict";
            }
            if self
                .saved
                .zip(self.current)
                .is_some_and(|(s, c)| s.directory && c.directory)
            {
                return "keep directory";
            }
            if self.change == Change::Modified && !self.content_changed {
                return "keep identical bytes";
            }
        }
        match self.change {
            Change::Added => "restore",
            Change::Same => "unchanged",
            Change::Removed if merge => "keep",
            Change::Removed => "remove",
            Change::Modified if self.saved.is_some_and(|s| s.directory) => "modified below",
            Change::Modified | Change::Type if merge => "keep conflict",
            Change::Modified | Change::Type => "replace",
        }
    }
}
/// One call advances at most one directory page or a pair of file
/// chunks. The consumer may discard the walk between any two steps.
pub struct Walk {
    tasks: Vec<Work>,
    pub effects: Vec<Effect>,
    pub complete: bool,
    seen: usize,
    revision: Option<u64>,
    inspected: u64,
}
enum Work {
    Inspect(usize, u64),
    Page(usize, bool, u64),
    Finish(usize),
}
pub fn below(base: &str, name: &str) -> String {
    if base.is_empty() {
        name.into()
    } else {
        format!("{base}/{name}")
    }
}
fn effect(path: String, a: Option<Item>, b: Option<Item>) -> Effect {
    let change = match (a, b) {
        (Some(_), None) => Change::Added,
        (None, Some(_)) => Change::Removed,
        (Some(x), Some(y)) if x.directory != y.directory => Change::Type,
        (Some(x), Some(y))
            if (x.mode, x.uid, x.gid, x.size, x.mtime)
                != (y.mode, y.uid, y.gid, y.size, y.mtime) =>
        {
            Change::Modified
        }
        _ => Change::Same,
    };
    Effect {
        path,
        change,
        saved: a,
        current: b,
        content_changed: a
            .zip(b)
            .is_some_and(|(x, y)| !x.directory && !y.directory && x.size != y.size),
        blocked: false,
    }
}
impl Walk {
    pub fn new(path: &str, saved: Option<Item>, live: Option<Item>) -> Self {
        Self {
            tasks: vec![Work::Inspect(0, 0)],
            effects: vec![effect(path.into(), saved, live)],
            complete: false,
            seen: 0,
            inspected: 0,
            revision: None,
        }
    }
    fn check(&mut self, r: &Found, expected: Option<Item>) -> Result<()> {
        if self
            .revision
            .replace(r.revision)
            .is_some_and(|rev| rev != r.revision)
            || r.live != expected
        {
            return Err(BUSY);
        }
        Ok(())
    }
    pub fn advance<T: Transport>(&mut self, api: &mut Recovery<T>) -> Result<bool> {
        let Some(job) = self.tasks.pop() else {
            self.complete = true;
            return Ok(false);
        };
        match job {
            Work::Inspect(i, off) => {
                let e = self.effects[i].clone();
                if e.saved.is_some_and(|x| x.directory) || e.current.is_some_and(|x| x.directory) {
                    self.tasks.push(Work::Finish(i));
                    if e.current.is_some_and(|x| x.directory) {
                        self.tasks.push(Work::Page(i, true, 0))
                    }
                    if e.saved.is_some_and(|x| x.directory) {
                        self.tasks.push(Work::Page(i, false, 0))
                    }
                } else if let (Some(a), Some(b)) = (e.saved, e.current)
                    && a.size == b.size
                    && a.identity != b.identity
                    && off < a.size
                {
                    if self.inspected >= 16 << 20 {
                        return Err(NO_SPACE);
                    }
                    let x = api.part(READ, &e.path, false, off)?;
                    self.check(&x, Some(a))?;
                    let y = api.part(READ, &e.path, true, off)?;
                    self.check(&y, Some(b))?;
                    if x.data.is_empty() || y.data.is_empty() {
                        return Err(BUSY);
                    }
                    self.inspected += x.data.len() as u64;
                    if x.data != y.data {
                        self.effects[i].content_changed = true;
                        self.effects[i].change = Change::Modified
                    } else {
                        self.tasks.push(Work::Inspect(i, off + x.data.len() as u64))
                    }
                }
            }
            Work::Page(i, current, cursor) => {
                let e = self.effects[i].clone();
                let page = api.children(&e.path, current, cursor)?;
                self.check(&page, if current { e.current } else { e.saved })?;
                if page.next != 0 {
                    if page.next == cursor {
                        return Err(BAD_MESSAGE);
                    }
                    self.tasks.push(Work::Page(i, current, page.next))
                }
                let other_dir =
                    if current { e.saved } else { e.current }.is_some_and(|x| x.directory);
                for (name, item) in page.entries {
                    self.seen += 1;
                    if self.seen > 8192 {
                        return Err(NO_SPACE);
                    }
                    let path = below(&e.path, &name);
                    let opposite = if other_dir {
                        match api.stat(&path, !current) {
                            Err(NOT_FOUND) => None,
                            other => other?,
                        }
                    } else {
                        None
                    };
                    if current && opposite.is_some() {
                        continue;
                    }
                    let (a, b) = if current {
                        (opposite, Some(item))
                    } else {
                        (Some(item), opposite)
                    };
                    self.tasks.push(Work::Inspect(self.effects.len(), 0));
                    let mut child = effect(path, a, b);
                    child.blocked = e.blocked || e.change == Change::Type;
                    self.effects.push(child);
                }
            }
            Work::Finish(i) => {
                let e = &self.effects[i];
                let prefix = below(&e.path, "");
                if e.change == Change::Same
                    && self.effects[i + 1..]
                        .iter()
                        .any(|d| d.path.starts_with(&prefix) && d.change != Change::Same)
                {
                    self.effects[i].change = Change::Modified
                }
            }
        }
        self.complete = self.tasks.is_empty();
        Ok(!self.complete)
    }
}
#[cfg(target_os = "sumi")]
pub mod guest;

#[cfg(test)]
mod tests {
    use super::*;
    struct Memory {
        reads: usize,
        pages: usize,
    }
    impl Transport for Memory {
        fn exchange(&mut self, q: &Browse) -> Result<Found> {
            let dir = Item {
                directory: true,
                ..Default::default()
            };
            let file = Item {
                identity: [1 + u8::from(q.current); 16],
                size: 3,
                ..Default::default()
            };
            let mut r = Found {
                revision: 3,
                live: Some(if q.child == "sub/a" { file } else { dir }),
                ..Default::default()
            };
            match q.action {
                SELECT | HISTORY => {
                    r.saved = Some(Member {
                        id: [1; 16],
                        item: dir,
                        ..Default::default()
                    })
                }
                LIST => {
                    self.pages += 1;
                    r.entries = if q.child.is_empty() {
                        vec![("sub".into(), dir)]
                    } else {
                        vec![("a".into(), file)]
                    }
                }
                READ => {
                    self.reads += 1;
                    r.data = if q.current {
                        b"two".to_vec()
                    } else {
                        b"one".to_vec()
                    }
                }
                _ => {}
            }
            Ok(r)
        }
    }
    #[test]
    fn unchanged_parent_does_not_hide_a_deep_edit() {
        let mut client = Recovery::new(Source::new("gone").unwrap(), Memory { reads: 0, pages: 0 });
        let row = client.select([1; 16]).unwrap();
        let mut w = Walk::new("", Some(row.item), client.live);
        assert!(w.advance(&mut client).unwrap());
        assert!(w.advance(&mut client).unwrap());
        assert_eq!(client.transport.pages, 1);
        assert_eq!(client.transport.reads, 0);
        while w.advance(&mut client).unwrap() {}
        assert_eq!(w.effects.len(), 3);
        assert!(w.effects.iter().all(|e| e.change == Change::Modified));
        assert_eq!(client.transport.reads, 2);
        client.cancel().unwrap();
        assert!(client.read("", false, 0).is_err());
    }

    #[test]
    fn history_groups_respect_order_gaps_and_failed_reselection() {
        struct Saves;
        impl Transport for Saves {
            fn exchange(&mut self, q: &Browse) -> Result<Found> {
                if q.action == SELECT && q.id != [1; 16] {
                    return Err(NOT_FOUND);
                }
                let index = q.cursor as usize;
                let identity = [7, 7, 7, 8, 7][index];
                Ok(Found {
                    revision: 15,
                    next: if index == 4 { 0 } else { q.cursor + 1 },
                    saved: Some(Member {
                        id: [index as u8 + 1; 16],
                        item: Item {
                            identity: [identity; 16],
                            ..Default::default()
                        },
                        label: format!("save-{index}"),
                        number: 10 - q.cursor,
                        time: Some([10, 10, 20, 5, 8][index]),
                        gap: index == 2,
                        ..Default::default()
                    }),
                    ..Default::default()
                })
            }
        }
        let mut client = Recovery::new(Source::new("gone").unwrap(), Saves);
        while client.history().unwrap() {}
        assert_eq!(
            client.groups.iter().map(Vec::len).collect::<Vec<_>>(),
            [2, 1, 1, 1]
        );
        assert_eq!(client.groups[0][1].number, 9);
        assert_eq!(client.groups[1][0].label, "save-2");
        assert_eq!(client.groups[2][0].item.identity, [8; 16]);
        client.select([1; 16]).unwrap();
        assert_eq!(client.select([2; 16]), Err(NOT_FOUND));
        assert!(client.selected.is_none());
        assert_eq!(client.read("", false, 0), Err(NOT_FOUND));
    }

    #[test]
    fn selections_are_exact_and_paths_are_relative() {
        assert_eq!(parse_id("00000000000000000000000000000001").unwrap()[15], 1);
        for s in [
            "12",
            "latest",
            "0000000000000000000000000000000A",
            "00000000000000000000000000000000",
        ] {
            assert!(parse_id(s).is_err());
        }
        for path in ["../no", "/escaped", "x/.versions/file", "x//y", ""] {
            assert!(Source::new(path).is_err());
        }
    }
}
