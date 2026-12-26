//! A scripted session: `Desk` has the windows and says who is in front, as `driver` does.
use super::*;
use crate::system::APPS;
use std::cell::{Cell, RefCell};
use sumi_exchange::{
    find::{
        self, By, Cell as Shown, Filter, Found, FoundColumn, PAGE, Refused, Test, Total, Value,
    },
    semantics::{NODES, Node, Role, Snapshot, TOTAL, Worth},
};

const S: u64 = 1_000_000_000;
const KOKORO: Peer = peer(1);
const SHOP: Peer = peer(2);
const EDIT: Peer = peer(3);
const WINDOW: u64 = 40;

const fn peer(pid: u64) -> Peer {
    Peer {
        session: 9,
        uid: 1000,
        app: 100 + pid,
        pid,
    }
}
fn surface(window: u64) -> Surface {
    Surface {
        session: 9,
        generation: 5,
        window,
    }
}
/// A description of so many rows with a long label each.
fn snapshot(surface: Surface, revision: u64, rows: u64) -> Snapshot {
    let mut s = Snapshot::new(surface, revision);
    s.nodes.push(Node::new(1, None, Role::Group));
    for n in 0..rows {
        let mut node = Node::new(2 + n, Some(1), Role::Text);
        node.label = "order ".repeat(100);
        s.nodes.push(node)
    }
    s
}
fn parts(window: u64, revision: u64, rows: u64) -> Vec<Vec<u8>> {
    snapshot(surface(window), revision, rows).parts().unwrap()
}

struct Desk {
    reads: Reads,
    now: u64,
    /// Which program is in front, while nothing is locked.
    front: Cell<Option<Peer>>,
    /// How long `windowd` takes to say so.
    slow: u64,
    asked_front: Cell<u32>,
}
impl Desk {
    fn new() -> Desk {
        Desk {
            reads: Reads::default(),
            now: 100 * S,
            front: Cell::new(Some(KOKORO)),
            slow: 0,
            asked_front: Cell::new(0),
        }
    }
    fn begin_at(&mut self, reader: Peer, serial: u64, window: Option<Window>) -> Told {
        self.start(reader, serial, window, None)
    }
    fn start(
        &mut self,
        reader: Peer,
        serial: u64,
        window: Option<Window>,
        query: Option<&Query>,
    ) -> Told {
        let (now, slow, front, count) = (self.now, self.slow, &self.front, &self.asked_front);
        let told = self.reads.begin(reader, serial, window, query, now, |who| {
            count.set(count.get() + 1);
            (front.get() == Some(who)).then_some(now + slow)
        });
        sent(told)
    }
    /// Kokoro asks for the window of the shop.
    fn begin(&mut self, serial: u64) -> Told {
        self.begin_at(KOKORO, serial, Some(shop(WINDOW)))
    }
    /// The same, if the shop is asked. Gives the number of the question.
    fn asks(&mut self, serial: u64) -> u64 {
        match self.begin(serial) {
            (SHOP, Message::Describe(asked, WINDOW, 0)) => asked,
            told => panic!("{told:?}"),
        }
    }
    /// Kokoro searches the table in the window of the shop.
    fn seek(&mut self, serial: u64, q: &Query) -> Told {
        self.start(KOKORO, serial, Some(shop(WINDOW)), Some(q))
    }
    /// The same, if the shop is asked. Gives the number of the question.
    fn seeks(&mut self, serial: u64, q: &Query) -> u64 {
        match self.seek(serial, q) {
            (SHOP, Message::Find(asked, WINDOW, 0, its)) if its == *q => asked,
            told => panic!("{told:?}"),
        }
    }
    fn answers(&mut self, from: Peer, serial: u64, bytes: &[u8]) -> Option<Told> {
        self.hears(from, serial, bytes, false)
    }
    /// An answer to a search.
    fn finds(&mut self, from: Peer, serial: u64, bytes: &[u8]) -> Option<Told> {
        self.hears(from, serial, bytes, true)
    }
    fn hears(&mut self, from: Peer, serial: u64, bytes: &[u8], search: bool) -> Option<Told> {
        let (now, slow, front, count) = (self.now, self.slow, &self.front, &self.asked_front);
        let told = self
            .reads
            .answered(from, (serial, bytes, search), now, |who| {
                count.set(count.get() + 1);
                (front.get() == Some(who)).then_some(now + slow)
            });
        told.map(sent)
    }
    /// The shop answers every question until something goes to somebody else.
    fn all(&mut self, asked: u64, parts: &[Vec<u8>]) -> Told {
        for (n, bytes) in parts.iter().enumerate() {
            match self.answers(SHOP, asked, bytes).unwrap() {
                (SHOP, Message::Describe(again, WINDOW, next)) => {
                    assert_eq!((again, usize::from(next)), (asked, n + 1))
                }
                told => return told,
            }
        }
        panic!("no end")
    }
    /// The same for a search.
    fn all_found(&mut self, asked: u64, q: &Query, parts: &[Vec<u8>]) -> Told {
        for (n, bytes) in parts.iter().enumerate() {
            match self.finds(SHOP, asked, bytes).unwrap() {
                (SHOP, Message::Find(again, WINDOW, next, its)) => {
                    assert_eq!((again, usize::from(next)), (asked, n + 1));
                    assert_eq!(its, *q)
                }
                told => return told,
            }
        }
        panic!("no end")
    }
    fn part_for(&mut self, reader: Peer, serial: u64, window: u64, part: u16) -> Told {
        self.fetch(reader, (serial, window, part), false)
    }
    fn found_part(&mut self, serial: u64, part: u16) -> Told {
        self.fetch(KOKORO, (serial, WINDOW, part), true)
    }
    fn fetch(&mut self, reader: Peer, its: (u64, u64, u16), search: bool) -> Told {
        let (now, slow, front, count) = (self.now, self.slow, &self.front, &self.asked_front);
        let told = self.reads.part(reader, its, search, now, |who| {
            count.set(count.get() + 1);
            (front.get() == Some(who)).then_some(now + slow)
        });
        sent(told)
    }
    fn part(&mut self, serial: u64, part: u16) -> Told {
        self.part_for(KOKORO, serial, WINDOW, part)
    }
    /// Nothing is kept: no time, no bytes and no question.
    fn empty(&self) -> bool {
        self.reads.read.is_none() && self.reads.deadline() == u64::MAX
    }
}
/// As it goes over the channel.
fn sent((to, m): Told) -> Told {
    assert_eq!(Message::decode(&m.encode().unwrap()), Ok(m.clone()));
    (to, m)
}
fn shop(window: u64) -> Window {
    Window {
        owner: Some(SHOP),
        surface: surface(window),
    }
}
/// The largest orders first, all of them if `keep`.
fn query(keep: bool) -> Query {
    Query {
        table: 9,
        sort: Some((By::Column(12), true)),
        first: 5,
        keep,
        ..Query::default()
    }
}
/// So many rows of one column, each with a text of this length.
fn found(rows: usize, text: usize, kept: bool) -> Found {
    // What is kept is all that matches.
    let all = if kept { rows as u64 } else { 5000 };
    let cell = |n| Shown {
        text: "x".repeat(text),
        amount: Some(n as i64),
    };
    Found {
        all,
        matching: all,
        shares_first: 1,
        walked: all,
        complete: true,
        columns: vec![FoundColumn {
            name: "Total".into(),
            worth: Some(Worth {
                digits: 2,
                unit: "EUR".into(),
            }),
        }],
        // The other rows have no amount.
        totals: vec![Total {
            column: 0,
            sum: Some((0..rows as i128).sum()),
            smallest: 0,
            largest: rows as i64 - 1,
            unknown: all - rows as u64,
        }],
        rows: (0..rows).map(|n| vec![cell(n)]).collect(),
        kept,
        ..Found::default()
    }
}
/// An answer of more than three parts, to `query(true)`.
fn many() -> Vec<Vec<u8>> {
    let parts = find::parts(&Ok(found(400, 500, true))).unwrap();
    assert!(parts.len() > 3);
    parts
}
fn few() -> Vec<u8> {
    find::parts(&Ok(found(5, 10, false))).unwrap().remove(0)
}
fn no(serial: u64, why: ReadError) -> Told {
    (KOKORO, Message::ReadFailed(serial, why))
}

#[test]
fn only_a_program_with_the_right_may_ask() {
    let kokoro = APPS.iter().find(|app| app.rights.reads_windows);
    assert_eq!(allowed(kokoro, false), Ok(()));
    assert_eq!(allowed(kokoro, true), Err(ReadError::NotNow));
    let mut others = 0;
    for app in APPS.iter().filter(|app| !app.rights.reads_windows) {
        others += 1;
        for protected in [false, true] {
            assert_eq!(allowed(Some(app), protected), Err(ReadError::Denied));
        }
    }
    // Suzuri is one of them.
    assert!(others > 0);
    for protected in [false, true] {
        assert_eq!(allowed(None, protected), Err(ReadError::Denied));
    }
}

#[test]
fn a_description_goes_on_part_by_part() {
    let mut desk = Desk::new();
    let parts = parts(WINDOW, 1, 300);
    assert!(parts.len() > 3);
    let asked = desk.asks(7);
    let mut told = desk.all(asked, &parts);
    for (n, bytes) in parts.iter().enumerate() {
        assert_eq!(told, (KOKORO, Message::ReadPart(7, bytes.clone())), "{n}");
        if n + 1 < parts.len() {
            assert!(!desk.empty());
            told = desk.part(7, n as u16 + 1)
        }
    }
    assert!(desk.empty());
}

#[test]
fn nothing_is_kept_after_the_last_part() {
    let mut desk = Desk::new();
    let one = parts(WINDOW, 1, 1);
    let asked = desk.asks(7);
    let told = desk.all(asked, &one);
    assert_eq!(told, (KOKORO, Message::ReadPart(7, one[0].clone())));
    assert!(desk.empty());
    assert_eq!(desk.part(7, 1), no(7, ReadError::NoAnswer));
    // A part that was fetched is gone.
    let asked = desk.asks(8);
    desk.all(asked, &parts(WINDOW, 2, 300));
    desk.part(8, 1);
    assert_eq!(desk.part(8, 1), no(8, ReadError::NoAnswer));
    assert!(desk.empty());
}

#[test]
fn an_app_has_one_second() {
    let mut desk = Desk::new();
    desk.slow = S / 5;
    let asked = desk.asks(7);
    let until = desk.now + desk.slow + S;
    // The time that `windowd` took is not the app's.
    assert_eq!(desk.reads.deadline(), until);
    assert_eq!(desk.reads.expire(until - 1), None);
    // A part does not give it more time.
    let parts = parts(WINDOW, 1, 300);
    desk.now = until - 1;
    assert_eq!(desk.answers(SHOP, asked, &parts[0]).unwrap().0, SHOP);
    assert_eq!(desk.reads.deadline(), until);
    assert_eq!(desk.reads.expire(until), Some(no(7, ReadError::NoAnswer)));
    assert!(desk.empty());
    assert_eq!(desk.reads.expire(until), None);
    assert_eq!(desk.answers(SHOP, asked, &parts[1]), None);
    // If the answer is taken before the clock is looked at, it is late too.
    let asked = desk.asks(8);
    desk.now = desk.reads.deadline();
    let told = desk.answers(SHOP, asked, &parts[0]);
    assert_eq!(told, Some(no(8, ReadError::NoAnswer)));
    assert!(desk.empty());
}

#[test]
fn a_description_is_kept_for_two_seconds() {
    let mut desk = Desk::new();
    let parts = parts(WINDOW, 1, 300);
    let asked = desk.asks(7);
    desk.now += S / 2;
    desk.slow = S / 5;
    desk.all(asked, &parts);
    let until = desk.now + desk.slow + 2 * S;
    assert_eq!(desk.reads.deadline(), until);
    desk.now = until - 1;
    assert!(matches!(desk.part(7, 1).1, Message::ReadPart(7, _)));
    assert_eq!(desk.reads.deadline(), until);
    desk.now = until;
    assert_eq!(desk.part(7, 2), no(7, ReadError::NoAnswer));
    assert!(desk.empty());
}

#[test]
fn a_bad_description_is_refused_and_forgotten() {
    let good = parts(WINDOW, 1, 300);
    let cut = good[0][..good[0].len() - 1].to_vec();
    let another_copy = Surface {
        generation: 6,
        ..surface(WINDOW)
    };
    let bad = [
        vec![cut],
        vec![b"nonsense".to_vec()],
        parts(WINDOW + 1, 1, 1),
        snapshot(another_copy, 1, 1).parts().unwrap(),
        // The same part twice, a part left out, and two moments in one.
        vec![good[0].clone(), good[0].clone()],
        vec![good[0].clone(), good[2].clone()],
        vec![good[0].clone(), parts(WINDOW, 2, 300)[1].clone()],
    ];
    let mut desk = Desk::new();
    for (n, parts) in bad.iter().enumerate() {
        let serial = 10 + n as u64;
        let asked = desk.asks(serial);
        assert_eq!(desk.all(asked, parts), no(serial, ReadError::Bad), "{n}");
        assert!(desk.empty());
        // The rest of it goes nowhere.
        assert_eq!(desk.answers(SHOP, asked, &good[1]), None);
    }
    // The app can be read again.
    let asked = desk.asks(30);
    let told = desk.all(asked, &good);
    assert_eq!(told, (KOKORO, Message::ReadPart(30, good[0].clone())));
}

#[test]
fn the_reader_never_gets_the_bytes_of_the_app() {
    // A record of a later version, which this one skips unread.
    let clean = parts(WINDOW, 1, 1);
    let mut bytes = clean[0].clone();
    let hidden = b"for the model only";
    bytes.push(200);
    bytes.extend((hidden.len() as u32).to_le_bytes());
    bytes.extend(hidden);
    // The header counts the records.
    bytes[42] += 1;
    let taken = Assembler::new(surface(WINDOW)).push(&bytes);
    assert!(matches!(taken, Ok(Some(_))), "{taken:?}");
    let mut desk = Desk::new();
    let asked = desk.asks(7);
    let told = desk.answers(SHOP, asked, &bytes);
    assert_eq!(told, Some((KOKORO, Message::ReadPart(7, clean[0].clone()))));
}

#[test]
fn an_app_that_does_not_describe_is_said_so() {
    let mut desk = Desk::new();
    let silent = Window {
        owner: None,
        ..shop(WINDOW)
    };
    let told = desk.begin_at(KOKORO, 7, Some(silent));
    assert_eq!(told, no(7, ReadError::NotDescribed));
    assert_eq!(desk.begin_at(KOKORO, 8, None), no(8, ReadError::Gone));
    // Neither an app nor `windowd` was asked for that.
    assert!(desk.empty());
    assert_eq!(desk.asked_front.get(), 0);
    assert!(desk.reads.starts.is_empty());
}

#[test]
fn the_apps_own_refusal_reaches_the_reader() {
    use ReadError::*;
    let said = [
        (Gone, Gone),
        (NotDescribed, NotDescribed),
        (NotNow, NotNow),
        (Denied, NoAnswer),
        (NoAnswer, NoAnswer),
        (Bad, NoAnswer),
        (Busy, NoAnswer),
    ];
    let mut desk = Desk::new();
    for (n, (why, reaches)) in said.into_iter().enumerate() {
        let serial = 10 + n as u64;
        let asked = desk.asks(serial);
        assert_eq!(desk.reads.failed(EDIT, asked, why), None);
        assert_eq!(desk.reads.failed(SHOP, asked + 1, why), None);
        let told = desk.reads.failed(SHOP, asked, why);
        assert_eq!(told, Some(no(serial, reaches)));
        assert!(desk.empty());
        assert_eq!(desk.reads.failed(SHOP, asked, why), None);
    }
}

#[test]
fn a_lock_ends_a_read() {
    let parts = parts(WINDOW, 1, 300);
    // While the app is asked, between two of its parts, and while the reader fetches.
    for step in 0..3 {
        let mut desk = Desk::new();
        let asked = desk.asks(7);
        match step {
            0 => {}
            1 => drop(desk.answers(SHOP, asked, &parts[0])),
            _ => drop(desk.all(asked, &parts)),
        }
        assert_eq!(desk.reads.lock(), Some(no(7, ReadError::NotNow)));
        assert!(desk.empty());
        assert_eq!(desk.reads.lock(), None);
        // What was on its way comes to nothing, also when the screen is open again.
        assert_eq!(desk.answers(SHOP, asked, &parts[0]), None);
        assert_eq!(desk.part(7, 1), no(7, ReadError::NoAnswer));
    }
}

#[test]
fn a_reader_that_is_not_in_front_gets_nothing() {
    let parts = parts(WINDOW, 1, 300);
    let mut desk = Desk::new();
    desk.front.set(Some(EDIT));
    assert_eq!(desk.begin(7), no(7, ReadError::NotNow));
    assert!(desk.empty() && desk.reads.starts.is_empty());
    // It goes behind another window while the app answers.
    desk.front.set(Some(KOKORO));
    let asked = desk.asks(8);
    desk.front.set(Some(EDIT));
    assert_eq!(desk.all(asked, &parts), no(8, ReadError::NotNow));
    assert!(desk.empty());
    // And between two parts. All is forgotten, so coming back does not help.
    desk.front.set(Some(KOKORO));
    let asked = desk.asks(9);
    desk.all(asked, &parts);
    assert!(matches!(desk.part(9, 1).1, Message::ReadPart(9, _)));
    desk.front.set(None);
    assert_eq!(desk.part(9, 2), no(9, ReadError::NotNow));
    desk.front.set(Some(KOKORO));
    assert_eq!(desk.part(9, 2), no(9, ReadError::NoAnswer));
    assert!(desk.empty());
}

#[test]
fn windowd_is_asked_once_for_what_goes_out() {
    let parts = parts(WINDOW, 1, 300);
    let mut desk = Desk::new();
    let asked = desk.asks(7);
    assert_eq!(desk.asked_front.get(), 1);
    // Not for the parts in between: they stay here.
    for bytes in &parts[..parts.len() - 1] {
        desk.answers(SHOP, asked, bytes);
    }
    assert_eq!(desk.asked_front.get(), 1);
    desk.answers(SHOP, asked, parts.last().unwrap());
    assert_eq!(desk.asked_front.get(), 2);
    desk.part(7, 1);
    assert_eq!(desk.asked_front.get(), 3);
}

#[test]
fn a_read_ends_when_either_side_leaves() {
    let parts = parts(WINDOW, 1, 300);
    for fetching in [false, true] {
        let mut desk = Desk::new();
        for (serial, leaves) in [(7, SHOP), (8, KOKORO)] {
            let asked = desk.asks(serial);
            if fetching {
                desk.all(asked, &parts);
            }
            assert_eq!(desk.reads.left(EDIT, ReadError::Gone), None);
            assert!(!desk.empty());
            // The reader is told. If it is gone itself, nobody is there to be told.
            let told = desk.reads.left(leaves, ReadError::Gone);
            assert_eq!(told, (leaves == SHOP).then(|| no(serial, ReadError::Gone)));
            assert!(desk.empty());
        }
    }
}

#[test]
fn a_second_read_is_busy() {
    let parts = parts(WINDOW, 1, 300);
    let busy = (EDIT, Message::ReadFailed(7, ReadError::Busy));
    // Another program with the right, if there ever is one, also when it is in front.
    let tries = |desk: &mut Desk| {
        desk.front.set(Some(EDIT));
        assert_eq!(desk.begin_at(EDIT, 7, Some(shop(WINDOW))), busy);
        assert_eq!(desk.part_for(EDIT, 7, WINDOW, 1), busy);
        desk.front.set(Some(KOKORO));
    };
    // The first one goes on as if nothing were.
    let mut desk = Desk::new();
    let asked = desk.asks(7);
    tries(&mut desk);
    let told = desk.all(asked, &parts);
    assert_eq!(told, (KOKORO, Message::ReadPart(7, parts[0].clone())));
    tries(&mut desk);
    let told = desk.part(7, 1);
    assert_eq!(told, (KOKORO, Message::ReadPart(7, parts[1].clone())));
}

#[test]
fn a_new_request_of_the_same_reader_replaces_the_old_one() {
    let old = parts(WINDOW, 1, 300);
    let mut desk = Desk::new();
    let first = desk.asks(7);
    // The reader may well use one number again, and ask for a window of another app.
    let edit = |n| Window {
        owner: Some(EDIT),
        surface: surface(n),
    };
    let (EDIT, Message::Describe(second, 41, 0)) = desk.begin_at(KOKORO, 7, Some(edit(41))) else {
        panic!("not asked")
    };
    assert_ne!(first, second);
    assert_eq!(desk.answers(SHOP, first, &old[0]), None);
    let bytes = snapshot(surface(41), 1, 300).parts().unwrap();
    for part in &bytes[..bytes.len() - 1] {
        assert_eq!(desk.answers(EDIT, second, part).unwrap().0, EDIT);
    }
    let told = desk.answers(EDIT, second, bytes.last().unwrap());
    assert_eq!(told, Some((KOKORO, Message::ReadPart(7, bytes[0].clone()))));
    // This ends what it was fetching.
    let third = desk.asks(8);
    assert_eq!(desk.part(7, 1), no(7, ReadError::NoAnswer));
    assert!(desk.empty());
    assert_eq!(desk.answers(SHOP, third, &old[0]), None);
    // A new request that is refused ends the old one as well.
    desk.asks(9);
    assert_eq!(desk.begin_at(KOKORO, 10, None), no(10, ReadError::Gone));
    assert!(desk.empty());
}

#[test]
fn a_late_answer_goes_to_nobody() {
    let old = parts(WINDOW, 1, 1);
    let mut desk = Desk::new();
    assert_eq!(desk.answers(SHOP, 1, &old[0]), None);
    let first = desk.asks(7);
    desk.now += S;
    desk.reads.expire(desk.now).unwrap();
    assert_eq!(desk.answers(SHOP, first, &old[0]), None);
    let second = desk.asks(8);
    // The number of the old question, the reader's own, and the right one from another app.
    for (from, serial) in [(SHOP, first), (SHOP, 8), (EDIT, second), (KOKORO, second)] {
        assert_eq!(desk.answers(from, serial, &old[0]), None, "{serial}");
    }
    let told = desk.answers(SHOP, second, &old[0]);
    assert_eq!(told, Some((KOKORO, Message::ReadPart(8, old[0].clone()))));
}

#[test]
fn an_answer_that_comes_twice_changes_nothing() {
    let parts = parts(WINDOW, 1, 300);
    let mut desk = Desk::new();
    let asked = desk.asks(7);
    desk.all(asked, &parts);
    for bytes in &parts {
        assert_eq!(desk.answers(SHOP, asked, bytes), None);
    }
    assert_eq!(desk.reads.failed(SHOP, asked, ReadError::Gone), None);
    let told = desk.part(7, 1);
    assert_eq!(told, (KOKORO, Message::ReadPart(7, parts[1].clone())));
}

#[test]
fn only_the_next_part_of_this_read_is_given() {
    let parts = parts(WINDOW, 1, 300);
    for (serial, window, part) in [
        (8, WINDOW, 1),
        (7, WINDOW + 1, 1),
        (7, WINDOW, 2),
        (7, WINDOW, 0),
        (7, WINDOW, 31),
    ] {
        let mut desk = Desk::new();
        let asked = desk.asks(7);
        desk.all(asked, &parts);
        let told = desk.part_for(KOKORO, serial, window, part);
        assert_eq!(told, no(serial, ReadError::NoAnswer), "{part}");
        assert!(desk.empty());
    }
    // Before the app has answered there is no part.
    let mut desk = Desk::new();
    desk.asks(7);
    assert_eq!(desk.part(7, 1), no(7, ReadError::NoAnswer));
    assert!(desk.empty());
}

#[test]
fn a_reader_in_a_loop_begins_48_reads_in_ten_seconds() {
    let mut desk = Desk::new();
    let start = desk.now;
    let mut begun = Vec::new();
    // A new one each 5 milliseconds for a minute.
    for n in 0..12_000 {
        desk.now = start + n * 5_000_000;
        match desk.begin(1 + n) {
            (SHOP, Message::Describe(asked, ..)) => {
                begun.push(desk.now);
                desk.reads.failed(SHOP, asked, ReadError::NotNow).unwrap();
            }
            told => assert_eq!(told, no(1 + n, ReadError::Busy)),
        }
    }
    assert_eq!(begun.len(), 6 * 48);
    for (n, at) in begun.iter().enumerate() {
        let within = begun[n..].iter().filter(|b| **b - at < 10 * S);
        assert!(within.count() <= 48);
    }
    assert!(desk.reads.starts.len() <= 48);
}

#[test]
fn a_person_does_not_reach_the_limit() {
    // Eight windows are read when Kokoro opens and at each Enter. So this is five questions.
    let mut desk = Desk::new();
    let one = parts(WINDOW, 1, 1);
    for n in 0..48 {
        let asked = desk.asks(1 + n);
        desk.all(asked, &one);
        desk.now += 10_000_000;
    }
    // What costs an app nothing does not count, and is told as what it is.
    assert_eq!(desk.begin(50), no(50, ReadError::Busy));
    assert_eq!(desk.begin_at(KOKORO, 51, None), no(51, ReadError::Gone));
    desk.now = 110 * S;
    desk.asks(52);
}

#[test]
fn the_largest_description_goes_through() {
    let mut largest = snapshot(surface(WINDOW), 1, NODES as u64 - 1);
    for node in &mut largest.nodes {
        node.label = "x".repeat(200);
    }
    largest.fit();
    largest.check().unwrap();
    let parts = largest.parts().unwrap();
    let bytes: usize = parts.iter().map(Vec::len).sum();
    assert!(bytes > TOTAL / 2, "{bytes}");
    let mut desk = Desk::new();
    let asked = desk.asks(7);
    let mut got = vec![desk.all(asked, &parts)];
    for n in 1..parts.len() {
        got.push(desk.part(7, n as u16));
    }
    let mut set = Assembler::new(surface(WINDOW));
    let mut whole = None;
    for (_, m) in got {
        let Message::ReadPart(7, bytes) = m else {
            panic!("{m:?}")
        };
        assert!(whole.is_none());
        whole = set.push(&bytes).unwrap();
    }
    assert_eq!(whole, Some(largest));
}

fn listed(launch: u64, title: &str) -> Row {
    Row {
        launch,
        title: title.into(),
        minimized: launch == 41,
        here: launch != 41,
    }
}

#[test]
fn a_list_has_the_names_that_appd_knows() {
    let rows = vec![
        listed(40, "Orders"),
        listed(41, "x.txt"),
        listed(77, "doom"),
    ];
    let known = |launch| {
        let app = match launch {
            40 => "Print Shop",
            41 => "Edit",
            _ => return None,
        };
        Some(Known {
            app: app.into(),
            describes: launch == 40,
            generation: 5,
        })
    };
    let Message::WindowRows(3, rows) = list(3, Ok(rows), known) else {
        panic!("no list")
    };
    let row = |window, title: &str, app: &str| WindowRow {
        window,
        title: title.into(),
        app: app.into(),
        minimized: false,
        here: true,
        describes: false,
        generation: 5,
    };
    let expected = [
        WindowRow {
            describes: true,
            ..row(40, "Orders", "Print Shop")
        },
        WindowRow {
            minimized: true,
            here: false,
            ..row(41, "x.txt", "Edit")
        },
        // A program that a shell started.
        WindowRow {
            generation: 0,
            ..row(77, "doom", "a program in a terminal")
        },
    ];
    assert_eq!(rows, expected);
    let none = list(4, Ok(vec![]), |_| None);
    assert_eq!(none, Message::WindowRows(4, vec![]));
}

#[test]
fn no_list_says_why() {
    let why = [
        (UNAVAILABLE, ReadError::NotNow),
        (from_error(Error::TimedOut), ReadError::NotNow),
        (from_error(Error::ShouldWait), ReadError::NotNow),
        (ACCESS_DENIED, ReadError::Denied),
        (from_error(Error::PeerClosed), ReadError::NoAnswer),
        (from_error(Error::Invalid), ReadError::NoAnswer),
    ];
    for (status, reaches) in why {
        let told = list(3, Err(status), |_| panic!("nothing to name"));
        assert_eq!(told, Message::ReadFailed(3, reaches));
    }
}

/// Its name, and the generation and number of each of its windows.
type Running = (Peer, Option<&'static str>, Vec<(u64, u64)>);
/// What the system says in the tests of `Reads::message`, and in which order it was asked.
struct Machine {
    apps: Vec<Running>,
    rows: Result<Vec<Row>, Status>,
    front: Peer,
    locked: bool,
    asked: RefCell<Vec<&'static str>>,
}
impl Machine {
    /// The shop has two windows. The number of each window is a generation of another.
    fn new() -> Machine {
        Machine {
            apps: vec![
                (KOKORO, Some("Kokoro"), vec![(41, 39)]),
                (SHOP, Some("Print Shop"), vec![(43, 40), (41, 43)]),
                (EDIT, Some("Edit"), vec![(40, 41)]),
                (peer(4), None, vec![]),
                (peer(5), None, vec![(8, 44)]),
            ],
            rows: Ok([40, 41, 43, 44, 77].map(|n| listed(n, "x")).into()),
            front: KOKORO,
            locked: false,
            asked: RefCell::default(),
        }
    }
    fn asks(&self, what: &'static str) {
        self.asked.borrow_mut().push(what)
    }
    fn asked(&self) -> Vec<&'static str> {
        self.asked.take()
    }
}
impl Outside for Machine {
    fn apps(&self) -> Vec<App> {
        self.asks("apps");
        let app = |(peer, name, windows): &Running| App {
            peer: *peer,
            name: name.map(str::to_owned),
            windows: windows.clone(),
        };
        self.apps.iter().map(app).collect()
    }
    fn windows(&self) -> Result<Vec<Row>, Status> {
        self.asks("windows");
        self.rows.clone()
    }
    fn active(&self, reader: Peer) -> bool {
        self.asks("active");
        self.front == reader
    }
    fn calm(&self) -> bool {
        self.asks("calm");
        !self.locked
    }
    fn now(&self) -> u64 {
        self.asks("now");
        100 * S
    }
}
fn kokoro() -> Option<&'static SystemApp> {
    APPS.iter().find(|app| app.rights.reads_windows)
}
/// What Kokoro asks while nothing is locked.
fn asks(reads: &mut Reads, m: Message, machine: &Machine) -> Told {
    reads.message(KOKORO, kokoro(), false, &m, machine).unwrap()
}

#[test]
fn the_right_comes_before_all_that_is_done_for_a_reader() {
    use Message::{Read, Seek, Windows};
    let suzuri = APPS.iter().find(|app| !app.rights.reads_windows);
    assert!(suzuri.is_some());
    let machine = Machine::new();
    let mut reads = Reads::default();
    reads.describes(SHOP);
    for (app, protected, why) in [
        (None, false, ReadError::Denied),
        (None, true, ReadError::Denied),
        (suzuri, false, ReadError::Denied),
        (kokoro(), true, ReadError::NotNow),
    ] {
        let (first, next) = (Seek(3, 40, 0, query(false)), Seek(3, 40, 1, query(false)));
        for m in [Windows(3), Read(3, 40, 0), Read(3, 40, 1), first, next] {
            let told = reads.message(KOKORO, app, protected, &m, &machine);
            assert_eq!(told, Some(no(3, why)));
        }
    }
    assert_eq!(machine.asked(), [""; 0]);
    assert!(reads.read.is_none() && reads.starts.is_empty());
}

/// `windowd` can give the list in time and then be too slow to say who is in front. The app is not even
/// asked, so what the reader hears says nothing about that window.
#[test]
fn a_read_can_be_refused_for_now_right_after_the_list() {
    let mut machine = Machine::new();
    let mut reads = Reads::default();
    reads.describes(SHOP);
    let (_, rows) = asks(&mut reads, Message::Windows(3), &machine);
    assert!(matches!(rows, Message::WindowRows(3, _)));
    // `active` is false after `FRONT_NS` too.
    machine.front = SHOP;
    let told = asks(&mut reads, Message::Read(4, 40, 0), &machine);
    assert_eq!(told, no(4, ReadError::NotNow));
    assert!(reads.read.is_none() && reads.starts.is_empty());
}

#[test]
fn a_window_is_asked_of_the_app_that_opened_it() {
    let machine = Machine::new();
    // Not its first window, and another app has a generation with this number.
    for (window, app, generation) in [(40, SHOP, 43), (43, SHOP, 41), (41, EDIT, 40)] {
        let mut reads = Reads::default();
        // None has said yet that it answers. The word of another app does not count.
        for says in [None, Some(if app == SHOP { EDIT } else { SHOP })] {
            if let Some(other) = says {
                reads.describes(other)
            }
            let told = asks(&mut reads, Message::Read(3, window, 0), &machine);
            assert_eq!(told, no(3, ReadError::NotDescribed), "{window}");
        }
        reads.describes(app);
        let told = asks(&mut reads, Message::Read(3, window, 0), &machine);
        assert_eq!(told, (app, Message::Describe(1, window, 0)));
        // The description has to be of this copy of the app, in this session.
        let surface = Surface {
            session: 9,
            generation,
            window,
        };
        let bytes = snapshot(surface, 1, 1).parts().unwrap().remove(0);
        let m = Message::Described(1, bytes.clone());
        // An app needs no right to answer, and may do it while nothing is read.
        let told = reads.message(app, None, false, &m, &machine);
        assert_eq!(
            told,
            Some((KOKORO, Message::ReadPart(3, bytes))),
            "{window}"
        );
        assert_eq!(reads.message(app, None, true, &m, &machine), None);
        // An app that has gone and one that nobody knows.
        reads.left(app, ReadError::Gone);
        let told = asks(&mut reads, Message::Read(4, window, 0), &machine);
        assert_eq!(told, no(4, ReadError::NotDescribed));
        let told = asks(&mut reads, Message::Read(4, 77, 0), &machine);
        assert_eq!(told, no(4, ReadError::Gone));
    }
}

#[test]
fn a_list_says_of_each_window_what_its_app_is() {
    let machine = Machine::new();
    let mut reads = Reads::default();
    reads.describes(SHOP);
    reads.describes(peer(4));
    let told = asks(&mut reads, Message::Windows(3), &machine);
    let (KOKORO, Message::WindowRows(3, rows)) = told else {
        panic!("{told:?}")
    };
    let rows = rows.iter();
    let rows: Vec<_> = rows
        .map(|r| (r.window, r.app.as_str(), r.describes, r.generation))
        .collect();
    let expected = [
        (40, "Print Shop", true, 43),
        (41, "Edit", false, 40),
        (43, "Print Shop", true, 41),
        (44, "", false, 8),
        (77, "a program in a terminal", false, 0),
    ];
    assert_eq!(rows, expected);
}

/// A lock can come while `windowd` answers. So `logind` counts last, and then the clock starts.
#[test]
fn a_lock_is_looked_for_after_each_answer_of_windowd() {
    let bytes = snapshot(surface(40), 1, 300).parts().unwrap();
    let mut machine = Machine::new();
    machine.apps[1].2[0] = (5, 40);
    // Each of these puts something out. The last step of each is the one that counts.
    for step in ["list", "ask", "first part", "next part"] {
        for locked in [false, true] {
            let mut reads = Reads::default();
            reads.describes(SHOP);
            machine.locked = false;
            if step.ends_with("part") {
                asks(&mut reads, Message::Read(3, 40, 0), &machine);
            }
            let whole = if step == "next part" {
                bytes.len()
            } else {
                bytes.len() - 1
            };
            for part in bytes[..whole].iter().filter(|_| step.ends_with("part")) {
                let m = Message::Described(1, part.clone());
                reads.message(SHOP, None, false, &m, &machine).unwrap();
            }
            machine.asked();
            machine.locked = locked;
            let last = Message::Described(1, bytes.last().unwrap().clone());
            let told = match step {
                "list" => asks(&mut reads, Message::Windows(3), &machine),
                "ask" => asks(&mut reads, Message::Read(3, 40, 0), &machine),
                "next part" => asks(&mut reads, Message::Read(3, 40, 1), &machine),
                _ => reads.message(SHOP, None, false, &last, &machine).unwrap(),
            };
            assert_eq!(told == no(3, ReadError::NotNow), locked, "{step}");
            let mut asked = machine.asked();
            asked.retain(|what| *what != "apps");
            let expected: &[&str] = match (step, locked) {
                ("list", _) => &["windows", "calm"],
                (_, false) => &["now", "active", "calm", "now"],
                (_, true) => &["now", "active", "calm"],
            };
            assert_eq!(asked, expected, "{step}");
        }
    }
    // In front counts for the reader, not for the app that answers.
    machine.locked = false;
    machine.front = SHOP;
    let mut reads = Reads::default();
    reads.describes(SHOP);
    let told = asks(&mut reads, Message::Read(3, 40, 0), &machine);
    assert_eq!(told, no(3, ReadError::NotNow));
}

#[test]
fn what_cannot_be_sent_ends_the_read() {
    let sent = RefCell::new(Vec::new());
    let takes = |full: Peer| {
        let sent = &sent;
        move |to: Peer, m: Message| {
            sent.borrow_mut().push((to, m));
            to != full
        }
    };
    // The app takes no more messages.
    let mut desk = Desk::new();
    let question = desk.begin(7);
    desk.reads.send(Some(question.clone()), takes(SHOP));
    assert_eq!(sent.take(), [question, no(7, ReadError::NoAnswer)]);
    assert!(desk.empty());
    // It did not get the question, so it owes no answer, and it still describes its windows.
    desk.reads.describes(SHOP);
    assert!(desk.reads.owe.is_empty());
    // What it owes from before stays owed: memory can be short while the older ones wait there.
    desk.reads.owe.push((SHOP, 0));
    desk.now += S;
    let question = desk.begin(8);
    desk.reads.send(Some(question), takes(SHOP));
    sent.take();
    assert_eq!(desk.reads.owe, [(SHOP, 0)]);
    let question = desk.begin(8);
    assert_eq!(question.0, SHOP);
    desk.reads.send(Some(question.clone()), takes(EDIT));
    assert_eq!(sent.take(), [question]);
    assert!(!desk.empty());
    // The reader takes no more. Nobody is told, and nothing is kept.
    let part = desk.all(3, &parts(WINDOW, 1, 300));
    assert!(!desk.empty());
    desk.reads.send(Some(part.clone()), takes(KOKORO));
    assert_eq!(sent.take(), [part]);
    assert!(desk.empty());
    assert_eq!(desk.reads.describe, [SHOP]);
    desk.reads.send(None, |_, _| panic!("nothing to send"));
}

/// What a hung app does not take stays in its channel, which holds 64 messages. If it is full when the
/// app wakes and asks for something, the app is ended.
#[test]
fn a_hung_app_gets_eight_questions_and_no_more() {
    let parts = parts(WINDOW, 1, 300);
    let edit = || Window {
        owner: Some(EDIT),
        surface: surface(41),
    };
    // It hangs at the first question, or at a later part.
    for answers in [0, 1] {
        let mut desk = Desk::new();
        let mut asked = 0;
        for n in 0..8 {
            asked = desk.asks(1 + n);
            if n == 0 && answers == 1 {
                let next = desk.answers(SHOP, asked, &parts[0]).unwrap();
                assert_eq!(next.0, SHOP);
            }
            desk.now += S;
            let told = desk.reads.expire(desk.now);
            assert_eq!(told, Some(no(1 + n, ReadError::NoAnswer)));
        }
        let in_front = desk.asked_front.get();
        for n in 9..200 {
            desk.now += S;
            assert_eq!(desk.begin(n), no(n, ReadError::NoAnswer));
        }
        // That costs nobody anything, and the others can be read.
        assert_eq!((desk.reads.asked, desk.asked_front.get()), (8, in_front));
        assert!(desk.reads.starts.len() <= 8);
        assert_eq!(desk.begin_at(KOKORO, 300, Some(edit())).0, EDIT);
        assert_eq!(desk.reads.failed(EDIT, asked, ReadError::NotNow), None);
        assert_eq!(desk.begin(301), no(301, ReadError::NoAnswer));
        // It wakes. Its first answer is for the first question, so it is asked again, once.
        assert_eq!(desk.answers(SHOP, asked - 7, &parts[0]), None);
        desk.asks(302);
        assert_eq!(desk.begin(303), no(303, ReadError::NoAnswer));
        // The last one shows that it has taken them all.
        assert_eq!(desk.answers(SHOP, asked, &parts[0]), None);
        for n in 0..7 {
            desk.asks(310 + n);
        }
        assert_eq!(desk.begin(320), no(320, ReadError::NoAnswer));
    }
    // What an app owes goes with it, and is owed also after a lock.
    let mut desk = Desk::new();
    desk.asks(1);
    desk.reads.lock();
    assert_eq!(desk.reads.owe, [(SHOP, 1)]);
    desk.reads.left(SHOP, ReadError::Gone);
    assert!(desk.reads.owe.is_empty());
}

/// An app drops an answer if its channel is full or memory is short. It takes its questions in order, so
/// the next answer shows that nothing is left of the older ones.
#[test]
fn an_app_whose_answers_got_lost_can_be_read_again() {
    let parts = parts(WINDOW, 1, 300);
    for refuses in [false, true] {
        let mut desk = Desk::new();
        for round in 0..50 {
            // Seven in a row are lost.
            for n in 0..7 {
                desk.asks(100 * round + n);
                desk.now += S;
                desk.reads.expire(desk.now).unwrap();
            }
            desk.now += 10 * S;
            let asked = desk.asks(100 * round + 8);
            assert_eq!(desk.reads.owe.len(), 8);
            if refuses {
                desk.reads.failed(SHOP, asked, ReadError::NotNow).unwrap();
            } else {
                desk.all(asked, &parts);
            }
            assert!(desk.reads.owe.is_empty());
        }
    }
}

#[test]
fn only_what_is_about_reading_goes_to_the_reads() {
    use Message::*;
    let machine = Machine::new();
    for (m, its) in [
        (Windows(1), true),
        (Read(1, 40, 0), true),
        (Described(1, vec![1]), true),
        (ReadFailed(1, ReadError::Gone), true),
        (Seek(1, 40, 0, query(false)), true),
        (Found(1, vec![1]), true),
        (Finds, false),
        (Find(1, 40, 0, query(false)), false),
        (SeekPart(1, vec![1]), false),
        (Describes, false),
        (MoveSupport, false),
        (Describe(1, 40, 0), false),
        (ReadPart(1, vec![1]), false),
    ] {
        assert_eq!(concerns(&m), its, "{m:?}");
        if !its {
            let mut reads = Reads::default();
            assert_eq!(reads.message(KOKORO, kokoro(), false, &m, &machine), None);
        }
    }
}

/// `driver` is only built for Sumi, so what follows reads its text, without comments and spaces.
fn code(text: &str) -> String {
    let code = text.lines().map(|line| line.split("//").next().unwrap());
    let code: String = code.flat_map(str::split_whitespace).collect();
    // `rustfmt` puts these where it breaks a line.
    code.replace(",)", ")").replace(",}", "}")
}
fn clients() -> String {
    code(include_str!("../driver/desktop/clients.rs"))
}
/// Each of these is there once, and after the one before.
fn in_order(text: &str, these: &[&str]) {
    let mut last = 0;
    for one in these {
        assert_eq!(text.matches(one).count(), 1, "{one}");
        let at = text.find(one).unwrap();
        assert!(at > last, "{one}");
        last = at
    }
}
/// What is between two functions that follow each other.
fn function<'a>(text: &'a str, head: &str, next: &str) -> &'a str {
    let (_, rest) = text.split_once(head).unwrap();
    rest.split_once(next).unwrap().0
}

/// `reads::message` decides. These are the calls that it cannot be tested with.
#[test]
fn the_driver_asks_what_the_reads_want_to_know() {
    let text = clients();
    // Whole functions: with only a piece of one, more could stand behind it, such as `|| true`.
    let its = "fnpeer(child:&ChildJob)->Peer{Peer{session:child.instance.session,\
               uid:child.owner.uid,app:child.owner.app,pid:child.owner.pid}}structOutside";
    assert!(text.contains(its));
    let outside = function(
        &text,
        "implreads::OutsideforOutside<'_>{",
        "pub(incrate::driver)",
    );
    let its = [
        "fnapps(&self)->Vec<reads::App>{letapp=|(i,child):(&Instance,&ChildJob)|reads::App{\
         peer:peer(child),name:(self.desk.name)(*i),windows:child.surfaces().collect()};\
         self.children.iter().map(app).collect()}",
        // No question to `windowd` is without an end.
        "fnwindows(&self)->Result<Vec<Row>,Status>{self.child.windows(deadline_after(FRONT_NS))}",
        // The reader, and not who sent this message: that can be the app that answers.
        "fnactive(&self,reader:Peer)->bool{\
         letactive=Evidence{purpose:Purpose::Active,epoch:0,serial:0};\
         letits=self.clients.iter().find(|(_,c)|c.peer==reader);\
         letchild=its.and_then(|(i,_)|self.children.get(i));\
         letuntil=deadline_after(FRONT_NS);\
         child.is_some_and(|child|child.exchange(active,until).is_ok())}",
        "fncalm(&self)->bool{(self.desk.calm)()}",
        "fnnow(&self)->u64{clock_get()}",
        "}",
    ];
    assert_eq!(outside, its.concat());
    let tell = "fntell(&mutself,told:Option<Told>){letclients=&self.clients;\
                self.reads.send(told,|to,m|{letits=clients.values().find(|c|c.peer==to);\
                its.is_some_and(|c|c.send(m).is_ok())})}fnmessage(";
    assert!(text.contains(tell));
    let guest = code(include_str!("../guest.rs"));
    // The first window and the extra ones.
    let surfaces = "fnsurfaces(&self)->implIterator<Item=(u64,u64)>{\
                    letroots=self.roots.iter().map(|(lease,_)|lease);\
                    self._lease.iter().chain(roots).map(Lease::identity)}";
    assert!(guest.contains(surfaces));
    let windows = function(&guest, "pubfnwindows(&self,until:u64)", "pubfn");
    let (_, windows) = windows.split_once('{').unwrap();
    let its = "self._lease.as_ref().ok_or(sumi_proto::ACCESS_DENIED)?.windows(until)}";
    assert_eq!(windows, its);
    // Whether a reader is in front hangs on this answer, and on its end.
    let exchange = function(&guest, "pubfnexchange(", "#[cfg(");
    let its = "&self,q:sumi_proto::window::admission::Evidence,until:u64)->Result<(),Error>{\
               self._lease.as_ref().ok_or(Error::AccessDenied)?.exchange(q,until)}";
    assert_eq!(exchange, its);
    let admission = code(include_str!("../admission.rs"));
    let identity = "fnidentity(&self)->(u64,u64){(self.binding.generation,self.binding.launch)}";
    assert!(admission.contains(identity));
}

#[test]
fn a_reader_without_the_right_is_denied() {
    let text = clients();
    // `child` is the app at the other end of the channel that the message came from, and the right is
    // that of this running copy.
    let dispatch = function(&text, "fndispatch(", "fntell(");
    in_order(
        dispatch,
        &[
            "letchild=children.get(&i)?;",
            "channel::receive(raw(&c.exchange)",
            "letOk(peer)=appd::exchange::authenticate(i.session,child.owner,&stamp)else{returnSome(i);};",
            // Without this the channel is never looked at again.
            "ifc.arm().is_err(){returnSome(i);}",
            "ifm==Clip::Describes{self.reads.describes(peer);returnNone;}",
            "ifm==Clip::Finds{self.reads.finds(peer);returnNone;}",
            "ifprotected{self.stop_reading();}",
            "ifreads::concerns(&m){letout=Outside{clients:&self.clients,child,children,desk:&desk};",
            "letreads=&mutself.reads;",
            "lettold=reads.message(peer,child.system(),protected,&m,&out);",
            "self.tell(told);returnNone;}",
            // Here a message that nobody knows ends the app.
            "self.message(peer,child,children,m).err().map(|_|i)",
        ],
    );
}

#[test]
fn the_protected_branch_answers_a_reader() {
    let text = clients();
    let dispatch = function(&text, "fndispatch(", "fntell(");
    in_order(
        dispatch,
        &[
            "letprotected=desk.protected;",
            "ifprotected{self.stop_reading();}",
            "reads.message(peer,",
            "ifprotected{self.end_drag();",
        ],
    );
    let lock = function(&text, "fnlock(", "fndispatch(");
    assert!(lock.contains("self.transfers.suspend();self.stop_reading();}"));
    let stop = function(&text, "fnstop_reading(", "fnlock(");
    assert!(stop.contains("{lettold=self.reads.lock();self.tell(told);}"));
}

/// The request comes on a channel of its own, and nothing else has to happen before the read is over.
#[test]
fn a_logout_or_a_shutdown_ends_a_read_at_once() {
    let ending = code(include_str!("../driver/ending.rs"));
    let request = function(&ending, "fnend_request(", "Kind::Abort=>");
    in_order(
        request,
        &[
            "Kind::Logout|Kind::Shutdown=>{",
            "ifself.broker.prepare(reason).is_err(){c.send(&refused)?}else{",
            "ifletSome(d)=&mutself.desktop{d.clients.stop_reading()}}returnOk(false);",
        ],
    );
    // Nothing else prepares an end.
    let all = [
        include_str!("../driver.rs"),
        include_str!("../driver/ending.rs"),
        include_str!("../driver/desktop.rs"),
        include_str!("../driver/desktop/clients.rs"),
    ];
    let prepares = all.map(|text| code(text).matches("broker.prepare(").count());
    assert_eq!(prepares, [0, 1, 0, 0]);
}

#[test]
fn nothing_goes_out_after_a_lock_that_windowd_did_not_know_of() {
    let desktop = code(include_str!("../driver/desktop.rs"));
    assert!(desktop.contains("protected:d.locked||self.broker.preparing().is_some(),"));
    // On this channel `logind` tells of a lock.
    let calm = "calm:&||matches!(wait_one(issuer,SIG_READABLE,0),Err(Error::TimedOut))}";
    assert!(desktop.contains(calm));
    assert!(desktop.contains("letissuer=self.issuer;letdesk=clients::Desk{"));
    // The name of the same app, from its manifest.
    let name = "name:&|i|{letapp=children.get(&i)?.system();\
                letentry=system::started_from(sealed,app,entries.get(&i))?;\
                Some(entry.manifest.application.name.clone())}";
    assert!(desktop.contains(name));
}

#[test]
fn a_retired_client_leaves_its_read() {
    let text = clients();
    let retire = function(&text, "fnretire(", "fndeadline(");
    assert!(retire.contains("self.transfers.disconnect(c.peer);lettold=self.reads.left(c.peer,ReadError::Gone);self.tell(told);}}"));
    // An app that is still there and sent what is no message is not "closed".
    let dispatch = function(&text, "fndispatch(", "fntell(");
    let nonsense = "ifresult.is_err_and(|why|why!=Unreadable::Unavailable){lettold=self.reads\
                    .left(peer,ReadError::Bad);self.tell(told);}self.retire(i);returnNone;";
    assert!(dispatch.contains(nonsense));
    let deadline = function(&text, "fndeadline(", "fnexpire(");
    assert!(deadline.contains(".min(self.reads.deadline())}"));
    let expire = function(&text, "fnexpire(", "fnlock(");
    assert!(expire.contains("self.transfers.expire(clock_get());lettold=self.reads.expire(clock_get());self.tell(told);}"));
}

/// A search goes to the app of the window, and only if that has said that it answers one. All that a
/// program needs to read a window it needs for this too.
#[test]
fn a_search_needs_the_same_right() {
    let mut machine = Machine::new();
    let mut reads = Reads::default();
    let seek = |part| Message::Seek(3, 40, part, query(false));
    // It describes its windows. That is not the same.
    reads.describes(SHOP);
    reads.finds(EDIT);
    assert_eq!(
        asks(&mut reads, seek(0), &machine),
        no(3, ReadError::NotDescribed)
    );
    reads.finds(SHOP);
    machine.asked();
    let suzuri = APPS.iter().find(|app| !app.rights.reads_windows);
    for (app, protected, why) in [
        (None, false, ReadError::Denied),
        (suzuri, true, ReadError::Denied),
        (kokoro(), true, ReadError::NotNow),
    ] {
        for part in [0, 1] {
            let told = reads.message(KOKORO, app, protected, &seek(part), &machine);
            assert_eq!(told, Some(no(3, why)));
        }
    }
    assert_eq!(machine.asked(), [""; 0]);
    // In front, and nothing locked, as for a look.
    machine.front = SHOP;
    assert_eq!(
        asks(&mut reads, seek(0), &machine),
        no(3, ReadError::NotNow)
    );
    machine.front = KOKORO;
    machine.locked = true;
    assert_eq!(
        asks(&mut reads, seek(0), &machine),
        no(3, ReadError::NotNow)
    );
    assert!(reads.read.is_none() && reads.starts.is_empty());
    machine.locked = false;
    machine.asked();
    let told = asks(&mut reads, seek(0), &machine);
    assert_eq!(told, (SHOP, Message::Find(1, 40, 0, query(false))));
    assert_eq!(machine.asked(), ["apps", "now", "active", "calm", "now"]);
    // The app needs no right to answer.
    let m = Message::Found(1, few());
    let told = reads.message(SHOP, None, false, &m, &machine);
    assert_eq!(told, Some((KOKORO, Message::SeekPart(3, few()))));
    assert_eq!(machine.asked(), ["now", "active", "calm", "now"]);
    let gone = Message::Seek(4, 77, 0, query(false));
    assert_eq!(asks(&mut reads, gone, &machine), no(4, ReadError::Gone));
    // Neither goes on after a lock or behind another window that comes while the app searches.
    for locked in [false, true] {
        machine.front = KOKORO;
        machine.locked = false;
        let (_, Message::Find(asked, ..)) = asks(&mut reads, seek(0), &machine) else {
            panic!("not asked")
        };
        machine.locked = locked;
        machine.front = if locked { KOKORO } else { SHOP };
        let m = Message::Found(asked, few());
        let told = reads.message(SHOP, None, false, &m, &machine);
        assert_eq!(told, Some(no(3, ReadError::NotNow)));
        assert!(reads.read.is_none());
    }
    // An app that has gone has said nothing any more.
    machine.front = KOKORO;
    machine.locked = false;
    reads.left(SHOP, ReadError::Gone);
    assert_eq!(
        asks(&mut reads, seek(0), &machine),
        no(3, ReadError::NotDescribed)
    );
}

/// The 48 in ten seconds and the eight debts are of looks and searches together.
#[test]
fn a_search_counts_as_a_look() {
    let q = query(false);
    let mut desk = Desk::new();
    for n in 0..24 {
        let asked = desk.asks(1 + n);
        desk.reads.failed(SHOP, asked, ReadError::NotNow).unwrap();
        let asked = desk.seeks(1 + n, &q);
        desk.finds(SHOP, asked, &few()).unwrap();
    }
    assert_eq!(desk.seek(60, &q), no(60, ReadError::Busy));
    assert_eq!(desk.begin(61), no(61, ReadError::Busy));
    desk.now += 10 * S;
    // Now it hangs.
    for n in 0..8 {
        if n % 2 == 0 {
            desk.asks(70 + n);
        } else {
            desk.seeks(70 + n, &q);
        }
    }
    assert_eq!(desk.seek(80, &q), no(80, ReadError::NoAnswer));
    assert_eq!(desk.begin(81), no(81, ReadError::NoAnswer));
    // An answer to the last search settles the looks before it.
    let last = desk.reads.asked;
    assert_eq!(desk.finds(SHOP, last, &few()), None);
    assert!(desk.reads.owe.is_empty());
    // A question that the app did not take is none that it owes.
    let question = desk.seek(82, &q);
    let sent = RefCell::new(Vec::new());
    desk.reads.send(Some(question.clone()), |to, m| {
        sent.borrow_mut().push((to, m));
        to != SHOP
    });
    assert_eq!(sent.take(), [question, no(82, ReadError::NoAnswer)]);
    assert!(desk.empty() && desk.reads.owe.is_empty());
}

#[test]
fn a_search_goes_on_part_by_part() {
    let (q, parts) = (query(true), many());
    let mut desk = Desk::new();
    let asked = desk.seeks(7, &q);
    let mut told = desk.all_found(asked, &q, &parts);
    for (n, bytes) in parts.iter().enumerate() {
        assert_eq!(told, (KOKORO, Message::SeekPart(7, bytes.clone())), "{n}");
        // An app that answers twice, or more than it was asked for.
        assert_eq!(desk.finds(SHOP, asked, bytes), None);
        assert_eq!(desk.reads.failed(SHOP, asked, ReadError::Gone), None);
        if n + 1 < parts.len() {
            assert!(!desk.empty());
            told = desk.found_part(7, n as u16 + 1)
        }
    }
    assert!(desk.empty());
    // What the app refuses is an answer too.
    for why in [
        Refused::NoTable,
        Refused::NoColumn(12),
        Refused::Letters(12),
        Refused::Changed,
    ] {
        let part = find::parts(&Err(why)).unwrap().remove(0);
        let asked = desk.seeks(8, &q);
        let told = desk.finds(SHOP, asked, &part);
        assert_eq!(told, Some((KOKORO, Message::SeekPart(8, part))));
        assert!(desk.empty());
    }
    // And its reasons for no answer are those of a look.
    let asked = desk.seeks(9, &q);
    let told = desk.reads.failed(SHOP, asked, ReadError::NotNow);
    assert_eq!(told, Some(no(9, ReadError::NotNow)));
}

#[test]
fn a_search_ends_a_read_and_the_other_way_round() {
    let q = query(true);
    let (looked, found) = (parts(WINDOW, 1, 300), many());
    // While the app is asked, and while the reader fetches. All have the reader's number 7.
    for fetching in [false, true] {
        let mut desk = Desk::new();
        let look = desk.asks(7);
        if fetching {
            desk.all(look, &looked);
        }
        let search = desk.seeks(7, &q);
        assert_ne!(look, search);
        // The late answer reaches nobody, and does not harm the search.
        assert_eq!(desk.answers(SHOP, look, &looked[0]), None);
        let told = desk.all_found(search, &q, &found);
        assert_eq!(told, (KOKORO, Message::SeekPart(7, found[0].clone())));

        let mut desk = Desk::new();
        let search = desk.seeks(7, &q);
        if fetching {
            desk.all_found(search, &q, &found);
        }
        let look = desk.asks(7);
        assert_eq!(desk.finds(SHOP, search, &found[0]), None);
        let told = desk.all(look, &looked);
        assert_eq!(told, (KOKORO, Message::ReadPart(7, looked[0].clone())));

        // A search ends a search.
        let first = desk.seeks(7, &q);
        if fetching {
            desk.all_found(first, &q, &found);
        }
        let second = desk.seeks(8, &query(false));
        assert_eq!(desk.finds(SHOP, first, &few()), None);
        let told = desk.finds(SHOP, second, &few());
        assert_eq!(told, Some((KOKORO, Message::SeekPart(8, few()))));
    }
    // A part of one is not fetched as a part of the other.
    let mut desk = Desk::new();
    let look = desk.asks(7);
    desk.all(look, &looked);
    assert_eq!(desk.found_part(7, 1), no(7, ReadError::NoAnswer));
    assert!(desk.empty());
    let search = desk.seeks(7, &q);
    desk.all_found(search, &q, &found);
    assert_eq!(desk.part(7, 1), no(7, ReadError::NoAnswer));
    assert!(desk.empty());
    // Another program with the right waits for either.
    desk.seeks(8, &q);
    desk.front.set(Some(EDIT));
    let busy = (EDIT, Message::ReadFailed(1, ReadError::Busy));
    let told = desk.start(EDIT, 1, Some(shop(WINDOW)), Some(&q));
    assert_eq!(told, busy);
    assert_eq!(desk.begin_at(EDIT, 1, Some(shop(WINDOW))), busy);
}

#[test]
fn a_search_has_three_seconds() {
    let (q, parts) = (query(true), many());
    let mut desk = Desk::new();
    desk.slow = S / 5;
    let asked = desk.seeks(7, &q);
    let until = desk.now + desk.slow + 3 * S;
    assert_eq!(desk.reads.deadline(), until);
    assert_eq!(desk.reads.expire(until - 1), None);
    assert_eq!(desk.reads.expire(until), Some(no(7, ReadError::NoAnswer)));
    assert!(desk.empty());
    assert_eq!(desk.finds(SHOP, asked, &parts[0]), None);
    // An answer that is taken before the clock is looked at is late too.
    let asked = desk.seeks(8, &q);
    desk.now = desk.reads.deadline();
    let told = desk.finds(SHOP, asked, &parts[0]);
    assert_eq!(told, Some(no(8, ReadError::NoAnswer)));
    // It has found all with the first part. For the others together it has a second.
    let asked = desk.seeks(9, &q);
    desk.now = desk.reads.deadline() - 1;
    assert_eq!(desk.finds(SHOP, asked, &parts[0]).unwrap().0, SHOP);
    let until = desk.now + S;
    assert_eq!(desk.reads.deadline(), until);
    desk.now = until - 1;
    assert_eq!(desk.finds(SHOP, asked, &parts[1]).unwrap().0, SHOP);
    assert_eq!(desk.reads.deadline(), until);
    assert_eq!(desk.reads.expire(until), Some(no(9, ReadError::NoAnswer)));
    // The reader has two to fetch them.
    let asked = desk.seeks(10, &q);
    desk.all_found(asked, &q, &parts);
    let until = desk.now + desk.slow + 2 * S;
    assert_eq!(desk.reads.deadline(), until);
    desk.now = until;
    assert_eq!(desk.found_part(10, 1), no(10, ReadError::NoAnswer));
    assert!(desk.empty());
}

#[test]
fn an_app_that_ends_is_gone() {
    let (q, parts) = (query(true), many());
    // While it searches, between two parts, and while the reader fetches.
    for step in 0..3 {
        for leaves in [SHOP, KOKORO] {
            let mut desk = Desk::new();
            desk.reads.finds(leaves);
            let asked = desk.seeks(7, &q);
            match step {
                0 => {}
                1 => drop(desk.finds(SHOP, asked, &parts[0])),
                _ => drop(desk.all_found(asked, &q, &parts)),
            }
            // If the reader is the one that has gone, nobody is there to be told.
            let told = desk.reads.left(leaves, ReadError::Gone);
            assert_eq!(told, (leaves == SHOP).then(|| no(7, ReadError::Gone)));
            assert!(desk.empty() && desk.reads.find.is_empty());
            assert_eq!(desk.finds(SHOP, asked, &parts[0]), None);
        }
    }
}

#[test]
fn a_lock_forgets_what_was_found() {
    let (q, parts) = (query(true), many());
    for step in 0..3 {
        let mut desk = Desk::new();
        let asked = desk.seeks(7, &q);
        match step {
            0 => {}
            1 => drop(desk.finds(SHOP, asked, &parts[0])),
            _ => drop(desk.all_found(asked, &q, &parts)),
        }
        assert_eq!(desk.reads.lock(), Some(no(7, ReadError::NotNow)));
        assert!(desk.empty());
        // The app may answer when the screen is open again.
        assert_eq!(desk.finds(SHOP, asked, &parts[0]), None);
        assert_eq!(desk.found_part(7, 1), no(7, ReadError::NoAnswer));
    }
    // Another window in front between two parts does the same.
    let mut desk = Desk::new();
    let asked = desk.seeks(7, &q);
    desk.all_found(asked, &q, &parts);
    desk.front.set(Some(SHOP));
    assert_eq!(desk.found_part(7, 1), no(7, ReadError::NotNow));
    assert!(desk.empty());
}

#[test]
fn an_answer_that_makes_no_sense_is_bad() {
    let (q, good) = (query(true), many());
    let refusal = |why| find::parts(&Err(why)).unwrap();
    // A column that the question does not have, and groups that it does not ask for.
    let named = [
        Refused::NoColumn(13),
        Refused::NoWorth(0),
        Refused::Letters(9),
        Refused::TooManyGroups,
    ];
    let mut bad = vec![
        vec![b"nonsense".to_vec()],
        // The same part twice, and a part left out.
        vec![good[0].clone(), good[0].clone()],
        vec![good[0].clone(), good[2].clone()],
        // Something after the end.
        vec![[few(), vec![0]].concat()],
    ];
    bad.extend(named.map(refusal));
    let mut desk = Desk::new();
    for (n, parts) in bad.iter().enumerate() {
        let asked = desk.seeks(7, &q);
        let told = desk.all_found(asked, &q, parts);
        assert_eq!(told, no(7, ReadError::Bad), "{n}");
        assert!(desk.empty());
    }
    // A description is no answer to a search, and what was found describes no window.
    let asked = desk.seeks(7, &q);
    let look = &parts(WINDOW, 1, 1)[0];
    let told = desk.answers(SHOP, asked, look);
    assert_eq!(told, Some(no(7, ReadError::Bad)));
    let asked = desk.asks(7);
    let told = desk.finds(SHOP, asked, &few());
    assert_eq!(told, Some(no(7, ReadError::Bad)));
    // Nor are the right bytes in the other message.
    let asked = desk.seeks(7, &q);
    let told = desk.answers(SHOP, asked, &few());
    assert_eq!(told, Some(no(7, ReadError::Bad)));
    let asked = desk.asks(7);
    let told = desk.finds(SHOP, asked, look);
    assert_eq!(told, Some(no(7, ReadError::Bad)));
    // Every column of a question can be refused.
    let all = Query {
        filters: vec![Filter {
            column: 13,
            test: Test::Is,
            value: Value::Text("x".into()),
        }],
        group: Some((14, Some(15))),
        sort: Some((By::Column(16), true)),
        ..q
    };
    for column in 13..=16 {
        let asked = desk.seeks(8, &all);
        let part = refusal(Refused::NoColumn(column)).remove(0);
        let told = desk.finds(SHOP, asked, &part);
        assert_eq!(told, Some((KOKORO, Message::SeekPart(8, part))));
    }
}

/// An app can write what `Found::check` takes and what is still no answer to this question.
#[test]
fn more_rows_than_allowed_is_bad() {
    let page = usize::from(PAGE);
    let largest = Query {
        first: PAGE,
        ..query(false)
    };
    for (q, found, good) in [
        (&query(false), found(5, 10, false), true),
        (&query(false), found(6, 10, false), false),
        (&largest, found(page, 10, false), true),
        (&largest, found(page + 1, 10, false), false),
        // All rows only for who asks for them.
        (&query(true), found(3000, 10, true), true),
        (&query(false), found(5, 10, true), false),
        (&query(true), found(6, 10, false), false),
    ] {
        let parts = find::parts(&Ok(found)).unwrap();
        let mut desk = Desk::new();
        let asked = desk.seeks(7, q);
        let told = desk.all_found(asked, q, &parts);
        let expected = if good {
            (KOKORO, Message::SeekPart(7, parts[0].clone()))
        } else {
            no(7, ReadError::Bad)
        };
        assert_eq!(told, expected);
    }
    // More bytes than an answer may have. The app is not asked for the rest.
    let mut desk = Desk::new();
    let asked = desk.seeks(7, &query(true));
    let mut part = many()[0].clone();
    part[6..8].copy_from_slice(&(find::PARTS as u16 + 1).to_le_bytes());
    let told = desk.finds(SHOP, asked, &part);
    assert_eq!(told, Some(no(7, ReadError::Bad)));
}
