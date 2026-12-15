//! `logind`, the login service (consoles spec §16.4, §17; plan 7d Task 4). It holds the
//! identity authority (invariant A3: only it and `privd`), a job handle with `APP`, the verify
//! connection (`/admin/accounts/verify`) and the marks connection (`/admin/display/marks`).
//!
//! - **`/admin/login`** (published as its bare path): each console hands its session connection
//!   over (`ATTACH_CONSOLE`), answered at once (ruling K19: nothing here ever waits on a
//!   console, `accountd` or `dispd`; every answer comes as a packet on the one port). Starting a
//!   session does wait on `nsd` (reading `/svc` and `/dev`, deriving the view, the programs,
//!   each with a 2 s deadline, and `std`'s spawn, with none: task 4 review M7): a hung `nsd`
//!   stops everything anyway, and a console's handover may be given up and tried again
//!   meanwhile. A new
//!   handover from a console ends whatever that console had before (its dialogue, or its
//!   session, whose terminal is gone). A console whose screen was attached again sends
//!   `RETICKET` (ruling K20): the dialogue or session of that console with the old ticket takes
//!   the new one, and its mark and user are set again (`NOT_FOUND` if there is none).
//! - **The dialogue** ([`logind::dialogue`], run by [`console`]): on the session connection it
//!   opens a job (`OPEN_JOB`), puts it in front and runs the dialogue on the job's streams, with
//!   the job's modes for the echo; Ctrl+C arrives as an event (`keys_as_events`, which a job
//!   starts with). The screen is marked `login` (invariant D8) only while it runs. Ctrl+D on an
//!   empty line ends the job's input: `logind` hangs up, and the console asks again.
//! - **A session** ([`session`]): an app of its own, made in a console slot of `logind`'s job
//!   that holds its start reserved, a fifth of what `logind` does not keep for itself
//!   ([`logind::budget`]); its probe names its app first,
//!   then the shell starts in a leaf job inside it, as the user with the session connection,
//!   the dialogue's job
//!   and a view of its own, and no log handle (invariant A4). When the shell ends, however it
//!   ends, the session's job is killed (every program in it), the console hangs up and asks
//!   for a new session: the login prompt comes back (Review Focus 2).
//! - **`/admin/sessions`** (node `sessions`, kept only by `privd`'s view): `SESSION_OF` names
//!   the session an app is ([`sumi_proto::sessions`]); `SESSIONS_OF_UID` counts a user's
//!   sessions, starting or running (phase 7.6: `privd` removes no user who has one);
//!   `END_SESSIONS_OF_UID`, which `privd` sends once it has removed a user, looks each of
//!   that uid's sessions up again (below).
//! - **A login that raced a removal** (phase 7.6 spec §5.2 step 8, ruling 76-C8 m7):
//!   `SESSIONS_OF_UID` and `privd`'s `REMOVE_USER` are not one step against a login whose
//!   `VERIFY` passed before the removal. So once a session's shell has started, `logind` looks
//!   its uid up again (`LOOKUP_UID` on `/svc/accounts`, without waiting); if `accountd`
//!   answers that there is no such account any more, the session ends as a hang-up
//!   (`session N: its account is gone`). That lookup can still be answered before the removal
//!   (review I3), so once `privd` has removed the user it sends `END_SESSIONS_OF_UID`, and
//!   every session of the uid, started or starting, is looked up again then: after the
//!   removal, so `NOT_FOUND`. A session counted after that request starts its shell later
//!   and is looked up after it too. No answer (`accountd` gone) ends nothing.
//!
//! Logs: `session 1 is app 24`, `test logged in on 2 (session 1)` and `session 1 ended`
//! (`LOG_INFO`: `LOG_OK` is the kernel's own); `login incorrect for test on 2` and `too many
//! sessions for test on 2` (`LOG_WARN`; a name with no account is `unknown user`: a password
//! typed at the name prompt is never logged, ruling T4-I1, so a refusal waits for a
//! `LOOKUP_NAME` on `/svc/accounts`, sent without waiting like the rest).
//!
//! With the bootstrap handle `probe` it is instead a session's probe (see [`session`]): it
//! writes one message on it and exits, so that `logind` learns the session's app id from the
//! message's stamp.
//!
//! Exit codes: 1 a bootstrap handle is missing; 2 no port, view or server; 3 the port failed.

#![cfg_attr(target_os = "sumi", feature(sumi_ext))]

#[cfg(target_os = "sumi")]
mod console;
#[cfg(target_os = "sumi")]
mod session;

#[cfg(target_os = "sumi")]
mod program {
    mod graphical;
    use std::collections::{BTreeMap, BTreeSet};
    use std::process::ExitCode;

    use sumi_abi::{LOG_INFO, LOG_WARN, MSG_MAX_HANDLES};
    use sumi_proto::dir::{self, OnOpen, Open};
    use sumi_proto::header::{Header, set_txid};
    use sumi_proto::sessions::{
        END_SESSIONS_OF_UID, EndSessionsOfUid, SESSION_OF, SESSIONS_OF_UID, SessionOf,
        SessionReply, SessionsCount, SessionsOfUid,
    };
    use sumi_proto::term::{ATTACH_CONSOLE, AttachConsole, RETICKET, Reticket};
    use sumi_proto::{BAD_MESSAGE, NOT_FOUND, OK, Status, UNAVAILABLE, UNSUPPORTED, kind};
    use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
    use sumi_rt::supervise::StatusName;
    use sumi_rt::{
        Error, Handle, MsgInfo, Packet, SIG_PEER_CLOSED, SIG_READABLE, WAIT_FOREVER, bootstrap,
        channel_create, channel_read, channel_write, handle_close, log_write, ns, port_create,
        port_wait, wait_async,
    };

    use logind::dialogue::Verdict;
    use sumi_accounts::Zeroizing;
    use sumi_proto::accounts::{LookupName, LookupUid, UserReply};

    use crate::console::Console;

    pub const MS: u64 = 1_000_000;
    pub const SECOND: u64 = 1_000 * MS;
    /// How long a call to `nsd` may take (deriving a view, reading a directory, the program).
    pub const NS_NS: u64 = 2 * SECOND;
    /// The verify connection's port key.
    const KEY_VERIFY: u64 = 1;
    /// The marks connection's port key.
    const KEY_MARKS: u64 = 2;
    /// The accounts query connection's port key.
    const KEY_ACCOUNTS: u64 = 3;
    /// Its lifecycle channel (shutdown spec §6.5).
    const KEY_LIFECYCLE: u64 = 9;
    /// A console's keys: its number times this, plus the kind (below 16).
    pub const KEYS_PER_CONSOLE: u64 = 16;
    const VERIFY_PATH: &str = "/admin/accounts/verify";
    const MARKS_PATH: &str = "/admin/display/marks";
    const ACCOUNTS_PATH: &str = "/svc/accounts";
    /// The node `/admin/sessions` is published as.
    const SESSIONS_NODE: &str = "sessions";

    pub fn close(handles: &[Handle]) {
        for &h in handles {
            let _ = handle_close(h);
        }
    }

    /// Encodes with `encode` (a message of at most 4 KiB).
    pub fn encode(
        encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
    ) -> Result<Vec<u8>, Status> {
        let mut buf = vec![0u8; 4096];
        let n = encode(&mut buf)?;
        buf.truncate(n);
        Ok(buf)
    }

    pub fn status_of(reply: &[u8]) -> Status {
        Header::decode(reply).map_or_else(|s| s, |h| h.status)
    }

    /// What reads one message off a channel gives.
    pub enum Read {
        Message(Vec<u8>, Vec<Handle>),
        Empty,
        Closed,
    }

    /// Reads one message from `conn` into `buf`.
    pub fn read(conn: Handle, buf: &mut [u8]) -> Read {
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        let mut info = MsgInfo::default();
        match channel_read(conn, buf, &mut handles, &mut info) {
            Ok(()) => {
                let n = (info.bytes as usize).min(buf.len());
                let h = (info.handles as usize).min(MSG_MAX_HANDLES);
                Read::Message(buf[..n].to_vec(), handles[..h].to_vec())
            }
            Err(Error::ShouldWait) => Read::Empty,
            // Gone, or a message that cannot be read (too large): either way the connection is
            // of no more use.
            Err(_) => Read::Closed,
        }
    }

    /// A connection to a path of `logind`'s view, opened when first needed, with requests sent
    /// before the open is answered (they wait in the channel until the server takes the
    /// connection), so nothing waits for it. Its answers come as packets under `key`.
    pub struct Client {
        path: &'static str,
        key: u64,
        conn: Option<Handle>,
        /// Whether the server's `OnOpen` came.
        opened: bool,
        txid: u32,
    }

    impl Client {
        const fn new(path: &'static str, key: u64) -> Client {
            Client {
                path,
                key,
                conn: None,
                opened: false,
                txid: 0,
            }
        }

        /// Sends `bytes` (a whole request), opening the connection first if there is none: its
        /// `txid`.
        fn connection(&mut self, view: Handle, port: Handle) -> Result<Handle, String> {
            let conn = match self.conn {
                Some(c) => c,
                None => {
                    let (client, server) =
                        channel_create().map_err(|e| format!("channel: {e:?}"))?;
                    let open = Open {
                        flags: 0,
                        mode: 0,
                        path: self.path,
                        on_behalf_of: None,
                    };
                    let sent = encode(|b| open.encode(b))
                        .map_err(|s| format!("open: {}", StatusName(s)))
                        .and_then(|m| {
                            channel_write(view, &m, &[server]).map_err(|e| format!("open: {e:?}"))
                        });
                    if let Err(why) = sent {
                        close(&[client, server]);
                        return Err(why);
                    }
                    if let Err(e) =
                        wait_async(client, SIG_READABLE | SIG_PEER_CLOSED, port, self.key)
                    {
                        close(&[client]);
                        return Err(format!("watch: {e:?}"));
                    }
                    self.conn = Some(client);
                    self.opened = false;
                    client
                }
            };
            Ok(conn)
        }
        fn send(&mut self, view: Handle, port: Handle, bytes: &mut [u8]) -> Result<u32, String> {
            let conn = self.connection(view, port)?;
            self.txid = self.txid.wrapping_add(1).max(1);
            let txid = self.txid;
            set_txid(bytes, txid).map_err(|s| format!("txid: {}", StatusName(s)))?;
            channel_write(conn, bytes, &[]).map_err(|e| format!("{}: {e:?}", self.path))?;
            Ok(txid)
        }

        /// Reads what came (on its packet): the replies `(txid, bytes)`, and whether the
        /// connection is gone (then every request not answered never will be). Watches it again
        /// if not.
        fn take(&mut self, port: Handle, buf: &mut [u8]) -> (Vec<(u32, Vec<u8>)>, Option<String>) {
            let Some(conn) = self.conn else {
                return (Vec::new(), None);
            };
            let mut replies = Vec::new();
            let gone = loop {
                match read(conn, buf) {
                    Read::Message(bytes, handles) => {
                        close(&handles);
                        if !self.opened {
                            self.opened = true;
                            match OnOpen::decode(&bytes) {
                                Ok(o) if o.status == OK => continue,
                                Ok(o) => break Some(format!("{}", StatusName(o.status))),
                                Err(s) => break Some(format!("{}", StatusName(s))),
                            }
                        }
                        if let Ok(h) = Header::decode(&bytes) {
                            replies.push((h.txid, bytes));
                        }
                    }
                    Read::Empty => {
                        match wait_async(conn, SIG_READABLE | SIG_PEER_CLOSED, port, self.key) {
                            Ok(()) => break None,
                            Err(e) => break Some(format!("watch: {e:?}")),
                        }
                    }
                    Read::Closed => break Some("closed".into()),
                }
            };
            if gone.is_some() {
                close(&[conn]);
                self.conn = None;
            }
            (replies, gone)
        }
    }

    /// What a connection accepted on the server is.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Access {
        /// `/admin/login`: consoles hand over and reticket.
        Login,
        /// The `sessions` node connection (from the supervisor).
        SessionsNode,
        /// `/admin/sessions`.
        Sessions,
    }

    /// `verdict` with its name `is` an account's or not.
    pub fn known(verdict: Verdict, is: bool) -> Verdict {
        match verdict {
            Verdict::Denied { .. } => Verdict::Denied { known: is },
            Verdict::Failed { why, .. } => Verdict::Failed { why, known: is },
            accepted => accepted,
        }
    }

    /// A password check sent to `accountd`.
    pub struct Check {
        /// The console's key base.
        pub id: u64,
        /// The dialogue's number for it.
        pub check: u64,
        /// The name typed (perhaps a password typed at the wrong prompt: never logged unless
        /// it is an account's, ruling T4-I1), cleared when dropped.
        pub name: Zeroizing<String>,
    }

    /// The service.
    pub struct Logind {
        pub log: Handle,
        pub port: Handle,
        /// A connection to the root of `logind`'s view.
        pub view: Handle,
        /// Its job (with `APP`): the console slots are made in it.
        pub job: Handle,
        /// The console slots (final review I1): a job each, a session's start reserved, and
        /// whether a session is in it.
        pub slots: Vec<(Handle, bool)>,
        pub authority: Handle,
        /// The system's time zone, every session's `TZ` (phase 7.6 Task 3).
        pub zone: sumi_tz::Rule,
        /// How long a password prompt waits for a line (`password_idle`, phase 7.6 Task 7).
        pub password_idle_ns: u64,
        desk: graphical::Desktop,
        verify: Client,
        marks: Client,
        accounts: Client,
        /// The checks `accountd` has not answered, by `txid`.
        pub checks: BTreeMap<u32, Check>,
        /// The refused checks whose name is being looked up (`LOOKUP_NAME`), by `txid`.
        pub lookups: BTreeMap<u32, (Check, Verdict)>,
        /// The sessions whose account is looked up again after their shell started
        /// (`LOOKUP_UID`; ruling 76-C8 m7), by `txid`: the console's id, the session's number.
        rechecks: BTreeMap<u32, (u64, u32)>,
        /// The consoles handed over, by id (each handover a new one).
        pub consoles: BTreeMap<u64, Console>,
        next_id: u64,
        /// The last session's number.
        pub sessions: u32,
        /// Each user's sessions.
        pub per_user: BTreeMap<u32, usize>,
        /// Paths of a session's view found missing (each logged once).
        pub missing: BTreeSet<&'static str>,
        access: BTreeMap<u64, Access>,
        pub buf: Vec<u8>,
    }

    impl Logind {
        pub fn say(&self, args: std::fmt::Arguments<'_>) {
            self.log_at(LOG_INFO, args);
        }

        pub fn log_at(&self, level: u8, args: std::fmt::Arguments<'_>) {
            let _ = log_write(self.log, level, &args.to_string());
        }

        /// Sends a request on the marks connection; its answer is only read (a failure logged).
        pub fn marks(&mut self, bytes: Result<Vec<u8>, Status>) {
            let sent = bytes
                .map_err(|s| format!("{}", StatusName(s)))
                .and_then(|mut b| self.marks.send(self.view, self.port, &mut b));
            if let Err(why) = sent {
                self.say(format_args!("cannot reach {MARKS_PATH}: {why}"));
            }
        }

        /// Sends a `VERIFY` request (`bytes`, which the caller clears): its `txid`.
        pub fn verify(&mut self, bytes: &mut [u8]) -> Result<u32, String> {
            self.verify.send(self.view, self.port, bytes)
        }

        /// Asks `/svc/accounts` whether the name of the refused check `check` is an account's,
        /// before its dialogue hears `verdict` (ruling T4-I1). If it cannot ask, the name is
        /// taken as no account's: the check and its verdict come back, for the caller to give.
        #[must_use]
        pub fn look_up(&mut self, check: Check, verdict: Verdict) -> Option<(Check, Verdict)> {
            // The name may be a password typed at the wrong prompt: its request is cleared
            // when dropped (task 4 re-review N1).
            let mut buf = Zeroizing::new(vec![0u8; 4096]);
            let sent = LookupName { name: &check.name }
                .encode(&mut buf)
                .map_err(|s| format!("{}", StatusName(s)))
                .and_then(|n| self.accounts.send(self.view, self.port, &mut buf[..n]));
            match sent {
                Ok(txid) => {
                    self.lookups.insert(txid, (check, verdict));
                    None
                }
                Err(_) => Some((check, known(verdict, false))),
            }
        }

        /// Looks the account of console `id`'s session `number` (user `uid`) up again, once its
        /// shell has started (ruling 76-C8 m7): [`Logind::looked_up`] ends the session if it is
        /// gone. Nothing is waited for; if it cannot be asked, the session stays.
        pub fn recheck(&mut self, id: u64, number: u32, uid: u32) -> bool {
            let mut buf = [0u8; 64];
            let sent = LookupUid { uid }
                .encode(&mut buf)
                .map_err(|s| format!("{}", StatusName(s)))
                .and_then(|n| self.accounts.send(self.view, self.port, &mut buf[..n]));
            match sent {
                Ok(txid) => {
                    self.rechecks.insert(txid, (id, number));
                    true
                }
                Err(_) => false,
            }
        }

        /// `privd` removed the user `uid` (`END_SESSIONS_OF_UID`; phase 7.6 Task 2b, review
        /// I3): each of its sessions, started or starting, is looked up again, after the
        /// removal, so one whose login raced it (counted after `privd`'s `SESSIONS_OF_UID`,
        /// its own re-check answered before the removal) ends too. `OK` once every lookup is
        /// sent; `UNAVAILABLE` if one could not be.
        fn end_sessions_of_uid(&mut self, uid: u32) -> Status {
            let sessions: Vec<(u64, u32)> = self
                .consoles
                .iter()
                .filter_map(|(&id, c)| c.session.as_ref().map(|s| (id, s)))
                .filter(|(_, s)| s.uid == uid)
                .map(|(id, s)| (id, s.number))
                .collect();
            if self.desk.uid() == Some(uid) {
                self.terminate_desktop();
            }
            let mut all = true;
            for &(id, number) in &sessions {
                all &= self.recheck(id, number, uid);
            }
            if !sessions.is_empty() {
                self.say(format_args!(
                    "uid {uid} removed: {} sessions looked up again",
                    sessions.len()
                ));
            }
            if all { OK } else { UNAVAILABLE }
        }

        /// `/svc/accounts` answered lookups (or is gone: the names are taken as no account's,
        /// and the sessions looked up again stay).
        fn looked_up(&mut self) {
            let (replies, gone) = self.accounts.take(self.port, &mut self.buf);
            for (txid, reply) in replies {
                if let Some((check, verdict)) = self.lookups.remove(&txid) {
                    let known =
                        UserReply::decode(&reply).is_ok_and(|r| r.user.name == check.name.as_str());
                    self.refused(check, verdict, known);
                } else if let Some((id, number)) = self.rechecks.remove(&txid) {
                    if id == 0 {
                        self.desktop_rechecked(number, &reply);
                        continue;
                    }
                    // Only a plain "no such account" ends it (uids are never given twice in a
                    // boot, so the uid's account cannot be someone else's).
                    if status_of(&reply) == NOT_FOUND {
                        self.account_gone(id, number);
                    }
                }
            }
            if gone.is_some() {
                for (_, (check, verdict)) in std::mem::take(&mut self.lookups) {
                    self.refused(check, verdict, false);
                }
                if self.rechecks.values().any(|(id, _)| *id == 0) {
                    self.terminate_desktop();
                }
                self.rechecks.clear();
            }
        }

        /// Console `id`'s session `number` belongs to an account removed while it logged in
        /// (ruling 76-C8 m7): it ends, as a hang-up.
        fn account_gone(&mut self, id: u64, number: u32) {
            let same = self
                .consoles
                .get(&id)
                .and_then(|c| c.session.as_ref())
                .is_some_and(|s| s.number == number);
            if same {
                self.log_at(
                    LOG_WARN,
                    format_args!("session {number}: its account is gone"),
                );
                self.end(id);
            }
        }

        /// Gives the refused check `check`'s dialogue its verdict, the name `is` known or not.
        fn refused(&mut self, check: Check, verdict: Verdict, is: bool) {
            self.verdict(check, known(verdict, is));
        }

        fn packet(&mut self, packet: &Packet) {
            match packet.key {
                graphical::KEY_VIEW => self.desktop_view(),
                graphical::KEY_END => self.end_packet(),
                graphical::KEY_BROKER => self.broker_packet(),
                graphical::KEY => self.desktop_packet(),
                graphical::PROBE => self.desktop_probe(),
                KEY_VERIFY => self.verified(),
                KEY_MARKS => {
                    let (replies, gone) = self.marks.take(self.port, &mut self.buf);
                    for (_, reply) in replies {
                        let status = status_of(&reply);
                        if status != OK {
                            self.say(format_args!("{MARKS_PATH} answered {}", StatusName(status)));
                        }
                    }
                    if let Some(why) = gone
                        && why != "closed"
                    {
                        self.say(format_args!("{MARKS_PATH}: {why}"));
                    }
                }
                KEY_ACCOUNTS => self.looked_up(),
                key => {
                    let id = key / KEYS_PER_CONSOLE;
                    let kind = key % KEYS_PER_CONSOLE;
                    self.console_packet(id, kind);
                }
            }
        }

        /// `accountd` answered (or the verify connection is gone).
        fn verified(&mut self) {
            let (replies, gone) = self.verify.take(self.port, &mut self.buf);
            for (txid, reply) in replies {
                if let Some(check) = self.checks.remove(&txid) {
                    self.check_answered(check, Ok(reply));
                }
            }
            if let Some(why) = gone {
                // Every check not answered fails (`accountd` restarted): the dialogue refuses.
                for (_, check) in std::mem::take(&mut self.checks) {
                    self.check_answered(check, Err(format!("{VERIFY_PATH}: {why}")));
                }
            }
        }

        /// A console handed its session over.
        fn attach(&mut self, attach: AttachConsole, conn: Handle) {
            let old: Vec<u64> = self
                .consoles
                .iter()
                .filter(|(_, c)| c.n == attach.console)
                .map(|(&id, _)| id)
                .collect();
            for id in old {
                self.end(id);
            }
            self.next_id += 1;
            let id = self.next_id;
            match Console::new(self, id, attach.console, attach.ticket, conn) {
                Ok(c) => {
                    self.consoles.insert(id, c);
                }
                Err(why) => self.say(format_args!("console {}: {why}", attach.console)),
            }
        }

        /// A console's screen was attached again (ruling K20).
        fn reticket(&mut self, r: Reticket) -> Status {
            let Some(id) = self
                .consoles
                .iter()
                .find(|(_, c)| c.n == r.console && c.ticket == r.old)
                .map(|(&id, _)| id)
            else {
                return NOT_FOUND;
            };
            self.marks_again(id, r.new);
            OK
        }

        fn session_of(&self, q: SessionOf) -> Result<SessionReply, Status> {
            self.consoles
                .values()
                .find_map(|c| {
                    let s = c.session.as_ref()?;
                    (s.app == Some(q.app)).then_some(SessionReply {
                        console: c.n,
                        ticket: c.ticket,
                        uid: s.uid,
                        session: s.number,
                    })
                })
                .map_or_else(|| self.desk.session_of(q.app), Ok)
        }

        /// How many sessions `uid` has, starting or running (`SESSIONS_OF_UID`).
        fn sessions_of_uid(&self, q: SessionsOfUid) -> SessionsCount {
            let count = self.per_user.get(&q.uid).copied().unwrap_or(0)
                + usize::from(self.desk.uid() == Some(q.uid));
            SessionsCount {
                count: u32::try_from(count).unwrap_or(u32::MAX),
            }
        }

        fn login_request(&mut self, header: &Header, msg: &[u8], handles: &[Handle]) -> Reply {
            match header.ordinal {
                ATTACH_CONSOLE => match AttachConsole::decode(msg) {
                    Ok(a) if handles.len() == 1 => {
                        self.attach(a, handles[0]);
                        Reply::status(header, OK)
                    }
                    Ok(_) => {
                        close(handles);
                        Reply::status(header, BAD_MESSAGE)
                    }
                    Err(s) => {
                        close(handles);
                        Reply::status(header, s)
                    }
                },
                RETICKET => {
                    close(handles);
                    match Reticket::decode(msg) {
                        Ok(r) => Reply::status(header, self.reticket(r)),
                        Err(s) => Reply::status(header, s),
                    }
                }
                _ => {
                    close(handles);
                    Reply::status(header, UNSUPPORTED)
                }
            }
        }
    }

    impl Handler for Logind {
        fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
            let node = open.flags & dir::NODE != 0;
            let access = match (open.from, open.path, node) {
                (None, "", false) => Access::Login,
                // Only its supervisor sends a `NODE` open on `outgoing`, on its own behalf.
                (None, SESSIONS_NODE, true) if open.on_behalf_of.is_none() => Access::SessionsNode,
                (None, _, _) => return Err(NOT_FOUND),
                (Some(from), path, _) => match self.access.get(&from) {
                    Some(Access::SessionsNode) if path.is_empty() => Access::Sessions,
                    Some(Access::SessionsNode) => return Err(NOT_FOUND),
                    _ => return Err(UNSUPPORTED),
                },
            };
            self.access.insert(open.conn, access);
            Ok(kind::SERVICE)
        }

        fn request(
            &mut self,
            conn: u64,
            msg: &[u8],
            _info: &MsgInfo,
            handles: &[Handle],
        ) -> Option<Reply> {
            let Ok(header) = Header::decode(msg) else {
                close(handles);
                return None;
            };
            match self.access.get(&conn).copied() {
                Some(Access::Login) => Some(self.login_request(&header, msg, handles)),
                Some(Access::Sessions) => {
                    close(handles);
                    if header.ordinal == END_SESSIONS_OF_UID {
                        let status = match EndSessionsOfUid::decode(msg) {
                            Ok(q) => self.end_sessions_of_uid(q.uid),
                            Err(s) => s,
                        };
                        return Some(Reply::status(&header, status));
                    }
                    let answer = match header.ordinal {
                        SESSION_OF => SessionOf::decode(msg)
                            .and_then(|q| self.session_of(q))
                            .and_then(|r| encode(|b| r.encode(b))),
                        SESSIONS_OF_UID => SessionsOfUid::decode(msg)
                            .map(|q| self.sessions_of_uid(q))
                            .and_then(|r| encode(|b| r.encode(b))),
                        _ => Err(UNSUPPORTED),
                    };
                    Some(match answer {
                        Ok(mut bytes) => {
                            let _ = set_txid(&mut bytes, header.txid);
                            Reply {
                                bytes,
                                handles: Vec::new(),
                            }
                        }
                        Err(s) => Reply::status(&header, s),
                    })
                }
                Some(Access::SessionsNode) | None => {
                    close(handles);
                    Some(Reply::status(&header, NOT_FOUND))
                }
            }
        }

        fn closed(&mut self, conn: u64) {
            self.access.remove(&conn);
        }
    }

    /// A session's probe: one message on `probe`, then the end.
    fn probe(peer: Handle) -> ExitCode {
        let _ = channel_write(peer, &[1], &[]);
        ExitCode::SUCCESS
    }

    pub fn main() -> ExitCode {
        let mut boot = bootstrap();
        if let Some(peer) = boot.take("probe") {
            return probe(peer);
        }
        let Some(log) = boot.take("debug_log") else {
            return ExitCode::from(1);
        };
        let say = |args: std::fmt::Arguments<'_>| {
            let _ = log_write(log, LOG_INFO, &args.to_string());
        };
        let (Some(outgoing), Some(job), Some(authority)) = (
            boot.take("outgoing"),
            boot.take("job"),
            boot.take("identity_authority"),
        ) else {
            say(format_args!("a bootstrap handle is missing"));
            return ExitCode::from(1);
        };
        let Ok(port) = port_create() else {
            say(format_args!("no port"));
            return ExitCode::from(2);
        };
        let Some(view) = ns::root() else {
            say(format_args!("no view"));
            return ExitCode::from(2);
        };
        let Ok(mut server) = Server::new(port, outgoing) else {
            say(format_args!("cannot serve /admin/login"));
            return ExitCode::from(2);
        };
        server.set_log(log);
        let mut logind = Logind {
            log,
            port,
            view,
            job,
            slots: Vec::new(),
            authority,
            zone: logind::dialogue::session_zone(sumi_config::console::read_conf(|path| {
                std::fs::read(path).map_err(|e| e.to_string())
            })),
            password_idle_ns: logind::dialogue::idle_from_args(
                std::env::args()
                    .skip(1)
                    .collect::<Vec<_>>()
                    .iter()
                    .map(String::as_str),
            ),
            desk: graphical::Desktop::new(boot.take("desktop-view"), port),
            verify: Client::new(VERIFY_PATH, KEY_VERIFY),
            marks: Client::new(MARKS_PATH, KEY_MARKS),
            accounts: Client::new(ACCOUNTS_PATH, KEY_ACCOUNTS),
            checks: BTreeMap::new(),
            lookups: BTreeMap::new(),
            rechecks: BTreeMap::new(),
            consoles: BTreeMap::new(),
            next_id: 0,
            sessions: 0,
            per_user: BTreeMap::new(),
            missing: BTreeSet::new(),
            access: BTreeMap::new(),
            buf: vec![0u8; sumi_abi::MSG_MAX_BYTES],
        };
        logind.make_slots();
        let own = sumi_rt::lifecycle::take();
        if let Some(own) = own
            && let Err(e) = sumi_rt::lifecycle::watch(own, port, KEY_LIFECYCLE)
        {
            say(format_args!("cannot watch lifecycle: {e:?}"));
        }
        loop {
            let packet = match port_wait(port, logind.desktop_deadline()) {
                Err(Error::TimedOut) => continue,
                Ok(p) => p,
                Err(e) => {
                    say(format_args!("port: {e:?}"));
                    return ExitCode::from(3);
                }
            };
            if let (KEY_LIFECYCLE, Some(own)) = (packet.key, own) {
                if sumi_rt::lifecycle::on_packet(own, port, KEY_LIFECYCLE).is_some() {
                    // A `STOP` (shutdown spec §6.5): every session's job is killed.
                    let jobs = logind::stop::sessions_to_end(
                        logind
                            .consoles
                            .iter()
                            .map(|(&id, c)| (id, c.session.as_ref().map(|s| s.job))),
                    );
                    for job in jobs {
                        let _ = sumi_rt::job_kill(job);
                    }
                    return ExitCode::SUCCESS;
                }
            } else if server.owns(packet.key) {
                server.dispatch(&packet, &mut logind);
            } else {
                logind.packet(&packet);
            }
        }
    }
}

#[cfg(target_os = "sumi")]
fn main() -> std::process::ExitCode {
    program::main()
}

/// `logind` runs only on Sumi; on the host its library is what is tested.
#[cfg(not(target_os = "sumi"))]
fn main() {
    eprintln!("logind runs on Sumi");
}
