//! The program (see the crate docs): the loop, the requests, the worker, and the start.

use std::collections::{BTreeMap, VecDeque};
use std::io::ErrorKind;
use std::path::Path;
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver, Sender};

use sumi_accounts::limit::{Gate, Submitted};
use sumi_accounts::{
    Accounts, LoadError, LoadReason, Memory, PARAMS, Record, Refused, SALT_LEN, Zeroizing,
    check_password, files, limit_key, new_password_ok,
};
use sumi_proto::accounts::{
    self, ADD_USER, AddUser, CHANGE_OWN, ChangeOwn, GROUP, GROUPS_OF, GetGroup, GroupKey,
    GroupReply, GroupsOf, GroupsReply, LOOKUP_NAME, LOOKUP_UID, LookupName, LookupUid, ME,
    REMOVE_USER, RemoveUser, SET_GROUPS, SET_PASSWORD, SetGroups, SetPassword, VERIFY, Verify,
    VerifyReply,
};
use sumi_proto::dir;
use sumi_proto::header::{Header, set_txid};
use sumi_proto::{BUSY, IO, NOT_FOUND, OK, Status, UNSUPPORTED, from_error, kind};
use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
use sumi_rt::{
    Error, Handle, MsgInfo, PACKET_USER, Packet, SIG_PEER_CLOSED, SIG_SIGNALED, WAIT_FOREVER,
    bootstrap, clock_get, debug_format, debug_write, handle_close, port_create, port_queue,
    port_wait, random_get, timer_create, timer_set, vmo_read, wait_async,
};

use crate::store::{self, SaveError};

/// Only the supervisor-supplied storage handle has this authority.
fn home_request(storage: Handle, request: &mut [u8]) -> Result<(), Status> {
    let ordinal = Header::decode(request)?.ordinal;
    let mut reply = [0; sumi_proto::HEADER_LEN];
    let info = sumi_rt::call(
        storage,
        request,
        &[],
        &mut reply,
        &mut [],
        sumi_rt::deadline_after(10_000 * MS),
    )
    .map_err(|_| IO)?;
    let h = Header::decode(&reply)?;
    if info.bytes as usize != reply.len()
        || info.handles != 0
        || h.flags != 0
        || h.ordinal != ordinal
        || h.txid == 0
        || h.txid != Header::decode(request)?.txid
    {
        return Err(IO);
    }
    if h.status == OK {
        Ok(())
    } else {
        Err(h.status)
    }
}
fn resolve(storage: Handle) -> Result<(), Status> {
    let mut msg = [0; sumi_proto::HEADER_LEN];
    Header::new(sumi_proto::homes::RECONCILE).encode(&mut msg)?;
    home_request(storage, &mut msg)
}

const MS: u64 = 1_000_000;
/// The timer's port key (below the server's keys).
const KEY_TIMER: u64 = 1;
/// The worker's port key: a check finished.
const KEY_DONE: u64 = 2;
/// The storage's port key: its start handle closed (`kurafsd` is gone; ruling R75).
const KEY_STORAGE: u64 = 3;
/// Its lifecycle channel (shutdown spec §6.5).
const KEY_LIFECYCLE: u64 = 4;
/// The worker's stack: Argon2's memory is on the heap, its own frames are small.
const WORKER_STACK: usize = 256 << 10;
/// The nodes `init` publishes (`verify:/admin/accounts/verify`, `admin:/admin/accounts/admin`).
const VERIFY_NODE: &str = "verify";
const ADMIN_NODE: &str = "admin";
/// The most bytes of the hash file read (4096 users, each well under 512 bytes).
const HASHES_MAX: u64 = 2 << 20;
/// How much of the hash file is read at once.
const CHUNK: usize = 4096;
/// The most packets taken without waiting after each one before the queued work is done.
const DRAIN: usize = 64;

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

fn denied() -> Status {
    from_error(Error::AccessDenied)
}

/// The status of a refused change (`EXISTS`, `NO_SPACE`, …: `Refused::status`, host-tested).
fn refused(r: Refused) -> Status {
    r.status()
}

/// What a connection may do (see the module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Access {
    Query,
    /// The node `verify`: only opens of `""` on it.
    VerifyNode,
    /// The node `admin`: only opens of `""` on it.
    AdminNode,
    Verify,
    /// `spent`: it was answered `OK` once.
    Admin {
        spent: bool,
    },
}

/// What a password check is for.
enum Work {
    /// `VERIFY` of `name`.
    Verify { name: String },
    /// `CHANGE_OWN` of `name` (the stamp's uid's user, `uid`).
    ChangeOwn { name: String, uid: u32 },
    /// `SET_PASSWORD` of `name`, the user of `uid` when it was asked: no check, only a new
    /// hash, stored only if `name` is still `uid`'s ([`Accounts::set_hash_for`]).
    SetPassword { name: String, uid: u32 },
}

/// A request that needs the worker, until it runs.
struct Pending {
    conn: u64,
    header: Header,
    work: Work,
    /// The password to check (empty for `SET_PASSWORD`).
    password: Zeroizing<Vec<u8>>,
    /// The new password (`CHANGE_OWN`, `SET_PASSWORD`).
    new: Option<Zeroizing<Vec<u8>>>,
}

/// The request the worker runs now.
struct Running {
    conn: u64,
    header: Header,
    work: Work,
    /// Its limiter key (`None`: not rate-limited).
    key: Option<String>,
    /// Whether it checks a password (and so logs the time).
    checks: bool,
}

/// What the worker is given: a check and, if it passes, a new hash to make.
struct Job {
    check: Option<(Option<String>, Zeroizing<Vec<u8>>)>,
    new: Option<(Zeroizing<Vec<u8>>, [u8; SALT_LEN])>,
}

/// What the worker answers.
struct Done {
    ok: bool,
    /// The new PHC string, if one was asked for and the check passed (`None` if hashing
    /// failed).
    phc: Option<String>,
    /// The check's time (Argon2 alone).
    took_ms: u64,
}

struct Accountd {
    log: Handle,
    port: Handle,
    timer: Handle,
    /// The deadline the timer is armed for, if any.
    armed: Option<u64>,
    /// Whether a wait on the timer is queued.
    watched: bool,
    accounts: Accounts,
    /// The accounts' last record ([`Accountd::changed`]): with storage, the one saved there,
    /// which a change that cannot be saved goes back to (phase 10 stage 3, decision C4).
    record: Record,
    /// Whether it has its own storage ([`store::STORAGE`]; phase 10 stage 3, decision C5).
    storage: Option<Handle>,
    /// Why it must exit, as the line to log: the loop sends the replies made, logs it and
    /// exits with 5 (its storage's server gone, ruling R75; a save that failed at or after
    /// its marker, ruling R76; the last record not loading back).
    exit: Option<String>,
    access: BTreeMap<u64, Access>,
    gate: Gate<Pending>,
    /// Checks whose turn has come, waiting for the worker (each counted as running by the
    /// limiter), with their limiter key.
    ready: VecDeque<(Option<String>, Pending)>,
    running: Option<Running>,
    jobs: Sender<Job>,
    done: Receiver<Done>,
    /// Replies made outside [`Handler::request`], for the loop to send.
    outbox: Vec<(u64, Reply)>,
}

/// The encoded reply as the answer to the request with `header` (its `txid` set), or the
/// status encoding failed with.
fn reply_with(header: &Header, encoded: Result<Vec<u8>, Status>) -> Reply {
    match encoded {
        Ok(mut bytes) => {
            let _ = set_txid(&mut bytes, header.txid);
            Reply {
                bytes,
                handles: Vec::new(),
            }
        }
        Err(status) => Reply::status(header, status),
    }
}

/// Encodes with `encode` into a buffer of `max` bytes.
fn encoded(
    max: usize,
    encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
) -> Result<Vec<u8>, Status> {
    let mut buf = vec![0u8; max];
    let n = encode(&mut buf)?;
    buf.truncate(n);
    Ok(buf)
}

fn wire_user(u: &sumi_accounts::User) -> accounts::User<'_> {
    accounts::User {
        name: &u.name,
        uid: u.uid,
        gid: u.gid,
        full_name: &u.full_name,
        home: &u.home,
        shell: &u.shell,
    }
}

/// A user reply's most bytes: header, two short strings, two paths, two ids.
const USER_REPLY_MAX: usize = sumi_proto::HEADER_LEN + 2 * 256 + 2 * (2 + 1024) + 8;
/// A group reply's most bytes: [`accounts::MEMBERS_MAX`] names.
const GROUP_REPLY_MAX: usize =
    sumi_proto::HEADER_LEN + 1 + 32 + 4 + 2 + accounts::MEMBERS_MAX * (1 + 32);

impl Accountd {
    fn say(&self, args: std::fmt::Arguments) {
        let _ = debug_format(self.log, args);
    }

    /// The accounts changed: the record is rendered again and, with storage, saved by C4's
    /// sequence and its public copies written, before the change is answered (phase 10 stage
    /// 3). A save that fails is answered `IO` (ruling R76), and the change is undone at once
    /// (the accounts are loaded again from the last record saved), so no request answered
    /// before the loop exits (a `LOOKUP_*` or `GROUPS_OF` of the same drain) sees it. Then:
    /// - before its marker (`store` left no `.new` file), it is logged and `accountd` carries
    ///   on;
    /// - at or after its marker, the disk holds the old record or the new one and only a start
    ///   knows which: `accountd` exits once the answer is sent, and `restart = always` loads
    ///   whichever it is (`store::load`), so memory and disk agree again;
    /// - its storage's server gone (ruling R75): it is logged and `accountd` exits.
    ///
    /// A copy that cannot be written is logged (the record is saved, and the copies are
    /// written again at the next start).
    fn changed(&mut self) -> Result<(), Status> {
        if self.exit.is_some() {
            // Exiting once the replies are sent: no other change is saved, or kept.
            self.undo();
            return Err(IO);
        }
        let record = self.accounts.record();
        if self.storage.is_some() {
            if let Err(e) = store::save(Path::new(store::STORAGE), &record) {
                // Every failure first: the change is not kept, not even until the exit.
                self.undo();
                match e {
                    e if e.io().kind() == ErrorKind::BrokenPipe => {
                        // Its server is gone (ruling R75).
                        self.say(format_args!("cannot save the record: {e}"));
                        self.storage_gone();
                    }
                    SaveError::AfterMarker(e) => {
                        self.exit = Some(format!(
                            "cannot save the record past its marker ({e}): exiting to start \
                             again from what the storage holds"
                        ));
                    }
                    SaveError::BeforeMarker(e) => {
                        self.say(format_args!("cannot save the record: {e}"));
                    }
                }
                return Err(IO);
            }
            self.copies(&record);
        }
        self.record = record;
        Ok(())
    }

    /// Undoes a change not saved: the accounts are loaded again from the last record.
    fn undo(&mut self) {
        match from_record(&self.record) {
            Ok(accounts) => self.accounts = accounts,
            // The last record was rendered here: it always loads back.
            Err(why) => {
                if self.exit.is_none() {
                    self.exit = Some(format!(
                        "the last record saved would not load ({why}): exiting"
                    ));
                }
            }
        }
    }

    /// Its storage's server is gone (ruling R75): it exits, to start with the volume `kurafsd`
    /// serves now.
    fn storage_gone(&mut self) {
        self.exit = Some(
            "the storage's server is gone (kurafsd restarted): exiting to start with it again"
                .to_string(),
        );
    }

    /// Writes the public copies of `record` (`/etc/passwd`, `/etc/group`), logging a failure.
    fn copies(&self, record: &Record) {
        if let Err(e) = store::write_copies(record) {
            self.say(format_args!(
                "cannot write the copies in {}: {e}",
                store::ETC
            ));
        }
    }

    fn user_reply(&self, header: &Header, user: Option<&sumi_accounts::User>) -> Reply {
        match user {
            Some(u) => reply_with(
                header,
                encoded(USER_REPLY_MAX, |b| {
                    accounts::UserReply { user: wire_user(u) }.encode(header.ordinal, b)
                }),
            ),
            None => Reply::status(header, NOT_FOUND),
        }
    }

    /// A query connection's request.
    fn query(&mut self, conn: u64, header: &Header, msg: &[u8], info: &MsgInfo) -> Option<Reply> {
        let status = match header.ordinal {
            LOOKUP_NAME => match LookupName::decode(msg) {
                Ok(m) => return Some(self.user_reply(header, self.accounts.user_by_name(m.name))),
                Err(s) => s,
            },
            LOOKUP_UID => match LookupUid::decode(msg) {
                Ok(m) => return Some(self.user_reply(header, self.accounts.user_by_uid(m.uid))),
                Err(s) => s,
            },
            ME => match accounts::Me::decode(msg) {
                Ok(_) => {
                    let user = self.accounts.user_by_uid(info.stamp.uid);
                    return Some(self.user_reply(header, user));
                }
                Err(s) => s,
            },
            GROUPS_OF => match GroupsOf::decode(msg) {
                Ok(m) => match self.accounts.groups_of(m.uid) {
                    Some(gids) => {
                        let reply = GroupsReply { gids };
                        return Some(reply_with(
                            header,
                            encoded(USER_REPLY_MAX, |b| reply.encode(b)),
                        ));
                    }
                    None => NOT_FOUND,
                },
                Err(s) => s,
            },
            GROUP => match GetGroup::decode(msg) {
                Ok(m) => {
                    let group = match m.key {
                        GroupKey::Gid(gid) => self.accounts.group_by_gid(gid),
                        GroupKey::Name(name) => self.accounts.group_by_name(name),
                    };
                    match group {
                        Some(g) => {
                            let reply = GroupReply {
                                name: &g.name,
                                gid: g.gid,
                                members: g.members.iter().map(String::as_str).collect(),
                            };
                            return Some(reply_with(
                                header,
                                encoded(GROUP_REPLY_MAX, |b| reply.encode(b)),
                            ));
                        }
                        None => NOT_FOUND,
                    }
                }
                Err(s) => s,
            },
            CHANGE_OWN => match ChangeOwn::decode(msg) {
                // One rule for a new password (task 2 review M8): not empty.
                Ok(m) if !new_password_ok(m.new) => from_error(Error::Invalid),
                Ok(m) => {
                    // The stamp's uid's user, never a name the client gives.
                    let Some(user) = self.accounts.user_by_uid(info.stamp.uid) else {
                        return Some(Reply::status(header, NOT_FOUND));
                    };
                    let pending = Pending {
                        conn,
                        header: *header,
                        work: Work::ChangeOwn {
                            name: user.name.clone(),
                            uid: user.uid,
                        },
                        password: Zeroizing::new(m.old.to_vec()),
                        new: Some(Zeroizing::new(m.new.to_vec())),
                    };
                    let key = limit_key(Some(user)).to_string();
                    return self.submit(&key, pending);
                }
                Err(s) => s,
            },
            VERIFY | ADD_USER | REMOVE_USER | SET_GROUPS | SET_PASSWORD => denied(),
            _ => UNSUPPORTED,
        };
        Some(Reply::status(header, status))
    }

    /// A verify connection's request.
    fn verify(&mut self, conn: u64, header: &Header, msg: &[u8]) -> Option<Reply> {
        if header.ordinal != VERIFY {
            return Some(Reply::status(header, UNSUPPORTED));
        }
        let m = match Verify::decode(msg) {
            Ok(m) => m,
            Err(s) => return Some(Reply::status(header, s)),
        };
        // A name with no account shares one key and checks the dummy hash.
        let key = limit_key(self.accounts.user_by_name(m.name)).to_string();
        let pending = Pending {
            conn,
            header: *header,
            work: Work::Verify {
                name: m.name.to_string(),
            },
            password: Zeroizing::new(m.password.to_vec()),
            new: None,
        };
        self.submit(&key, pending)
    }

    /// Puts a check through the rate limit: answered later, or `BUSY` now.
    fn submit(&mut self, key: &str, pending: Pending) -> Option<Reply> {
        match self.gate.submit(key, pending, clock_get()) {
            Submitted::Go(p) => {
                self.ready.push_back((Some(key.to_string()), p));
                None
            }
            Submitted::Queued => None,
            Submitted::Busy(p) => Some(Reply::status(&p.header, BUSY)),
        }
    }

    /// An admin connection's request.
    fn remove_with_home(&mut self, msg: &[u8]) -> Result<(), Status> {
        let m = sumi_proto::homes::RemoveHome::decode(msg)?;
        let user = self.accounts.user_by_name(m.name).ok_or(NOT_FOUND)?;
        if user.uid != m.uid || sumi_accounts::system_account(m.uid) {
            return Err(denied());
        }
        let storage = self.storage.ok_or(UNSUPPORTED)?;
        if self.exit.is_some() {
            return Err(IO);
        }
        // Serialize the entire operation on the account actor. If prepare
        // succeeded but its reply was lost, resolve against the old record.
        let mut req = msg.to_vec();
        let prepared = home_request(storage, &mut req);
        let result = prepared
            .and_then(|()| self.accounts.remove_user(m.name).map_err(refused))
            .and_then(|()| self.changed());
        // After-marker errors restart accountd. Recovery must finish the
        // record before deciding, never use the in-memory rollback.
        if self.exit.is_none() && resolve(storage).is_err() {
            self.exit = Some("unresolved home removal, restarting with storage".to_string());
            return Err(IO);
        }
        result
    }

    fn admin(&mut self, conn: u64, header: &Header, msg: &[u8]) -> Option<Reply> {
        if self.access.get(&conn) == Some(&Access::Admin { spent: true }) {
            return Some(Reply::status(header, denied()));
        }
        if header.ordinal == sumi_proto::homes::REMOVE_HOME {
            let result = self.remove_with_home(msg);
            if result.is_ok() {
                self.access.insert(conn, Access::Admin { spent: true });
            }
            return Some(Reply::status(header, result.err().unwrap_or(OK)));
        }
        // `Some(user)`: an added user, answered with its `UserReply`; `None`: a bare `OK`.
        let result = match header.ordinal {
            ADD_USER => AddUser::decode(msg).and_then(|m| {
                let u = m.user;
                let user = sumi_accounts::User {
                    name: u.name.to_string(),
                    uid: u.uid,
                    gid: u.gid,
                    full_name: u.full_name.to_string(),
                    home: u.home.to_string(),
                    shell: u.shell.to_string(),
                };
                self.accounts.add_user(user).map(Some).map_err(refused)
            }),
            REMOVE_USER => RemoveUser::decode(msg).and_then(|m| {
                self.accounts
                    .remove_user(m.name)
                    .map(|()| None)
                    .map_err(refused)
            }),
            SET_GROUPS => SetGroups::decode(msg).and_then(|m| {
                self.accounts
                    .set_groups(m.name, &m.groups)
                    .map(|()| None)
                    .map_err(refused)
            }),
            SET_PASSWORD => match SetPassword::decode(msg) {
                Ok(m) if self.accounts.user_by_name(m.name).is_none() => Err(NOT_FOUND),
                Ok(m) if !new_password_ok(m.new) => Err(from_error(Error::Invalid)),
                Ok(m) => {
                    // The user it is for: the hash is stored only if the name is still its.
                    let uid = self.accounts.user_by_name(m.name).map_or(0, |u| u.uid);
                    // Spent now: a second request on this connection is refused while the
                    // hash is made.
                    self.access.insert(conn, Access::Admin { spent: true });
                    let pending = Pending {
                        conn,
                        header: *header,
                        work: Work::SetPassword {
                            name: m.name.to_string(),
                            uid,
                        },
                        password: Zeroizing::new(Vec::new()),
                        new: Some(Zeroizing::new(m.new.to_vec())),
                    };
                    self.ready.push_back((None, pending));
                    return None;
                }
                Err(s) => Err(s),
            },
            _ => Err(UNSUPPORTED),
        };
        // A change that cannot be saved is undone and answered `IO`: the connection is not
        // spent.
        match result.and_then(|added| self.changed().map(|()| added)) {
            Ok(added) => {
                self.access.insert(conn, Access::Admin { spent: true });
                Some(match added {
                    Some(user) => self.user_reply(header, Some(&user)),
                    None => Reply::status(header, OK),
                })
            }
            Err(s) => Some(Reply::status(header, s)),
        }
    }

    /// Hands the worker the next ready check, if it is free.
    fn start_next(&mut self) {
        while self.running.is_none() {
            let Some((key, p)) = self.ready.pop_front() else {
                return;
            };
            let name = match &p.work {
                Work::Verify { name }
                | Work::ChangeOwn { name, .. }
                | Work::SetPassword { name, .. } => name.clone(),
            };
            let checks = !matches!(p.work, Work::SetPassword { .. });
            let check = checks.then(|| {
                let stored = self.accounts.hash_of(&name).map(str::to_string);
                (stored, p.password)
            });
            let new = match p.new {
                Some(new) => {
                    let mut salt = [0u8; SALT_LEN];
                    if let Err(e) = random_get(&mut salt) {
                        self.say(format_args!("no salt: {e:?}"));
                        self.abandon(key.as_deref());
                        self.outbox
                            .push((p.conn, Reply::status(&p.header, from_error(e))));
                        continue;
                    }
                    Some((new, salt))
                }
                None => None,
            };
            if self.jobs.send(Job { check, new }).is_err() {
                self.say(format_args!("the worker is gone"));
                self.abandon(key.as_deref());
                let status = from_error(Error::NoMemory);
                self.outbox.push((p.conn, Reply::status(&p.header, status)));
                continue;
            }
            self.running = Some(Running {
                conn: p.conn,
                header: p.header,
                work: p.work,
                key,
                checks,
            });
        }
    }

    fn abandon(&mut self, key: Option<&str>) {
        if let Some(key) = key {
            self.gate.abandon(key);
        }
    }

    /// The worker finished the running check.
    fn finish(&mut self, done: Done) {
        let Some(r) = self.running.take() else {
            return;
        };
        if let Some(key) = &r.key {
            self.gate.done(key, done.ok, clock_get());
        }
        if r.checks {
            self.say(format_args!("verify took {} ms", done.took_ms));
        }
        let header = r.header;
        let reply = match r.work {
            Work::Verify { name } => {
                let user = self.accounts.user_by_name(&name).filter(|_| done.ok);
                match user.and_then(|u| Some((u, self.accounts.groups_of(u.uid)?))) {
                    Some((u, groups)) => {
                        let reply = VerifyReply {
                            user: wire_user(u),
                            groups,
                        };
                        reply_with(&header, encoded(USER_REPLY_MAX, |b| reply.encode(b)))
                    }
                    None => Reply::status(&header, denied()),
                }
            }
            Work::ChangeOwn { name, uid } | Work::SetPassword { name, uid } => {
                let status = match (done.ok, done.phc) {
                    (false, _) => denied(),
                    (true, None) => from_error(Error::NoMemory),
                    // Only if `name` is still the user it was made for (ruling 76-T2a-cv):
                    // removed and added again meanwhile, it is someone else.
                    (true, Some(phc)) => match self.accounts.set_hash_for(&name, uid, phc) {
                        Ok(()) => match self.changed() {
                            Ok(()) => OK,
                            Err(s) => s,
                        },
                        Err(e) => refused(e),
                    },
                };
                Reply::status(&header, status)
            }
        };
        self.outbox.push((r.conn, reply));
    }

    /// Hands out the checks whose turn has come, starts the next, and arms the timer for the
    /// next delay's end.
    fn pump(&mut self) {
        for (key, p) in self.gate.due(clock_get()) {
            self.ready.push_back((Some(key), p));
        }
        self.start_next();
        let Some(at) = self.gate.next_wake() else {
            return;
        };
        if self.armed == Some(at) && self.watched {
            return;
        }
        let armed = timer_set(self.timer, at).and_then(|()| {
            if !self.watched {
                wait_async(self.timer, SIG_SIGNALED, self.port, KEY_TIMER)?;
                self.watched = true;
            }
            Ok(())
        });
        match armed {
            Ok(()) => self.armed = Some(at),
            Err(e) => self.say(format_args!("timer: {e:?}")),
        }
    }
}

impl Handler for Accountd {
    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        let node = open.flags & dir::NODE != 0;
        let access = match (open.from, open.path, node) {
            (None, "", false) => Access::Query,
            // Only its supervisor sends a `NODE` open on `outgoing`, and on its own behalf.
            (None, VERIFY_NODE, true) if open.on_behalf_of.is_none() => Access::VerifyNode,
            (None, ADMIN_NODE, true) if open.on_behalf_of.is_none() => Access::AdminNode,
            (None, _, _) => return Err(NOT_FOUND),
            // `NODE` never gets here (`Admission` refuses it on an accepted connection).
            (Some(from), path, _) => match self.access.get(&from) {
                Some(Access::VerifyNode) if path.is_empty() => Access::Verify,
                Some(Access::AdminNode) if path.is_empty() => Access::Admin { spent: false },
                Some(Access::VerifyNode | Access::AdminNode) => return Err(NOT_FOUND),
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
        info: &MsgInfo,
        handles: &[Handle],
    ) -> Option<Reply> {
        close(handles);
        let header = Header::decode(msg).ok()?;
        match self.access.get(&conn).copied() {
            Some(Access::Query) => self.query(conn, &header, msg, info),
            Some(Access::Verify) => self.verify(conn, &header, msg),
            Some(Access::Admin { .. }) => self.admin(conn, &header, msg),
            Some(Access::VerifyNode | Access::AdminNode) | None => {
                Some(Reply::status(&header, NOT_FOUND))
            }
        }
    }

    fn closed(&mut self, conn: u64) {
        self.access.remove(&conn);
        // Its waiting checks go (their passwords cleared as they drop); a running one finishes
        // and counts, and its answer is dropped.
        drop(self.gate.remove_where(|p| p.conn == conn));
        let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.ready)
            .into_iter()
            .partition(|(_, p)| p.conn == conn);
        self.ready = kept.into();
        for (key, _) in gone {
            self.abandon(key.as_deref());
        }
    }
}

/// The worker: runs each job, sends its result, and wakes the loop.
fn worker(jobs: Receiver<Job>, done: Sender<Done>, port: Handle, mut memory: Memory) {
    for job in jobs {
        let start = clock_get();
        let ok = match &job.check {
            Some((stored, password)) => check_password(stored.as_deref(), password, |phc, pw| {
                memory.verify(phc, pw)
            }),
            None => true,
        };
        let took_ms = clock_get().saturating_sub(start) / MS;
        let phc = match (&job.new, ok) {
            (Some((new, salt)), true) => memory.hash(new, salt).ok(),
            _ => None,
        };
        // The passwords are cleared here.
        drop(job);
        if done.send(Done { ok, phc, took_ms }).is_err() {
            return;
        }
        let packet = Packet {
            key: KEY_DONE,
            kind: PACKET_USER,
            reserved: 0,
            data: [0; 4],
        };
        // A full port (or one the job cannot pay for) is tried again until it takes the
        // packet (task 2 review M2: a result left in the channel unannounced would hold its
        // name's next checks, and a login, until something else woke the loop); the loop also
        // takes finished checks whenever it wakes.
        let mut wait_ms = 10;
        while port_queue(port, &packet).is_err() {
            std::thread::sleep(std::time::Duration::from_millis(wait_ms));
            wait_ms = (wait_ms * 2).min(500);
        }
    }
}

/// One packet: the server's, the timer's, or the worker's (whose results the loop takes).
/// Whether `packet` is the lifecycle channel's and carries a `STOP` (shutdown spec §6.5; else it
/// is watched again).
fn stop_asked(own: Option<Handle>, port: Handle, packet: &Packet) -> bool {
    match own {
        Some(own) if packet.key == KEY_LIFECYCLE => {
            sumi_rt::lifecycle::on_packet(own, port, KEY_LIFECYCLE).is_some()
        }
        _ => false,
    }
}

fn handle(a: &mut Accountd, server: &mut Server, packet: &Packet) {
    match packet.key {
        KEY_TIMER => {
            a.watched = false;
            a.armed = None;
        }
        KEY_STORAGE => a.storage_gone(),
        // A `STOP` was dealt with by the loop; anything else on it is dropped there too.
        KEY_LIFECYCLE => {}
        key if server.owns(key) => server.dispatch(packet, a),
        _ => {}
    }
}

/// The hash file's text from its memory object: read in chunks until a read fails (past its
/// end), trailing zeros (the page's rest) cut. Every buffer that held hash bytes is cleared
/// when it goes (task 2 review M6): the chunk, and each smaller text the growing one leaves.
fn read_private(vmo: Handle) -> Result<Zeroizing<String>, String> {
    let mut text = Zeroizing::new(Vec::new());
    let mut chunk = Zeroizing::new(vec![0u8; CHUNK]);
    let mut at = 0u64;
    while at < HASHES_MAX && vmo_read(vmo, at, &mut chunk).is_ok() {
        if text.capacity() - text.len() < CHUNK {
            let mut bigger = Zeroizing::new(Vec::with_capacity((text.len() * 2).max(4 * CHUNK)));
            bigger.extend_from_slice(&text);
            text = bigger;
        }
        text.extend_from_slice(&chunk);
        at += CHUNK as u64;
    }
    let end = text.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    text.truncate(end);
    let bytes = std::mem::take(&mut *text);
    String::from_utf8(bytes).map(Zeroizing::new).map_err(|e| {
        drop(Zeroizing::new(e.into_bytes()));
        "the hash file is not UTF-8".to_string()
    })
}

/// The line of a file that would not load (never the line's text).
fn load_error(e: LoadError) -> String {
    let whose = match e.reason {
        LoadReason::TooManyGroups { uid } => format!(" (uid {uid})"),
        LoadReason::BadLine => String::new(),
    };
    format!("bad {} line {}: {}{whose}", e.file, e.line.line, e.line.why)
}

/// `/boot`'s accounts: `/boot/etc/passwd`, `/boot/etc/group` and the hash file `hashes`.
fn load_boot(hashes: Handle) -> Result<Accounts, String> {
    let read = |path: &str| {
        std::fs::read_to_string(path).map_err(|e| format!("cannot read {path}: {:?}", e.kind()))
    };
    let passwd = read("/boot/etc/passwd")?;
    let group = read("/boot/etc/group")?;
    let hashes = read_private(hashes)?;
    Accounts::load(&passwd, &group, &hashes).map_err(load_error)
}

/// The accounts of a stored record, its retired numbers too (phase 10 stage 3, decision C5).
fn from_record(record: &Record) -> Result<Accounts, String> {
    let retired =
        files::parse_retired(&record.retired).map_err(|line| format!("bad retired line {line}"))?;
    let accounts = Accounts::load(&record.passwd, &record.group, &record.hashes);
    Ok(accounts.map_err(load_error)?.with_retired(retired))
}

/// Why the start failed: the exit code and the line to log.
type StartFailed = (u8, String);

/// The accounts at start and where they came from (decision C5; the start line's words): the
/// storage's record, or `/boot`'s, then saved there, or `/boot`'s alone without storage.
fn load(storage: bool, hashes: Handle) -> Result<(Accounts, &'static str), StartFailed> {
    let bad = |why: String| (2, why);
    let failed = |what: &str, e: std::io::Error| {
        let why = format!("cannot {what} the record in {}: {e}", store::STORAGE);
        (5, why)
    };
    if !storage {
        let accounts = load_boot(hashes).map_err(bad)?;
        return Ok((accounts, "from /boot, no storage"));
    }
    let dir = Path::new(store::STORAGE);
    if let Some(record) = store::load(dir).map_err(|e| failed("read", e))? {
        return Ok((from_record(&record).map_err(bad)?, "from storage"));
    }
    let accounts = load_boot(hashes).map_err(bad)?;
    store::save(dir, &accounts.record()).map_err(|e| {
        let why = format!("cannot save the record in {}: {e}", store::STORAGE);
        (5, why)
    })?;
    Ok((accounts, "from /boot, written to storage"))
}

pub fn main() -> ExitCode {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return ExitCode::from(1);
    };
    let (Some(outgoing), Some(hashes)) = (boot.take("outgoing"), boot.take("private:hashes"))
    else {
        let _ = debug_write(log, "a bootstrap handle is missing");
        return ExitCode::from(1);
    };
    // Its own volume (phase 10 stage 3): kept open, and watched, while it runs.
    let storage = boot.take("storage");
    let (accounts, from) = match load(storage.is_some(), hashes) {
        Ok(loaded) => loaded,
        Err((code, why)) => {
            let _ = debug_format(log, format_args!("{why}"));
            return ExitCode::from(code);
        }
    };
    close(&[hashes]);
    if let Some(h) = storage
        && resolve(h).is_err()
    {
        let _ = debug_write(log, "cannot reconcile pending homes");
        return ExitCode::from(5);
    }
    let _ = debug_format(
        log,
        format_args!(
            "{} users, {} groups ({from})",
            accounts.users().len(),
            accounts.groups().len()
        ),
    );
    let (Ok(port), Ok(timer)) = (port_create(), timer_create()) else {
        let _ = debug_write(log, "no port or timer");
        return ExitCode::from(3);
    };
    // A `STOP` on its `lifecycle` (shutdown spec §6.5): it exits 0 at once; every change was
    // saved before it was answered.
    let own = sumi_rt::lifecycle::take();
    if let Some(own) = own
        && let Err(e) = sumi_rt::lifecycle::watch(own, port, KEY_LIFECYCLE)
    {
        let _ = debug_format(log, format_args!("cannot watch lifecycle: {e:?}"));
    }
    // Its storage's server gone (ruling R75): the packet ends it.
    if let Some(storage) = storage
        && let Err(e) = wait_async(storage, SIG_PEER_CLOSED, port, KEY_STORAGE)
    {
        let _ = debug_format(log, format_args!("cannot watch the storage: {e:?}"));
        return ExitCode::from(3);
    }
    // Argon2's working memory, once (review I1): a check never allocates it.
    let Some(memory) = Memory::new(PARAMS.m_kib) else {
        let _ = debug_format(
            log,
            format_args!("no memory for Argon2 ({} KiB)", PARAMS.m_kib),
        );
        return ExitCode::from(3);
    };
    let (jobs_tx, jobs_rx) = mpsc::channel::<Job>();
    let (done_tx, done_rx) = mpsc::channel::<Done>();
    let spawned = std::thread::Builder::new()
        .name("argon2".into())
        .stack_size(WORKER_STACK)
        .spawn(move || worker(jobs_rx, done_tx, port, memory));
    if spawned.is_err() {
        let _ = debug_write(log, "no worker");
        return ExitCode::from(3);
    }
    let Ok(mut server) = Server::new(port, outgoing) else {
        let _ = debug_write(log, "cannot serve /svc/accounts");
        return ExitCode::from(3);
    };
    server.set_log(log);
    let record = accounts.record();
    // The public copies (phase 10 stage 3, decision C4): written at every start.
    if storage.is_some()
        && let Err(e) = store::write_copies(&record)
    {
        let _ = debug_format(
            log,
            format_args!("cannot write the copies in {}: {e}", store::ETC),
        );
    }
    let mut a = Accountd {
        log,
        port,
        timer,
        armed: None,
        watched: false,
        accounts,
        record,
        storage,
        exit: None,
        access: BTreeMap::new(),
        gate: Gate::new(),
        ready: VecDeque::new(),
        running: None,
        jobs: jobs_tx,
        done: done_rx,
        outbox: Vec::new(),
    };
    loop {
        let packet = match port_wait(port, WAIT_FOREVER) {
            Ok(p) => p,
            Err(e) => {
                let _ = debug_format(log, format_args!("port failed: {e:?}"));
                return ExitCode::from(4);
            }
        };
        if stop_asked(own, port, &packet) {
            return ExitCode::SUCCESS;
        }
        handle(&mut a, &mut server, &packet);
        for _ in 0..DRAIN {
            match port_wait(port, 0) {
                Ok(p) if stop_asked(own, port, &p) => return ExitCode::SUCCESS,
                Ok(p) => handle(&mut a, &mut server, &p),
                Err(_) => break,
            }
        }
        while let Ok(done) = a.done.try_recv() {
            a.finish(done);
        }
        a.pump();
        for (conn, reply) in std::mem::take(&mut a.outbox) {
            server.send_reply(conn, reply, &mut a);
        }
        if let Some(why) = a.exit.take() {
            a.say(format_args!("{why}"));
            return ExitCode::from(5);
        }
    }
}
