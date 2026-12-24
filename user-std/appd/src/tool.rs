//! `open`, `tell` and `security`: who they are and what each may ask. All of
//! it is decided here, on the Mac too. The guest's half is in
//! `driver/desktop/tools.rs`.
//!
//! The shell only offers a process. That process gets a connection because of
//! the kernel's stamp on its messages and the code that it runs. No name or
//! number that it sends counts.
use crate::Owner;
use std::collections::BTreeMap;
use sumi_exchange::open::Request;
use sumi_proto::{
    Header,
    app::{
        Instance, Intent,
        action::{ACTION, Body, Message},
        control::{OPEN, Open},
        permissions::{INSPECT, Query},
        tool::Offer,
    },
};

/// Live connections per shell.
pub const LIMIT: usize = 8;

/// The port keys of the connections, between those of the shells and those of
/// the console listeners. Each connection has two: an even one for the end of
/// its process, and the next for its channel.
pub const KEYS: std::ops::Range<u64> = 5 << 59..3 << 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Open,
    Tell,
    Security,
}
/// What a request is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Open,
    Running,
    Describe,
    Send,
    Activate,
    Quit,
    Rights,
}

impl Tool {
    /// By the kernel's tag of the code. It names only files of the sealed system.
    pub fn of(image_tag: u64) -> Option<Self> {
        match sumi_abi::system_image(image_tag)? {
            "open" => Some(Self::Open),
            "tell" => Some(Self::Tell),
            "security" => Some(Self::Security),
            _ => None,
        }
    }
    pub fn may(self, kind: Kind) -> bool {
        self == match kind {
            Kind::Open => Self::Open,
            Kind::Running | Kind::Describe | Kind::Send | Kind::Activate | Kind::Quit => Self::Tell,
            Kind::Rights => Self::Security,
        }
    }
}

/// The program on a connection that `shell` offered for its process `offered`,
/// if `sender` is that process and runs the system's own copy of one of the three.
pub fn accept(shell: Owner, offered: u64, sender: Owner, image_tag: u64) -> Option<Tool> {
    let child = Owner {
        pid: offered,
        ..shell
    };
    if offered == 0 || offered == shell.pid || sender != child {
        return None;
    }
    Tool::of(image_tag)
}

/// The process that `packet` offers, on the channel of a shell. None for
/// everything else, and then that channel must close: the shell itself asks for
/// nothing.
pub fn offered(packet: &[u8], handles: usize) -> Option<u64> {
    Offer::decode(packet, handles).ok().map(|o| o.0)
}

/// What `packet` asks for, on the connection of a program. None for a broken
/// message, and for everything that only the launcher, an app or a shell sends.
pub fn kind(packet: &[u8], handles: usize) -> Option<Kind> {
    if packet.starts_with(Request::PREFIX) {
        return Request::decode(packet, handles).ok().map(|_| Kind::Open);
    }
    match Header::decode(packet).ok()?.ordinal {
        OPEN => match Open::decode(packet, handles).ok()?.intent {
            Intent::Reopen => Some(Kind::Activate),
            Intent::Quit => Some(Kind::Quit),
            _ => None,
        },
        ACTION if handles == 0 => match Message::decode(packet, 0).ok()?.body {
            Body::List(_) => Some(Kind::Running),
            Body::Describe(_) => Some(Kind::Describe),
            Body::Send { .. } => Some(Kind::Send),
            _ => None,
        },
        INSPECT if handles == 0 => Query::decode(packet).ok().map(|_| Kind::Rights),
        _ => None,
    }
}

/// The keys of the next connection, given those of the last one. They are never
/// used twice, so a late notification cannot reach another connection.
pub fn next_key(last: Option<u64>) -> Option<u64> {
    let key = last.map_or(Some(KEYS.start), |k| k.checked_add(2))?;
    KEYS.contains(&key).then_some(key)
}

/// One offered process. `P` is the guest's part: its channel and process handle.
pub struct Connection<P> {
    /// The terminal whose shell made the offer.
    pub terminal: Instance,
    shell: Owner,
    offered: u64,
    accepted: bool,
    pub program: P,
}
impl<P> Connection<P> {
    /// Whether to act on `packet`. If not, the connection must close. Every
    /// message is checked, so a program that passes its channel on gives nothing.
    pub fn permits(
        &mut self,
        sender: Owner,
        image_tag: u64,
        packet: &[u8],
        handles: usize,
    ) -> bool {
        let ok = accept(self.shell, self.offered, sender, image_tag)
            .is_some_and(|tool| kind(packet, handles).is_some_and(|k| tool.may(k)));
        self.accepted |= ok;
        ok
    }
    /// Whether it outlives a locked screen. Like a shell's channel, it must have
    /// no message waiting. A program that never got as far as a permitted
    /// request has to be started again.
    pub fn survives_unlock(&self, queued: bool) -> bool {
        self.accepted && !queued
    }
}

/// The live connections of all shells, by their even port key.
pub struct Connections<P> {
    last: Option<u64>,
    live: BTreeMap<u64, Connection<P>>,
}
impl<P> Default for Connections<P> {
    fn default() -> Self {
        Self {
            last: None,
            live: BTreeMap::new(),
        }
    }
}
impl<P> Connections<P> {
    /// Whether the shell in `terminal` may have one more.
    pub fn room(&self, terminal: Instance) -> bool {
        self.live
            .values()
            .filter(|c| c.terminal == terminal)
            .count()
            < LIMIT
    }
    /// Its key, or none if it cannot be added.
    pub fn add(
        &mut self,
        terminal: Instance,
        shell: Owner,
        offered: u64,
        program: P,
    ) -> Option<u64> {
        if offered == 0 || offered == shell.pid || !self.room(terminal) {
            return None;
        }
        let key = next_key(self.last)?;
        self.last = Some(key);
        self.live.insert(
            key,
            Connection {
                terminal,
                shell,
                offered,
                accepted: false,
                program,
            },
        );
        Some(key)
    }
    /// Takes one out by either of its keys. `put` returns it, by the even one.
    pub fn take(&mut self, key: u64) -> Option<Connection<P>> {
        self.live.remove(&(key & !1))
    }
    pub fn put(&mut self, key: u64, c: Connection<P>) {
        self.live.insert(key & !1, c);
    }
    pub fn programs(&self) -> impl Iterator<Item = &P> {
        self.live.values().map(|c| &c.program)
    }
    pub fn retain(&mut self, mut keep: impl FnMut(u64, &mut Connection<P>) -> bool) {
        self.live.retain(|k, c| keep(*k, c));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_exchange::{
        open::{App, Keep, Request},
        program::Message as Program,
    };
    use sumi_proto::app::{
        Instance,
        action::{Call, Caller, MAX, Value},
        permissions::{Identity, Operation, Place},
        tool::BUSY,
    };

    fn tag(name: &str) -> u64 {
        let i = sumi_abi::SYSTEM_IMAGES.iter().position(|n| *n == name);
        i.unwrap() as u64 + 1
    }

    #[test]
    fn each_program_can_do_only_its_own_job() {
        use Kind::*;
        let may =
            |t: Tool| [Open, Running, Describe, Send, Activate, Quit, Rights].map(|k| t.may(k));
        assert_eq!(
            may(Tool::Open),
            [true, false, false, false, false, false, false]
        );
        assert_eq!(
            may(Tool::Tell),
            [false, true, true, true, true, true, false]
        );
        assert_eq!(
            may(Tool::Security),
            [false, false, false, false, false, false, true]
        );
    }

    #[test]
    fn only_the_offered_system_program_is_accepted() {
        let shell = Owner {
            app: 23,
            pid: 7,
            uid: 1000,
        };
        let tool = Owner { pid: 9, ..shell };
        let open = tag("open");
        assert_eq!(accept(shell, 9, tool, open), Some(Tool::Open));
        assert_eq!(accept(shell, 9, tool, tag("tell")), Some(Tool::Tell));
        assert_eq!(
            accept(shell, 9, tool, tag("security")),
            Some(Tool::Security)
        );
        for (pid, who, tag) in [
            (9, Owner { pid: 10, ..tool }, open),
            (9, Owner { uid: 1, ..tool }, open),
            (9, Owner { app: 24, ..tool }, open),
            (7, shell, open),
            (0, Owner { pid: 0, ..tool }, open),
            (9, tool, 0),
            (9, tool, u64::MAX),
            (9, tool, tag("sudo")),
        ] {
            assert_eq!(accept(shell, pid, who, tag), None);
        }
    }

    #[test]
    fn no_other_system_program_is_one_of_the_three() {
        for (i, name) in sumi_abi::SYSTEM_IMAGES.iter().enumerate() {
            let expected = match *name {
                "open" => Some(Tool::Open),
                "tell" => Some(Tool::Tell),
                "security" => Some(Tool::Security),
                _ => None,
            };
            assert_eq!(Tool::of(i as u64 + 1), expected, "{name}");
        }
        assert_eq!(Tool::of(sumi_abi::SYSTEM_IMAGES.len() as u64 + 1), None);
    }

    fn open(intent: Intent) -> Vec<u8> {
        let mut b = vec![0; MAX];
        let q = Open {
            serial: 1,
            target: 0,
            directory: "Edit.app",
            intent,
        };
        let n = q.encode(&mut b).unwrap();
        b[..n].to_vec()
    }
    /// The two requests of `open`, each with its number of handles.
    fn opens() -> [(Vec<u8>, usize); 2] {
        let app = App {
            origin: None,
            directory: "Edit.app",
        };
        let file = Request::File {
            serial: 1,
            name: "notes.txt",
            app: Some(app),
            mime: Some("text/plain"),
            keep: Keep::Always,
        };
        [file, Request::Start { serial: 1, app }].map(|q| (q.encode().unwrap(), q.handles()))
    }
    fn action(body: Body) -> Vec<u8> {
        // Only these name no instance.
        let target = match body {
            Body::List(_) | Body::Send { .. } => Instance {
                session: 0,
                serial: 0,
            },
            _ => Instance {
                session: 3,
                serial: 4,
            },
        };
        let serial = if matches!(body, Body::Register(_)) {
            0
        } else {
            2
        };
        let mut b = vec![0; MAX];
        let n = Message {
            serial,
            target,
            body,
        }
        .encode(&mut b)
        .unwrap();
        b[..n].to_vec()
    }
    fn call() -> Call {
        Call {
            name: "zoom".into(),
            arguments: vec![Value::Integer(2)],
        }
    }
    fn rights(op: Operation) -> Vec<u8> {
        let mut b = vec![0; MAX];
        let n = Query { serial: 1, op }.encode(&mut b).unwrap();
        b[..n].to_vec()
    }

    #[test]
    fn every_request_has_one_purpose() {
        let id = Identity {
            installation: [1; 32],
            code: [2; 32],
        };
        let last = Place {
            home: true,
            directory: "Edit.app",
        };
        let [(file, one), (start, none)] = opens();
        for (packet, handles, expected) in [
            (file, one, Kind::Open),
            (start, none, Kind::Open),
            (open(Intent::Reopen), 0, Kind::Activate),
            (open(Intent::Quit), 0, Kind::Quit),
            (action(Body::List(0)), 0, Kind::Running),
            (action(Body::Describe(0)), 0, Kind::Describe),
            (
                action(Body::Send {
                    directory: "Edit.app".into(),
                    call: call(),
                }),
                0,
                Kind::Send,
            ),
            (rights(Operation::List(None)), 0, Kind::Rights),
            (rights(Operation::List(Some(last))), 0, Kind::Rights),
            (rights(Operation::Reset(id, 1)), 0, Kind::Rights),
        ] {
            assert_eq!(kind(&packet, handles), Some(expected));
            // A handle too many or too few, and a message cut short, ask for nothing.
            assert_eq!(kind(&packet, 1 - handles), None, "{expected:?}");
            for n in 0..packet.len() {
                assert_eq!(kind(&packet[..n], handles), None, "{expected:?} cut at {n}");
            }
        }
    }

    /// The launcher's requests, an app's messages and an offer of another process.
    #[test]
    fn what_others_send_is_no_request() {
        for (packet, handles) in [
            (Offer(9).encode().to_vec(), 2),
            (BUSY.to_vec(), 0),
            (Program::Scan(1).encode().unwrap(), 0),
            (Program::Open(1, 5).encode().unwrap(), 0),
            (open(Intent::Launch), 0),
            (open(Intent::Login), 0),
            (
                action(Body::Invoke {
                    caller: Caller::User,
                    call: call(),
                }),
                0,
            ),
            (action(Body::Register(vec![])), 0),
            (action(Body::Result(Value::Unit)), 0),
            (vec![], 0),
        ] {
            assert_eq!(kind(&packet, handles), None, "{packet:?}");
        }
    }

    /// Everything else closes the shell's channel, so a process that got hold of
    /// it cannot act on an app with it.
    #[test]
    fn the_shell_can_only_offer_a_process() {
        assert_eq!(offered(&Offer(9).encode(), 2), Some(9));
        for handles in [0, 1, 3] {
            assert_eq!(offered(&Offer(9).encode(), handles), None);
        }
        assert_eq!(offered(&Offer(9).encode()[..11], 2), None);
        let mut longer = Offer(9).encode().to_vec();
        longer.push(0);
        assert_eq!(offered(&longer, 2), None);
        let [(file, one), (start, none)] = opens();
        for (packet, handles) in [
            (file, one),
            (start, none),
            (BUSY.to_vec(), 0),
            (Program::Scan(1).encode().unwrap(), 0),
            (Program::Open(1, 5).encode().unwrap(), 0),
            (open(Intent::Launch), 0),
            (open(Intent::Reopen), 0),
            (open(Intent::Quit), 0),
            (action(Body::List(0)), 0),
            (action(Body::Describe(0)), 0),
            (
                action(Body::Send {
                    directory: "Edit.app".into(),
                    call: call(),
                }),
                0,
            ),
            (rights(Operation::List(None)), 0),
            (vec![], 0),
            (vec![], 2),
        ] {
            assert_eq!(offered(&packet, handles), None, "{packet:?}");
            assert_eq!(offered(&packet, 2), None, "{packet:?} with two handles");
        }
    }

    #[test]
    fn keys_stay_in_their_range_and_never_repeat() {
        let first = next_key(None).unwrap();
        assert_eq!(first, KEYS.start);
        let second = next_key(Some(first)).unwrap();
        assert!(second > first + 1);
        for key in [first, second] {
            assert_eq!(key & 1, 0);
            assert!(KEYS.contains(&key) && KEYS.contains(&(key + 1)));
        }
        let last = KEYS.end - 2;
        assert_eq!(next_key(Some(last - 2)), Some(last));
        assert_eq!(next_key(Some(last)), None);
    }

    const SHELL: Owner = Owner {
        app: 23,
        pid: 7,
        uid: 1000,
    };
    fn terminal(serial: u64) -> Instance {
        Instance { session: 3, serial }
    }

    #[test]
    fn a_ninth_connection_waits_for_one_to_end() {
        let mut all = Connections::default();
        let keys = (0..LIMIT as u64)
            .map(|n| all.add(terminal(1), SHELL, 100 + n, n).unwrap())
            .collect::<Vec<_>>();
        assert!(!all.room(terminal(1)));
        assert_eq!(all.add(terminal(1), SHELL, 200, 0), None);
        // Another window has its own eight.
        assert!(all.room(terminal(2)));
        assert!(all.add(terminal(2), SHELL, 201, 0).is_some());
        // Its channel's key finds it as well as its process's.
        assert_eq!(all.take(keys[3] + 1).unwrap().program, 3);
        assert!(all.take(keys[3]).is_none());
        assert!(all.room(terminal(1)));
        let again = all.add(terminal(1), SHELL, 202, 0).unwrap();
        assert!(!keys.contains(&again), "a key was used twice");
    }

    #[test]
    fn a_shell_cannot_offer_itself_or_nothing() {
        let mut all = Connections::default();
        assert_eq!(all.add(terminal(1), SHELL, SHELL.pid, ()), None);
        assert_eq!(all.add(terminal(1), SHELL, 0, ()), None);
        assert!(all.add(terminal(1), SHELL, 9, ()).is_some());
    }

    #[test]
    fn every_message_is_checked_again() {
        let mut all = Connections::default();
        let key = all.add(terminal(1), SHELL, 9, ()).unwrap();
        let mut c = all.take(key).unwrap();
        let tell = Owner { pid: 9, ..SHELL };
        let list = action(Body::List(0));
        assert!(c.permits(tell, tag("tell"), &list, 0));
        assert!(c.permits(tell, tag("tell"), &list, 0));
        // A process that got the channel from it, and a process that is gone
        // (it has no tag) or is another program.
        assert!(!c.permits(Owner { pid: 10, ..tell }, tag("tell"), &list, 0));
        for image in [0, tag("open"), tag("security"), tag("ps")] {
            assert!(!c.permits(tell, image, &list, 0));
        }
        // What another of the three may ask, and what nobody may.
        for (packet, handles) in opens() {
            for name in ["tell", "security"] {
                assert!(!c.permits(tell, tag(name), &packet, handles));
            }
            assert!(c.permits(tell, tag("open"), &packet, handles));
        }
        assert!(!c.permits(tell, tag("tell"), &rights(Operation::List(None)), 0));
        assert!(!c.permits(tell, tag("tell"), &Offer(11).encode(), 2));
        assert!(!c.permits(tell, tag("tell"), b"", 0));
    }

    #[test]
    fn only_a_known_program_with_nothing_queued_outlives_the_lock() {
        let mut all = Connections::default();
        let key = all.add(terminal(1), SHELL, 9, ()).unwrap();
        let mut c = all.take(key).unwrap();
        let list = action(Body::List(0));
        let tell = Owner { pid: 9, ..SHELL };
        assert!(!c.survives_unlock(false));
        assert!(!c.permits(tell, 0, &list, 0));
        assert!(!c.survives_unlock(false));
        assert!(c.permits(tell, tag("tell"), &list, 0));
        assert!(c.survives_unlock(false));
        assert!(!c.survives_unlock(true));
    }
}
