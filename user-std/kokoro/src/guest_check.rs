//! What `cargo xtask kokoro-check` has to know of Kokoro in a guest: whether it reaches the network, and
//! what its window shows. A program without the network service in its view is to reach nothing, not even
//! this computer.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io::{self, ErrorKind};
use std::net::TcpStream;

use sumi_ai::{Conversation, Models, Stop, To};

/// `llmfake` knows by this that the message is no question.
const SHOWS: &str = "Kokoro shows: ";

/// Tells the server of the model what the window shows, each time that this is something else. A sealed
/// app has no log, no file and no action, only its window and the model service.
///
/// Nothing is told before somebody opens Kokoro: it starts with the desktop, when that server can still
/// be starting too.
///
/// If one message does not arrive, there are no more. So the check cannot pass with one missing.
#[derive(Default)]
pub struct Told {
    title: String,
    last: RefCell<String>,
    waiting: RefCell<VecDeque<String>>,
    failed: Cell<bool>,
    opened: Cell<bool>,
}

impl Told {
    pub fn new(title: &str) -> Told {
        Told {
            title: title.into(),
            ..Told::default()
        }
    }

    pub fn in_front(&self) {
        self.opened.set(true);
    }

    /// Call this before every picture. Whether something is to be sent.
    pub fn shows(&self, shown: &str) -> bool {
        if self.failed.get() || !self.opened.get() {
            return false;
        }
        if *self.last.borrow() != shown {
            self.last.replace(shown.into());
            let line = format!("{SHOWS}{} | {shown}", self.title);
            // One message is one line.
            let line = line.replace(char::is_control, " ");
            self.waiting.borrow_mut().push_back(line);
        }
        !self.waiting.borrow().is_empty()
    }

    /// The next message, the oldest first.
    pub fn next(&self) -> Option<String> {
        self.waiting.borrow_mut().pop_front()
    }

    pub fn sent(&self, arrived: bool) {
        if !arrived {
            self.failed.set(true);
            self.waiting.borrow_mut().clear();
        }
    }
}

/// Sends the next message, if there is one.
#[cfg(feature = "guest-check")]
pub fn tell(told: &std::rc::Rc<Told>) -> Option<kami::Background> {
    let (message, told) = (told.next()?, told.clone());
    Some(kami::Background::new(
        move || send(&sumi_ai::Service, message),
        move |arrived| told.sent(arrived == Some(true)),
    ))
}

/// Sends one message, and waits for the end of the answer. Whether it arrived.
fn send(models: &impl Models, message: String) -> bool {
    let mut conversation = Conversation::default();
    conversation.user(message);
    let answer = models.ask(To::Default, &conversation, &Stop::new());
    answer.is_ok_and(|mut pieces| pieces.all(|piece| piece.is_ok()))
}

/// Tries once to connect to `llmfake`, and says what came of it in the title of the window. The view
/// has no place for it, and an app has no log.
#[cfg(feature = "guest-check")]
pub fn title() -> String {
    let (server, limit) = (([127, 0, 0, 1], 8081), std::time::Duration::from_secs(2));
    let reached = TcpStream::connect_timeout(&server.into(), limit);
    format!("Kokoro: {}", said(&reached))
}

/// A network that is only down has the same kind as none at all, and proves nothing.
fn said(reached: &io::Result<TcpStream>) -> &'static str {
    match reached {
        Ok(_) => "connected",
        Err(e) if e.kind() == ErrorKind::ConnectionRefused => "refused",
        Err(e) if e.to_string().ends_with("/svc/net is not in its view") => "no network service",
        Err(_) => "no answer",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use sumi_ai::fake::Fake;
    use sumi_ai::{Error, Piece};

    #[test]
    fn each_new_thing_that_is_shown_is_told_once_and_in_order() {
        let told = Told::new("Kokoro: no network service");
        assert!(!told.shows("not open yet") && told.next().is_none());
        told.in_front();
        assert!(told.shows("a | b"));
        assert!(told.shows("a | b"));
        assert!(told.shows("a | cannot\nsee"));
        assert!(told.shows("a | b"));
        let all: Vec<_> = std::iter::from_fn(|| told.next()).collect();
        let line = |shown| format!("Kokoro shows: Kokoro: no network service | {shown}");
        // What was there for a moment only is told too.
        assert_eq!(all, [line("a | b"), line("a | cannot see"), line("a | b")]);
        assert!(!told.shows("a | b"));
        told.sent(true);
        assert!(told.shows("c"));

        // With one missing nothing more comes, so the check waits in vain.
        assert_eq!(told.next(), Some(line("c")));
        assert!(told.shows("d"));
        told.sent(false);
        assert_eq!(told.next(), None);
        assert!(!told.shows("e"));
        assert_eq!(told.next(), None);
    }

    #[test]
    fn a_message_is_one_turn_to_the_default_model() {
        let end = || Ok(Piece::End { cut_short: false });
        let models = Fake::new()
            .answers(vec![Ok(Piece::Text("What?".into())), end()])
            .answers(vec![Err(Error::Gone)]);
        assert!(send(&models, "Kokoro shows: a".into()));
        assert!(!send(&models, "Kokoro shows: b".into()));
        assert_eq!(models.asked_models(), [None, None]);
        let asked = models.asked();
        let turns: Vec<_> = asked[0].turns().collect();
        assert_eq!(turns, [(sumi_ai::Role::User, "Kokoro shows: a")]);
    }

    /// Both have the words for themselves, as neither needs the other to be built.
    #[test]
    fn llmfake_knows_the_words() {
        let line = |code: &str| {
            let mut lines = code.lines();
            let line = lines.find(|line| line.starts_with("const SHOWS: "));
            line.map(String::from)
        };
        let its = line(include_str!("../../llmfake/src/lib.rs"));
        assert!(its.is_some());
        assert_eq!(its, line(include_str!("guest_check.rs")));
    }

    #[test]
    fn only_a_program_without_the_service_has_no_network_service() {
        // The text is that of Sumi's `std`.
        let sumi =
            include_str!("../../../third_party/rust-std-sumi/files/std/src/sys/pal/sumi/net.rs");
        let none = "this program has no network: /svc/net is not in its view";
        assert!(sumi.contains(none));
        for (kind, text, what) in [
            (ErrorKind::NetworkDown, none, "no network service"),
            (
                ErrorKind::NetworkDown,
                "the network service is not running, is still starting, or has no room now",
                "no answer",
            ),
            (
                ErrorKind::ConnectionRefused,
                "Connection refused",
                "refused",
            ),
            (ErrorKind::TimedOut, "Operation timed out", "no answer"),
        ] {
            assert_eq!(said(&Err(io::Error::new(kind, text))), what, "{text}");
        }
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let reached = TcpStream::connect(listener.local_addr().unwrap());
        assert_eq!(said(&reached), "connected");
    }
}
