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
    self, ADD_USER, AddUser, CHANGE_OWN, CREATE_FIRST_ADMIN, ChangeOwn, CreateFirstAdmin, GROUP,
    GROUPS_OF, GetGroup, GroupKey, GroupReply, GroupsOf, GroupsReply, LOOKUP_NAME, LOOKUP_UID,
    LookupName, LookupUid, ME, REMOVE_USER, RemoveUser, SET_GROUPS, SET_PASSWORD, SETUP_STATE,
    SetGroups, SetPassword, SetupReply, VERIFY, Verify, VerifyReply,
};
use sumi_proto::dir;
use sumi_proto::header::{HEADER_LEN, Header, set_txid};
use sumi_proto::homes::{INSTALL_STATE, InstallState, PROVISION};
use sumi_proto::{
    BUSY, EXISTS, IO, NOT_FOUND, OK, Status, UNAVAILABLE, UNSUPPORTED, from_error, kind,
};
use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Error, Handle, MsgInfo, PACKET_USER, Packet, SIG_PEER_CLOSED, SIG_SIGNALED, WAIT_FOREVER,
    bootstrap, clock_get, debug_format, debug_write, handle_close, port_create, port_queue,
    port_wait, random_get, timer_create, timer_set, wait_async,
};

use crate::setup::{self, Created, Installation, Mode, Refusal, SaveFailed, Setup, Start};
use crate::store::{self, SaveError};

/// Sends `request` on its storage connection (only the supervisor-supplied storage handle has
/// this authority) and waits up to `timeout_ms` for the reply into `reply`: the reply's length
/// when it answers `OK` for this request, its status otherwise, `IO` for no answer or one that
/// is not this request's.
fn storage_call(
    storage: Handle,
    request: &mut [u8],
    reply: &mut [u8],
    timeout_ms: u64,
) -> Result<usize, Status> {
    let ordinal = Header::decode(request)?.ordinal;
    let info = sumi_rt::call(
        storage,
        request,
        &[],
        reply,
        &mut [],
        sumi_rt::deadline_after(timeout_ms * MS),
    )
    .map_err(|_| IO)?;
    let n = info.bytes as usize;
    let h = Header::decode(reply.get(..n).ok_or(IO)?)?;
    if info.handles != 0
        || h.flags != 0
        || h.ordinal != ordinal
        || h.txid == 0
        || h.txid != Header::decode(request)?.txid
    {
        return Err(IO);
    }
    if h.status == OK { Ok(n) } else { Err(h.status) }
}

/// A homes request answered by a bare status.
fn home_request(storage: Handle, request: &mut [u8], timeout_ms: u64) -> Result<(), Status> {
    let mut reply = [0; HEADER_LEN];
    match storage_call(storage, request, &mut reply, timeout_ms)? {
        HEADER_LEN => Ok(()),
        _ => Err(IO),
    }
}

/// A homes request with no body, answered by a bare status.
fn bare(storage: Handle, ordinal: u32, timeout_ms: u64) -> Result<(), Status> {
    let mut msg = [0; HEADER_LEN];
    Header::new(ordinal).encode(&mut msg)?;
    home_request(storage, &mut msg, timeout_ms)
}

fn resolve(storage: Handle) -> Result<(), Status> {
    bare(storage, sumi_proto::homes::RECONCILE, STORAGE_MS)
}

/// The installation state (KuraFS 6M-3): `kurafsd` answers it on this connection only.
fn install_state(storage: Handle) -> Result<InstallState, Status> {
    let mut msg = [0; HEADER_LEN];
    Header::new(INSTALL_STATE).encode(&mut msg)?;
    let mut reply = [0; InstallState::LEN];
    let n = storage_call(storage, &mut msg, &mut reply, STORAGE_MS)?;
    InstallState::decode(&reply[..n]).map_err(|_| IO)
}

/// The completion evidence (KuraFS 6M-3b): `kurafsd` makes the saved record's missing homes,
/// commits, and marks provisioning complete in the installation record. An error is no
/// answer (the mark may be durable): only a new start, asking [`install_state`], knows.
fn provision(storage: Handle) -> Result<(), Status> {
    bare(storage, PROVISION, PROVISION_MS)
}

const MS: u64 = 1_000_000;
/// How long a homes request on its storage may take.
const STORAGE_MS: u64 = 10_000;
/// How long `PROVISION` may take: a commit, a home or two, and the record's two copies.
const PROVISION_MS: u64 = 30_000;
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
/// The nodes `init` publishes (`verify:/admin/accounts/verify`, `admin:/admin/accounts/admin`,
/// `setup:/admin/accounts/setup`).
const VERIFY_NODE: &str = "verify";
const ADMIN_NODE: &str = "admin";
const SETUP_NODE: &str = "setup";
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
    /// The node `setup` (KuraFS 6M-3b): only opens of `""` on it.
    SetupNode,
    /// A setup connection (KuraFS 6M-3b): `SETUP_STATE` `CREATE_FIRST_ADMIN` and private console history.
    Setup,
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
    /// `CREATE_FIRST_ADMIN` of `name` (KuraFS 6M-3b): no check, only a new hash, then
    /// [`Accountd::create_first_admin`].
    FirstAdmin { name: String, full_name: String },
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
    /// The accounts' last record ([`Accountd::changed`]): the one saved in its storage, which
    /// a change that cannot be saved goes back to (phase 10 stage 3, decision C4).
    record: Record,
    /// Its own storage's handle ([`store::STORAGE`]; phase 10 stage 3, decision C5): always
    /// there since KuraFS 6M-2, which removed the start without one.
    storage: Handle,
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
    /// The setup mode (KuraFS 6M-3b): `Established` unless it started on a fresh installation
    /// with no record.
    setup: Setup,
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

    /// The accounts changed: the record is rendered again and saved in its storage by C4's
    /// sequence and its public copies written, before the change is answered (phase 10 stage
    /// 3). A save that fails is answered `IO` (ruling R76), and the change is undone at once
    /// (the accounts are loaded again from the last record saved), so no request answered
    /// before the loop exits (a `LOOKUP_*` or `GROUPS_OF` of the same drain) sees it. Then:
    /// - before its marker (`store` left no `.new` file), it is logged and `accountd` carries
    ///   on;
    /// - at or after its marker, the disk holds the old record or the new one and only a start
    ///   knows which: `accountd` exits once the answer is sent, and `restart = always` loads
    ///   whichever it is (`store::start`), so memory and disk agree again;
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
                        "cannot save the record past its marker ({e}): exiting to start again \
                         from what the storage holds"
                    ));
                }
                SaveError::BeforeMarker(e) => {
                    self.say(format_args!("cannot save the record: {e}"));
                }
            }
            return Err(IO);
        }
        self.copies(&record);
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
        // Nobody logs in before the first administrator is made (KuraFS 6M-3b).
        if !self.setup.login() {
            return Some(Reply::status(header, UNAVAILABLE));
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
        let storage = self.storage;
        if self.exit.is_some() {
            return Err(IO);
        }
        // Serialize the entire operation on the account actor. If prepare
        // succeeded but its reply was lost, resolve against the old record.
        let mut req = msg.to_vec();
        let prepared = home_request(storage, &mut req, STORAGE_MS);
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
        // No account changes before the first administrator is made (KuraFS 6M-3b).
        if !self.setup.login() {
            return Some(Reply::status(header, UNAVAILABLE));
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

    /// A setup connection's request (KuraFS 6M-3b): `SETUP_STATE`, and `CREATE_FIRST_ADMIN`,
    /// taken only in [`Mode::Needed`] and answered once the administrator exists, or not.
    fn setup_request(&mut self, conn: u64, header: &Header, msg: &[u8]) -> Option<Reply> {
        let status = match header.ordinal {
            accounts::LOGIN_HISTORY => match accounts::LoginHistory::decode(msg) {
                Err(s) => s,
                Ok(_) if !matches!(self.setup.mode(), Mode::Established) => UNAVAILABLE,
                Ok(_) => match store::history(Path::new(store::STORAGE)) {
                    Ok(mut rows) => {
                        rows.retain(|entry| self.accounts.user_by_uid(entry.uid).is_some());
                        let reply = accounts::HistoryReply(rows);
                        return Some(reply_with(
                            header,
                            encoded(HEADER_LEN + 1 + 13 * accounts::HISTORY_LIMIT, |b| {
                                reply.encode(b)
                            }),
                        ));
                    }
                    Err(_) => IO,
                },
            },
            accounts::RECORD_LOGIN => match accounts::RecordLogin::decode(msg) {
                Err(s) => s,
                Ok(_) if !matches!(self.setup.mode(), Mode::Established) => UNAVAILABLE,
                Ok(entry) => match store::record_login(Path::new(store::STORAGE), entry, |uid| {
                    self.accounts.user_by_uid(uid).is_some()
                }) {
                    Ok(()) => OK,
                    Err(_) => IO,
                },
            },
            SETUP_STATE => match accounts::SetupState::decode(msg) {
                Ok(_) => {
                    let setup = match self.setup.mode() {
                        Mode::Needed => accounts::Setup::Needed,
                        Mode::Creating => accounts::Setup::Creating,
                        Mode::Established => accounts::Setup::Established,
                    };
                    let reply = SetupReply { setup };
                    return Some(reply_with(
                        header,
                        encoded(HEADER_LEN + 1, |b| reply.encode(b)),
                    ));
                }
                Err(s) => s,
            },
            CREATE_FIRST_ADMIN => match CreateFirstAdmin::decode(msg) {
                Ok(m) => match self.setup.begin(m.name, m.full_name, m.password) {
                    Ok(()) => {
                        let pending = Pending {
                            conn,
                            header: *header,
                            work: Work::FirstAdmin {
                                name: m.name.to_string(),
                                full_name: m.full_name.to_string(),
                            },
                            password: Zeroizing::new(Vec::new()),
                            new: Some(Zeroizing::new(m.password.to_vec())),
                        };
                        // Not rate-limited: one at a time, and only while one is wanted.
                        self.ready.push_back((None, pending));
                        return None;
                    }
                    Err(Refusal::Busy) => BUSY,
                    Err(Refusal::Exists) => EXISTS,
                    Err(Refusal::Invalid) => from_error(Error::Invalid),
                },
                Err(s) => s,
            },
            _ => UNSUPPORTED,
        };
        Some(Reply::status(header, status))
    }

    /// Makes the first administrator `name` (`full_name`) with the hash `phc` the worker made
    /// (KuraFS 6M-3b; invariant K-R7): `Setup::create`'s order (save, read-back, `PROVISION`,
    /// then login) over this program's steps ([`setup::Creation`]), and the status to answer.
    fn create_first_admin(&mut self, name: &str, full_name: &str, phc: Option<String>) -> Status {
        // `create` takes the mode by value: the steps never touch it.
        let mut setup = self.setup;
        let created = setup.create(name, full_name, phc, self);
        self.setup = setup;
        match created {
            Created::Done => {
                self.say(format_args!("first administrator {name} created"));
                OK
            }
            Created::NoHash => from_error(Error::NoMemory),
            Created::Refused(r) => refused(r),
            Created::NotSaved => IO,
            Created::Exit(why) => {
                // A more precise line `changed` set (its server gone, past its marker) stays.
                self.exit.get_or_insert(why);
                IO
            }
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
                | Work::SetPassword { name, .. }
                | Work::FirstAdmin { name, .. } => name.clone(),
            };
            let checks = !matches!(p.work, Work::SetPassword { .. } | Work::FirstAdmin { .. });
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
                        if matches!(p.work, Work::FirstAdmin { .. }) {
                            self.setup.abandon();
                        }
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
                if matches!(p.work, Work::FirstAdmin { .. }) {
                    self.setup.abandon();
                }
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
            Work::FirstAdmin { name, full_name } => {
                let status = self.create_first_admin(&name, &full_name, done.phc);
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

/// The steps of a first administrator's creation (`setup::Creation`). They must never touch
/// `self.setup`: [`Accountd::create_first_admin`] hands `Setup::create` a copy of it (`Setup`
/// is `Copy`) and writes that copy back after, so a change made here would be lost.
impl setup::Creation for Accountd {
    /// [`Accountd::changed`]: a failure is undone, and exits unless it came before the marker.
    fn save(&mut self, accounts: Accounts) -> Result<Record, SaveFailed> {
        self.accounts = accounts;
        match self.changed() {
            Ok(()) => Ok(self.record.clone()),
            Err(_) if self.exit.is_some() => Err(SaveFailed::Exiting),
            Err(_) => Err(SaveFailed::NotSaved),
        }
    }

    /// [`store::read_back`]: the four files as they are, with no recovery (the save returned
    /// `Ok`, so C4's sequence has finished).
    fn read_back(&mut self) -> Option<Record> {
        store::read_back(Path::new(store::STORAGE)).ok()
    }

    fn provision(&mut self) -> bool {
        match provision(self.storage) {
            Ok(()) => true,
            Err(s) => {
                self.say(format_args!(
                    "PROVISION after the first administrator: {}",
                    StatusName(s)
                ));
                false
            }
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
            (None, SETUP_NODE, true) if open.on_behalf_of.is_none() => Access::SetupNode,
            (None, _, _) => return Err(NOT_FOUND),
            // `NODE` never gets here (`Admission` refuses it on an accepted connection).
            (Some(from), path, _) => match self.access.get(&from) {
                Some(Access::VerifyNode) if path.is_empty() => Access::Verify,
                Some(Access::AdminNode) if path.is_empty() => Access::Admin { spent: false },
                Some(Access::SetupNode) if path.is_empty() => Access::Setup,
                Some(Access::VerifyNode | Access::AdminNode | Access::SetupNode) => {
                    return Err(NOT_FOUND);
                }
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
            Some(Access::Setup) => self.setup_request(conn, &header, msg),
            Some(Access::VerifyNode | Access::AdminNode | Access::SetupNode) | None => {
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
        for (key, p) in gone {
            self.abandon(key.as_deref());
            // A first administrator not yet handed to the worker: one is wanted again. One the
            // worker runs is not in `ready`: it finishes and is saved, its answer dropped, so
            // the mode stays `Creating` until then (nothing to undo here).
            if matches!(p.work, Work::FirstAdmin { .. }) {
                self.setup.abandon();
            }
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

/// The line of a file that would not load (never the line's text).
fn load_error(e: LoadError) -> String {
    let whose = match e.reason {
        LoadReason::TooManyGroups { uid } => format!(" (uid {uid})"),
        LoadReason::BadLine => String::new(),
    };
    format!("bad {} line {}: {}{whose}", e.file, e.line.line, e.line.why)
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

/// What it serves from ([`begin`]): the saved record's accounts, or none in the setup mode.
struct Started {
    accounts: Accounts,
    record: Record,
    setup: Setup,
}

/// The start (decision C5; KuraFS 6M-2 and 6M-3b; `setup::start`): the storage's record after
/// the start's recovery, the installation state `kurafsd` answers, and then:
/// - a record: its accounts, after `RECONCILE`; on a writable pool not marked provisioned,
///   `PROVISION` too (a failure exits 5, to complete it at the next start);
/// - none, on a writable fresh installation: the setup mode, with no accounts;
/// - none otherwise: exit 6 (`accountd` makes, restores or imports none, invariant K-R6).
fn begin(storage: Handle, log: Handle) -> Result<Started, StartFailed> {
    let record = match store::start(Path::new(store::STORAGE)) {
        Ok(record) => Some(record),
        Err(store::StartError::NoRecord) => None,
        Err(e) => return Err(store::start_failure(&e)),
    };
    let state = install_state(storage).map_err(|s| {
        (
            5,
            format!("cannot ask the installation state: {}", StatusName(s)),
        )
    })?;
    let installation = match state.installation {
        sumi_proto::homes::Installation::Fresh => Installation::Fresh,
        sumi_proto::homes::Installation::Unprovisioned => Installation::Unprovisioned,
        sumi_proto::homes::Installation::Provisioned => Installation::Provisioned,
    };
    let complete = match setup::start(installation, state.writable, record.is_some()) {
        Start::Exit(code, why) => return Err((code, why)),
        Start::Setup => {
            let _ = debug_write(
                log,
                "fresh installation: the first administrator is to be created at a console",
            );
            return Ok(Started {
                accounts: Accounts::default(),
                record: Record::default(),
                setup: Setup::new(true),
            });
        }
        Start::Serve { complete } => complete,
    };
    let accounts = from_record(&record.unwrap_or_default()).map_err(|why| (2, why))?;
    resolve(storage).map_err(|_| (5, "cannot reconcile pending homes".to_string()))?;
    let record = accounts.record();
    // The public copies (phase 10 stage 3, decision C4): written at every start with a record,
    // before `PROVISION`, so its commit holds them when they could be written (a copy that
    // cannot be written is logged, and written again at the next start).
    if let Err(e) = store::write_copies(&record) {
        let _ = debug_format(
            log,
            format_args!("cannot write the copies in {}: {e}", store::ETC),
        );
    }
    if complete {
        provision(storage).map_err(|s| {
            let why = format!("cannot mark provisioning complete: {}", StatusName(s));
            (5, why)
        })?;
        let _ = debug_write(log, "provisioning completed from the saved record");
    }
    Ok(Started {
        record,
        accounts,
        setup: Setup::new(false),
    })
}

pub fn main() -> ExitCode {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return ExitCode::from(1);
    };
    // Its own volume (phase 10 stage 3): kept open, and watched, while it runs. Without it
    // there is no record to serve (KuraFS 6M-2): a bootstrap handle is missing.
    let (Some(outgoing), Some(storage)) = (boot.take("outgoing"), boot.take("storage")) else {
        let _ = debug_write(log, "a bootstrap handle is missing");
        return ExitCode::from(1);
    };
    let Started {
        accounts,
        record,
        setup,
    } = match begin(storage, log) {
        Ok(started) => started,
        Err((code, why)) => {
            let _ = debug_format(log, format_args!("{why}"));
            return ExitCode::from(code);
        }
    };
    if setup.login() {
        let _ = debug_format(
            log,
            format_args!(
                "{} users, {} groups (from storage)",
                accounts.users().len(),
                accounts.groups().len()
            ),
        );
    }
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
    if let Err(e) = wait_async(storage, SIG_PEER_CLOSED, port, KEY_STORAGE) {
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
        setup,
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
