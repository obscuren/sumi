use super::*;
use std::collections::VecDeque;
mod security;
mod tell;

/// `appd`, with the messages it will send. Each says which request it is for.
#[derive(Default)]
struct Fake {
    /// So many messages cannot be sent.
    refuses: usize,
    /// The first look finds nothing, but it is still there.
    stays: bool,
    replies: VecDeque<Vec<u8>>,
    got: Vec<(Vec<u8>, Option<u8>)>,
}
impl Wire for &mut Fake {
    type File = u8;
    fn send(&mut self, b: &[u8], file: Option<u8>) -> io::Result<()> {
        if self.refuses > 0 {
            self.refuses -= 1;
            return Err(io::ErrorKind::OutOfMemory.into());
        }
        self.got.push((b.into(), file));
        Ok(())
    }
    fn receive(&mut self, max: usize, wait: bool) -> io::Result<Vec<u8>> {
        if self.stays {
            assert!(!wait, "nothing will come");
            self.stays = false;
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let b = self.replies.pop_front().ok_or(io::ErrorKind::BrokenPipe)?;
        assert!(b.len() <= max);
        Ok(b)
    }
}
fn replies(list: &[Vec<u8>]) -> Fake {
    Fake {
        replies: list.iter().cloned().collect(),
        ..Default::default()
    }
}
const EDIT: App = App {
    origin: None,
    directory: "Edit.app",
};
const NOTES: File = File {
    name: "notes.txt",
    app: Some(EDIT),
    mime: Some("text/plain"),
    keep: Keep::Always,
};

#[test]
fn each_request_gets_its_own_answer() {
    let missing = Answer::Missing;
    let mut appd = replies(&[
        missing.encode(1).unwrap(),
        Answer::Unknown.encode(2).unwrap(),
    ]);
    let mut t = Talk::new(&mut appd);
    assert_eq!(t.start(EDIT).unwrap(), missing);
    assert_eq!(t.open(5, NOTES).unwrap(), Answer::Unknown);
    let [(start, None), (open, Some(5))] = &appd.got[..] else {
        panic!("{:?}", appd.got)
    };
    let app = EDIT;
    assert_eq!(
        Request::decode(start, 0),
        Ok(Request::Start { serial: 1, app })
    );
    let expected = Request::File {
        serial: 2,
        name: NOTES.name,
        app: NOTES.app,
        mime: NOTES.mime,
        keep: NOTES.keep,
    };
    assert_eq!(Request::decode(open, 1), Ok(expected));
}
#[test]
fn a_connection_in_use_goes_on_with_the_next_serial() {
    let mut appd = replies(&[Answer::Missing.encode(8).unwrap()]);
    let answer = Talk::after(&mut appd, 7).start(EDIT).unwrap();
    assert_eq!(answer, Answer::Missing);
    assert_eq!(Request::decode(&appd.got[0].0, 0).unwrap().serial(), 8);
}
#[test]
fn too_many_connections_is_busy_even_if_the_request_was_not_sent() {
    for refuses in [0, 1] {
        let mut appd = replies(&[BUSY.to_vec()]);
        appd.refuses = refuses;
        assert_eq!(Talk::new(&mut appd).open(5, NOTES).unwrap(), Answer::Busy);
    }
}
#[test]
fn a_request_that_was_not_sent_is_an_error_at_once() {
    let mut appd = Fake {
        refuses: 1,
        ..Default::default()
    };
    let mut t = Talk::new(&mut appd);
    // `appd` is gone, also for the next one.
    for _ in 0..2 {
        let e = t.open(5, NOTES).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotConnected);
    }
    assert!(appd.got.is_empty());
    // As is one that cannot be written down.
    let mut appd = Fake::default();
    let q = File {
        name: "/etc/passwd",
        ..NOTES
    };
    let e = Talk::new(&mut appd).open(5, q).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
    assert!(appd.got.is_empty());
}
#[test]
fn after_a_request_that_could_not_be_sent_the_next_one_works() {
    let mut appd = replies(&[Answer::Missing.encode(2).unwrap()]);
    (appd.refuses, appd.stays) = (1, true);
    let mut t = Talk::new(&mut appd);
    let e = t.open(5, NOTES).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::OutOfMemory);
    assert_eq!(t.open(6, NOTES).unwrap(), Answer::Missing);
    let [(b, Some(6))] = &appd.got[..] else {
        panic!("{:?}", appd.got)
    };
    assert_eq!(Request::decode(b, 1).unwrap().serial(), 2);
}
#[test]
fn an_answer_that_nobody_asked_for_ends_the_connection() {
    // It is there although the request was not sent, or it has the number of that one.
    let mut appd = replies(&[Answer::Unknown.encode(1).unwrap()]);
    appd.refuses = 1;
    let mut t = Talk::new(&mut appd);
    for _ in 0..2 {
        let e = t.open(5, NOTES).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotConnected);
    }
    let mut appd = replies(&[Answer::Unknown.encode(1).unwrap()]);
    (appd.refuses, appd.stays) = (1, true);
    let mut t = Talk::new(&mut appd);
    t.open(5, NOTES).unwrap_err();
    assert_eq!(t.open(6, NOTES).unwrap(), Answer::Uncertain);
    t.open(7, NOTES).unwrap_err();
    assert_eq!(appd.got.len(), 1);
}
#[test]
fn without_a_clear_answer_the_outcome_is_unknown_and_nothing_is_sent_again() {
    let late = Answer::Missing.encode(7).unwrap();
    for list in [vec![], vec![late], vec![b"nonsense".to_vec()]] {
        let mut appd = replies(&list);
        let mut t = Talk::new(&mut appd);
        assert_eq!(t.open(5, NOTES).unwrap(), Answer::Uncertain);
        // The answer to the first may still come, so there is no second.
        let e = t.start(EDIT).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotConnected);
        assert_eq!(appd.got.len(), 1);
    }
}
