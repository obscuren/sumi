//! A channel between an app and the desktop, besides those that Kami uses itself. The desktop gives it to
//! the program at its start, by a name. What is said on it is a matter of the two.
use std::{cell::RefCell, rc::Rc};

type Hears = Rc<dyn Fn(Option<&[u8]>)>;
/// Get it from [`App::line`](super::App::line). All clones are the same one.
#[derive(Clone, Default)]
pub struct Line(Rc<Inner>);
#[derive(Default)]
struct Inner {
    hears: RefCell<Option<Hears>>,
    end: RefCell<Option<Box<dyn End>>>,
}
/// The app's end of the channel.
pub(super) trait End {
    fn send(&self, message: &[u8]) -> bool;
    #[cfg(any(test, target_os = "sumi"))]
    /// Has the loop call [`Line::receive`] once there is something to read, or nobody at the other end.
    fn listen(&self) -> bool;
    #[cfg(any(test, target_os = "sumi"))]
    fn read(&mut self) -> Read;
}
#[cfg(any(test, target_os = "sumi"))]
pub(super) enum Read {
    Message(Vec<u8>),
    Nothing,
    /// The other end is gone, or somebody else spoke.
    Gone,
}
impl Line {
    /// Called on the UI thread with each message, in their order. `None` is that no more will come, as the
    /// other end is gone or there never was one, and that is also the last call.
    pub fn on_message(&self, hears: impl Fn(Option<&[u8]>) + 'static) {
        self.0.hears.replace(Some(Rc::new(hears)));
    }
    /// Whether the message is on its way. If not, there is no such channel, or no room in it now.
    pub fn send(&self, message: &[u8]) -> bool {
        let end = self.0.end.borrow();
        end.as_ref().is_some_and(|end| end.send(message))
    }
}
/// For the loop.
#[cfg(any(test, target_os = "sumi"))]
impl Line {
    /// `None` is that this program has no such channel.
    pub(super) fn takes(&self, end: Option<Box<dyn End>>) {
        let there = end.is_some();
        self.0.end.replace(end);
        match there {
            true => self.listen(),
            false => self.tell(None),
        }
    }
    /// There is something to read.
    pub(super) fn receive(&self) {
        let read = self.0.end.borrow_mut().as_mut().map(|end| end.read());
        match read {
            Some(Read::Message(message)) => {
                // First, as the app may answer at once.
                self.listen();
                self.tell(Some(&message))
            }
            Some(Read::Nothing) => self.listen(),
            Some(Read::Gone) => self.close(),
            None => {}
        }
    }
    fn listen(&self) {
        let listens = self.0.end.borrow().as_ref().is_none_or(|end| end.listen());
        if !listens {
            self.close()
        }
    }
    fn close(&self) {
        if self.0.end.take().is_some() {
            self.tell(None)
        }
    }
    fn tell(&self, message: Option<&[u8]>) {
        let hears = self.0.hears.borrow().clone();
        if let Some(hears) = hears {
            hears(message)
        }
    }
}

#[cfg(target_os = "sumi")]
mod sumi {
    use super::{End, Line, Read};
    use std::os::sumi::{
        handle::{AsRawHandle, OwnedHandle},
        startup,
    };
    use sumi_rt::{Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, Stamp};

    /// The kernel takes no longer message.
    const LONGEST: usize = 64 * 1024;
    struct Channel {
        handle: OwnedHandle,
        /// Who said the first word. Nobody else speaks here.
        sender: Option<Stamp>,
        port: Handle,
        key: u64,
    }
    impl Channel {
        fn handle(&self) -> Handle {
            Handle(self.handle.as_raw_handle())
        }
    }
    impl End for Channel {
        fn send(&self, message: &[u8]) -> bool {
            sumi_rt::channel_write(self.handle(), message, &[]).is_ok()
        }
        fn listen(&self) -> bool {
            let signals = SIG_READABLE | SIG_PEER_CLOSED;
            sumi_rt::wait_async(self.handle(), signals, self.port, self.key).is_ok()
        }
        fn read(&mut self) -> Read {
            let (mut buf, mut info) = (vec![0; LONGEST], MsgInfo::default());
            match sumi_rt::channel_read(self.handle(), &mut buf, &mut [], &mut info) {
                Ok(_) => {}
                Err(Error::ShouldWait) => return Read::Nothing,
                Err(_) => return Read::Gone,
            }
            if info.stamp.pid == 0 || *self.sender.get_or_insert(info.stamp) != info.stamp {
                return Read::Gone;
            }
            buf.truncate(info.bytes as usize);
            Read::Message(buf)
        }
    }
    impl Line {
        /// Takes the channel with this name, and listens.
        pub(in crate::runtime) fn open(&self, name: &str, port: Handle, key: u64) {
            let channel = startup::take(name).map(|handle| Channel {
                handle,
                sender: None,
                port,
                key,
            });
            self.takes(channel.map(|channel| Box::new(channel) as Box<dyn End>))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, collections::VecDeque};

    /// The other end, as the desktop has it.
    #[derive(Clone, Default)]
    struct Desktop {
        said: Rc<RefCell<VecDeque<Vec<u8>>>>,
        heard: Rc<RefCell<Vec<Vec<u8>>>>,
        gone: Rc<Cell<bool>>,
        /// The loop is to be woken.
        listens: Rc<Cell<bool>>,
        /// It cannot be.
        deaf: Rc<Cell<bool>>,
    }
    impl End for Desktop {
        fn send(&self, message: &[u8]) -> bool {
            self.heard.borrow_mut().push(message.to_vec());
            !self.gone.get()
        }
        fn listen(&self) -> bool {
            assert!(!self.listens.replace(true), "it listens twice");
            !self.deaf.get()
        }
        fn read(&mut self) -> Read {
            match self.said.borrow_mut().pop_front() {
                Some(message) => Read::Message(message),
                None if self.gone.get() => Read::Gone,
                None => Read::Nothing,
            }
        }
    }
    impl Desktop {
        fn says(&self, message: &[u8]) {
            self.said.borrow_mut().push_back(message.to_vec())
        }
        /// The loop, as long as something wakes it.
        fn wakes(&self, line: &Line) {
            while self.listens.get() && (self.gone.get() || !self.said.borrow().is_empty()) {
                self.listens.set(false);
                line.receive()
            }
        }
    }
    type Heard = Rc<RefCell<Vec<Option<Vec<u8>>>>>;
    fn hearing() -> (Line, Heard) {
        let (line, heard) = (Line::default(), Heard::default());
        let hears = heard.clone();
        line.on_message(move |message| hears.borrow_mut().push(message.map(<[u8]>::to_vec)));
        (line, heard)
    }
    fn open() -> (Line, Heard, Desktop) {
        let ((line, heard), desktop) = (hearing(), Desktop::default());
        line.takes(Some(Box::new(desktop.clone())));
        (line, heard, desktop)
    }

    #[test]
    fn each_message_comes_once_and_in_order() {
        let (line, heard, desktop) = open();
        assert!(desktop.listens.get() && heard.borrow().is_empty());
        // Woken for nothing, it goes on listening.
        desktop.listens.set(false);
        line.receive();
        for message in [b"one", b"two"] {
            desktop.says(message)
        }
        desktop.wakes(&line);
        desktop.says(b"");
        desktop.wakes(&line);
        let said = [&b"one"[..], b"two", b""].map(|m| Some(m.to_vec()));
        assert_eq!(*heard.borrow(), said);
        assert!(line.clone().send(b"three"));
        assert_eq!(*desktop.heard.borrow(), [b"three"]);
    }

    #[test]
    fn the_end_is_said_once_and_after_the_last_message() {
        let (line, heard, desktop) = open();
        desktop.says(b"last");
        desktop.gone.set(true);
        desktop.wakes(&line);
        assert_eq!(*heard.borrow(), [Some(b"last".to_vec()), None]);
        // What still wakes the loop says nothing more, and nothing goes out.
        line.receive();
        assert_eq!(heard.borrow().len(), 2);
        assert!(!line.send(b"hello") && desktop.heard.borrow().is_empty());
        // Nobody can wake it.
        let ((line, heard), desktop) = (hearing(), Desktop::default());
        desktop.deaf.set(true);
        line.takes(Some(Box::new(desktop)));
        assert_eq!(*heard.borrow(), [None]);
    }

    #[test]
    fn a_program_without_the_channel_hears_so_at_once() {
        let (line, heard) = hearing();
        assert!(!line.send(b"hello"));
        line.takes(None);
        assert_eq!(*heard.borrow(), [None]);
        // Also one that the desktop did not start, such as by its path in a shell.
        let runtime = include_str!("../runtime.rs")
            .split_whitespace()
            .collect::<String>();
        let run = &runtime[runtime.find("guest::start(title").unwrap()..];
        let line = "ifletSome((name,line))=services.7.take(){matchbroker.as_mut(){Some(b)=>b.take_line(name,line),None=>line.takes(None),}}";
        assert!(run.contains(line));
    }

    /// It can answer in the call, set another one, or let the line go.
    #[test]
    fn the_app_may_do_everything_with_it_in_the_call() {
        let (line, _, desktop) = open();
        let (its, count) = (line.clone(), Rc::new(Cell::new(0)));
        let counts = count.clone();
        line.on_message(move |message| {
            counts.set(counts.get() + 1);
            its.send(message.unwrap_or(b"end"));
            let counts = counts.clone();
            its.on_message(move |_| counts.set(counts.get() + 10));
        });
        desktop.says(b"one");
        desktop.says(b"two");
        desktop.wakes(&line);
        assert_eq!(count.get(), 11);
        assert_eq!(*desktop.heard.borrow(), [b"one"]);
    }
}
