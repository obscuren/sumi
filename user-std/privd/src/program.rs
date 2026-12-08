//! The program: the serving loop and the workers (see `main.rs`).

use std::collections::BTreeMap;
use std::os::sumi::handle::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle};
use std::os::sumi::process::{ChildExt, CommandExt};
use std::process::{Command, ExitCode, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use privd::{Decision, How, Outcome, Privilege, Wanted, Who, device_grant, outcome_line};
use sumi_abi::{LOG_INFO, LOG_WARN, OPENED_PROCESS_RIGHTS};
use sumi_accounts::Zeroizing;
use sumi_policy::Rule;
use sumi_proto::accounts::{GetGroup, GroupKey, GroupReply, LookupName, LookupUid, UserReply};
use sumi_proto::accounts::{Verify, VerifyReply};
use sumi_proto::header::{Header, set_txid};
use sumi_proto::privilege::{REQUEST, RUN_AS_ROOT, Request, RunAsRoot, RunAsRootReply};
use sumi_proto::screen::{ANSWER_PASSWORD, Prompt, PromptReply};
use sumi_proto::sessions::{SessionOf, SessionReply};
use sumi_proto::startup::Startup;
use sumi_proto::{
    BAD_MESSAGE, BUSY, CANCELLED, NOT_FOUND, OK, Status, UNAVAILABLE, UNSUPPORTED, from_error, kind,
};
use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Error, Handle, MsgInfo, PACKET_USER, Packet, WAIT_FOREVER, bootstrap, call, clock_get,
    deadline_after, handle_close, handle_duplicate, log_write, ns, port_create, port_queue,
    port_wait,
};

const MS: u64 = 1_000_000;
const SECOND: u64 = 1_000 * MS;
/// How long a call to a service (`nsd`, `logind`, `accountd`, `devd`) may take.
const CALL_NS: u64 = 5 * SECOND;
/// How long `accountd` may take to check a password (its rate limit may delay it).
const VERIFY_NS: u64 = 30 * SECOND;
/// How long the admin box may wait for the user before it counts as cancelled.
const PROMPT_NS: u64 = 120 * SECOND;
/// How long the services the policy's names need may take to appear at start.
const START_NS: u64 = 10 * SECOND;
/// The most requests decided at once.
pub const WORKERS_MAX: usize = 8;
/// A worker's stack.
const WORKER_STACK: usize = 256 << 10;
/// The port key of a worker's "done" packet (below the server's keys).
const KEY_DONE: u64 = 1;
/// The most bytes of a reply `privd` reads.
const REPLY_MAX: usize = 4096;

const POLICY_PATH: &str = "/boot/etc/policy.conf";
const ACCOUNTS_PATH: &str = "/svc/accounts";
const VERIFY_PATH: &str = "/admin/accounts/verify";
const ADMIN_ACCOUNTS_PATH: &str = "/admin/accounts/admin";
const DEVICES_PATH: &str = "/admin/devices";
const SESSIONS_PATH: &str = "/admin/sessions";
const PROMPT_PATH: &str = "/admin/display/prompt";

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// `h`, owned (for `CommandExt::handle`).
fn owned(h: Handle) -> OwnedHandle {
    // SAFETY: `h` is a handle of this process that nothing here uses or closes after this:
    // the command takes it.
    unsafe { OwnedHandle::from_raw_handle(h.0) }
}

/// What a worker needs, shared.
struct Shared {
    log: Handle,
    /// A connection to the root of `privd`'s view.
    view: Handle,
    authority: Handle,
    privilege: Mutex<Privilege>,
}

impl Shared {
    fn say(&self, level: u8, args: std::fmt::Arguments<'_>) {
        let _ = log_write(self.log, level, &args.to_string());
    }

    /// Opens `path`, sends `request` (its handles go with it) and waits until `deadline` for
    /// the reply: its status, bytes and handles. The connection is closed after.
    fn call(
        &self,
        path: &str,
        request: &mut [u8],
        handles: &[Handle],
        reply: &mut [u8],
        deadline: u64,
    ) -> Result<(Status, usize, Vec<Handle>), String> {
        let conn = match ns::open(self.view, path, 0, deadline_after(CALL_NS)) {
            Ok((conn, _)) => conn,
            Err(s) => {
                close(handles);
                return Err(format!("{path}: {}", StatusName(s)));
            }
        };
        let mut got = [Handle(0); sumi_abi::MSG_MAX_HANDLES];
        let called = call(conn, request, handles, reply, &mut got, deadline);
        close(&[conn]);
        let info = called.map_err(|e| format!("{path}: {e:?}"))?;
        let len = (info.bytes as usize).min(reply.len());
        let got = got[..(info.handles as usize).min(got.len())].to_vec();
        match Header::decode(&reply[..len]) {
            Ok(h) => Ok((h.status, len, got)),
            Err(s) => {
                close(&got);
                Err(format!("{path}: {}", StatusName(s)))
            }
        }
    }

    /// The session of `app`, as `logind` says (`None`: in no session).
    fn session_of(&self, app: u64) -> Result<Option<SessionReply>, String> {
        let mut req = encode(|b| SessionOf { app }.encode(b))?;
        let mut reply = vec![0u8; REPLY_MAX];
        let (status, len, handles) = self.call(
            SESSIONS_PATH,
            &mut req,
            &[],
            &mut reply,
            deadline_after(CALL_NS),
        )?;
        close(&handles);
        match status {
            OK => SessionReply::decode(&reply[..len])
                .map(Some)
                .map_err(|s| format!("sessions: {}", StatusName(s))),
            NOT_FOUND => Ok(None),
            s => Err(format!("sessions: {}", StatusName(s))),
        }
    }

    /// The name of the account `uid` (`None`: no account).
    fn name_of(&self, uid: u32) -> Result<Option<String>, String> {
        let mut req = encode(|b| LookupUid { uid }.encode(b))?;
        let mut reply = vec![0u8; REPLY_MAX];
        let (status, len, handles) = self.call(
            ACCOUNTS_PATH,
            &mut req,
            &[],
            &mut reply,
            deadline_after(CALL_NS),
        )?;
        close(&handles);
        match status {
            OK => UserReply::decode(&reply[..len])
                .map(|u| Some(u.user.name.to_string()))
                .map_err(|s| format!("accounts: {}", StatusName(s))),
            NOT_FOUND => Ok(None),
            s => Err(format!("accounts: {}", StatusName(s))),
        }
    }

    /// Shows the admin box: the password typed (`None`: Esc, or no answer in time).
    fn prompt(
        &self,
        ask: &privd::Ask,
        user: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, (Status, String)> {
        let prompt = Prompt {
            ticket: ask.ticket,
            program: &ask.program,
            user,
            action: &ask.action,
        };
        let mut req = encode(|b| prompt.encode(b)).map_err(|w| (UNAVAILABLE, w))?;
        let mut reply = Zeroizing::new(vec![0u8; REPLY_MAX]);
        let called = self.call(
            PROMPT_PATH,
            &mut req,
            &[],
            &mut reply,
            deadline_after(PROMPT_NS),
        );
        let (status, len, handles) = match called {
            Ok(c) => c,
            Err(why) if why.ends_with("TimedOut") => return Ok(None),
            Err(why) => return Err((UNAVAILABLE, why)),
        };
        close(&handles);
        if status != OK {
            return Err((status, format!("the box: {}", StatusName(status))));
        }
        let answer = PromptReply::decode(&reply[..len])
            .map_err(|s| (UNAVAILABLE, format!("the box: {}", StatusName(s))))?;
        if answer.answer != ANSWER_PASSWORD {
            return Ok(None);
        }
        Ok(Some(Zeroizing::new(answer.password.to_vec())))
    }

    /// Whether `password` is `user`'s, whose uid must be `uid`.
    fn verify(&self, user: &str, uid: u32, password: &[u8]) -> Result<bool, String> {
        let verify = Verify {
            name: user,
            password,
        };
        let mut req = Zeroizing::new(encode(|b| verify.encode(b))?);
        let mut reply = vec![0u8; REPLY_MAX];
        let (status, len, handles) = self.call(
            VERIFY_PATH,
            &mut req,
            &[],
            &mut reply,
            deadline_after(VERIFY_NS),
        )?;
        close(&handles);
        if status == from_error(Error::AccessDenied) {
            return Ok(false);
        }
        if status != OK {
            return Err(format!("verify: {}", StatusName(status)));
        }
        let v =
            VerifyReply::decode(&reply[..len]).map_err(|s| format!("verify: {}", StatusName(s)))?;
        Ok(v.user.uid == uid)
    }

    /// One restart of `driver`, counted for `who`'s app (ruling K4): `devd`'s grant.
    fn grant_restart(&self, who: &Who, driver: &str) -> Result<Handle, (Status, String)> {
        let mut req =
            encode(|b| device_grant(who, driver).encode(b)).map_err(|w| (UNAVAILABLE, w))?;
        let mut reply = vec![0u8; REPLY_MAX];
        let (status, _, handles) = self
            .call(
                DEVICES_PATH,
                &mut req,
                &[],
                &mut reply,
                deadline_after(CALL_NS),
            )
            .map_err(|w| (UNAVAILABLE, w))?;
        match (status, handles.as_slice()) {
            (OK, &[granted]) => Ok(granted),
            _ => {
                close(&handles);
                let s = if status == OK { BAD_MESSAGE } else { status };
                Err((s, format!("devd: {}", StatusName(s))))
            }
        }
    }

    /// A fresh admin connection to `accountd` (one request).
    fn admin_accounts(&self) -> Result<Handle, (Status, String)> {
        ns::open(self.view, ADMIN_ACCOUNTS_PATH, 0, deadline_after(CALL_NS))
            .map(|(conn, _)| conn)
            .map_err(|s| (s, format!("accounts admin: {}", StatusName(s))))
    }

    /// Starts `run`'s program as root in the caller's job: the reply's handles (the process
    /// and the child's `ctl`) and its pid. The caller's handles go to the child, or are closed.
    fn run_as_root(&self, run: Run) -> Result<(u64, [Handle; 2]), (Status, String)> {
        let [job, ns, tty, fd0, fd1, fd2] = run.handles;
        let all = run.handles;
        let fail = |s: Status, why: String| {
            close(&all);
            Err((s, why))
        };
        let Ok(startup) = Startup::decode(&run.startup) else {
            return fail(BAD_MESSAGE, "its start-up message".into());
        };
        let text = |b: &[u8]| std::str::from_utf8(b).map(str::to_string);
        let args: Result<Vec<String>, _> = startup.args.iter().skip(1).map(|a| text(a)).collect();
        let env: Result<Vec<(String, String)>, _> = startup
            .env
            .iter()
            .map(|(k, v)| Ok::<_, std::str::Utf8Error>((text(k)?, text(v)?)))
            .collect();
        let (Ok(args), Ok(env), Ok(cwd)) = (args, env, text(startup.cwd)) else {
            return fail(BAD_MESSAGE, "its start-up message".into());
        };
        // A failed spawn consumes the handles given (`std` 7b follow-up).
        let spawned = Command::new(privd::program_path(&run.path))
            .args(args)
            .env_clear()
            .envs(env)
            .env("USER", "root")
            .env("LOGNAME", "root")
            .current_dir(if cwd.is_empty() { "/".to_string() } else { cwd })
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .handle("ns", owned(ns))
            .handle("tty", owned(tty))
            .handle("fd:0", owned(fd0))
            .handle("fd:1", owned(fd1))
            .handle("fd:2", owned(fd2))
            .identity(self.authority.0, 0, 0, &[0])
            .job(owned(job))
            .spawn();
        let child = spawned.map_err(|e| (UNAVAILABLE, format!("{}: {e}", run.path)))?;
        let pid = u64::from(child.id());
        // The child runs on. Its `ctl` end is handed on as it is (a channel end cannot be
        // duplicated); its process handle is narrowed first (no `INSPECT` for the caller:
        // the spawn's handle has it), and `privd`'s own copy closed.
        let (process, ctl) = child.into_handles();
        let process = handle_duplicate(Handle(process.as_raw_handle()), OPENED_PROCESS_RIGHTS);
        let ctl = Handle(ctl.into_raw_handle());
        match process {
            Ok(p) => Ok((pid, [p, ctl])),
            Err(e) => {
                close(&[ctl]);
                Err((UNAVAILABLE, format!("its process handle: {e:?}")))
            }
        }
    }
}

/// Encodes with `f` (a message of at most 4 KiB).
fn encode(f: impl FnOnce(&mut [u8]) -> Result<usize, Status>) -> Result<Vec<u8>, String> {
    let mut buf = vec![0u8; 4096];
    let n = f(&mut buf).map_err(|s| format!("encode: {}", StatusName(s)))?;
    buf.truncate(n);
    Ok(buf)
}

/// `RUN_AS_ROOT`'s program, start-up message and handles (job, ns, tty, fd:0–2).
struct Run {
    path: String,
    startup: Vec<u8>,
    handles: [Handle; RunAsRoot::HANDLES],
}

/// A request a worker decides.
struct Job {
    conn: u64,
    header: Header,
    who: Who,
    wanted: Wanted,
    run: Option<Run>,
}

/// A worker's answer for the loop to write.
struct Done {
    conn: u64,
    reply: Reply,
}

/// Decides `job` (see `main.rs`): the reply.
fn decide(shared: &Shared, job: Job) -> Reply {
    let Job {
        header,
        who,
        wanted,
        run,
        ..
    } = job;
    let bare = |s: Status| Reply::status(&header, s);
    // Whatever happens, `RUN_AS_ROOT`'s handles are the child's or the caller's again.
    let mut run = run;
    // Not granted: the status, and a `RUN_AS_ROOT`'s handles given back (the caller's job
    // connection is often its console job's only one, and the job would end with it, its
    // streams closed before the caller could say why).
    let ended = |run: &mut Option<Run>, user: &str, outcome: Outcome, status: Status| {
        shared.say(
            LOG_INFO,
            format_args!("{}", outcome_line(&wanted, user, &outcome)),
        );
        let mut reply = Reply::status(&header, status);
        if let Some(r) = run.take() {
            reply.handles = r.handles.to_vec();
        }
        reply
    };
    let uid_text = format!("uid {}", who.uid);
    let user = match shared.name_of(who.uid) {
        Ok(Some(name)) => name,
        Ok(None) => {
            return ended(
                &mut run,
                &uid_text,
                Outcome::Failed("no account".into()),
                from_error(Error::AccessDenied),
            );
        }
        Err(why) => return ended(&mut run, &uid_text, Outcome::Failed(why), UNAVAILABLE),
    };
    // Review Focus 4: the screen comes from `logind`'s answer for the stamp's app.
    let session = match shared.session_of(who.app) {
        Ok(s) => s,
        Err(why) => return ended(&mut run, &user, Outcome::Failed(why), UNAVAILABLE),
    };
    let decision = match shared.privilege.lock() {
        Ok(p) => p.decide(&who, session.as_ref(), &wanted, clock_get()),
        Err(_) => Decision::Refused,
    };
    let (rule, how): (Rule, How) = match decision {
        Decision::Refused => {
            return ended(
                &mut run,
                &user,
                Outcome::RefusedPolicy,
                from_error(Error::AccessDenied),
            );
        }
        Decision::Remembered(rule) => (rule, How::Remembered),
        Decision::Ask(ask) => {
            let password = match shared.prompt(&ask, &user) {
                Ok(Some(p)) => p,
                Ok(None) => return ended(&mut run, &user, Outcome::Cancelled, CANCELLED),
                Err((status, why)) => return ended(&mut run, &user, Outcome::Failed(why), status),
            };
            if !ask.rule.password {
                (ask.rule, How::Confirmed)
            } else {
                match shared.verify(&user, who.uid, &password) {
                    Ok(true) => (ask.rule, How::Password),
                    Ok(false) => {
                        return ended(
                            &mut run,
                            &user,
                            Outcome::RefusedPassword,
                            from_error(Error::AccessDenied),
                        );
                    }
                    Err(why) => return ended(&mut run, &user, Outcome::Failed(why), UNAVAILABLE),
                }
            }
        }
    };
    let granted = match &wanted {
        Wanted::Restart(driver) => shared.grant_restart(&who, driver).map(|h| (0, vec![h])),
        Wanted::ChangeAccount(_) => shared.admin_accounts().map(|h| (0, vec![h])),
        Wanted::RunAsRoot(_) => match run.take() {
            Some(r) => shared.run_as_root(r).map(|(pid, hs)| (pid, hs.to_vec())),
            None => Err((BAD_MESSAGE, "no handles".into())),
        },
    };
    match granted {
        Ok((pid, handles)) => {
            if let Ok(mut p) = shared.privilege.lock() {
                p.granted(session.as_ref(), &wanted, &rule, clock_get());
            }
            shared.say(
                LOG_INFO,
                format_args!("{}", outcome_line(&wanted, &user, &Outcome::Granted(how))),
            );
            let mut reply = match &wanted {
                Wanted::RunAsRoot(_) => {
                    let mut bytes = vec![0u8; 64];
                    let written = RunAsRootReply { pid }
                        .encode(&mut bytes)
                        .and_then(|n| set_txid(&mut bytes, header.txid).map(|()| n));
                    match written {
                        Ok(n) => {
                            bytes.truncate(n);
                            Reply {
                                bytes,
                                handles: Vec::new(),
                            }
                        }
                        Err(s) => {
                            close(&handles);
                            return bare(s);
                        }
                    }
                }
                _ => bare(OK),
            };
            reply.handles = handles;
            reply
        }
        Err((status, why)) => ended(&mut run, &user, Outcome::Failed(why), status),
    }
}

/// What a connection is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Access {
    /// `/svc/privilege`.
    Client,
}

/// The service.
struct Privd {
    shared: Arc<Shared>,
    port: Handle,
    done: Sender<Done>,
    access: BTreeMap<u64, Access>,
    /// Requests being decided.
    busy: usize,
}

impl Privd {
    /// Starts a worker for `job`; `BUSY` if there are too many.
    fn start(&mut self, job: Job) -> Option<Reply> {
        if self.busy >= WORKERS_MAX {
            if let Some(r) = &job.run {
                close(&r.handles);
            }
            return Some(Reply::status(&job.header, BUSY));
        }
        let shared = Arc::clone(&self.shared);
        let done = self.done.clone();
        let port = self.port;
        let header = job.header;
        // The job moves into the thread; if the thread cannot start, its handles are closed
        // with it (dropping `Run` does not close them: the closure below does).
        let spawned = std::thread::Builder::new()
            .name("privd-worker".into())
            .stack_size(WORKER_STACK)
            .spawn(move || {
                let conn = job.conn;
                let reply = decide(&shared, job);
                if done.send(Done { conn, reply }).is_err() {
                    return;
                }
                let packet = Packet {
                    key: KEY_DONE,
                    kind: PACKET_USER,
                    reserved: 0,
                    data: [0; 4],
                };
                for _ in 0..100 {
                    if port_queue(port, &packet).is_ok() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            });
        match spawned {
            Ok(_) => {
                self.busy += 1;
                None
            }
            Err(e) => {
                self.shared.say(LOG_WARN, format_args!("no worker: {e}"));
                Some(Reply::status(&header, BUSY))
            }
        }
    }
}

impl Handler for Privd {
    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        match (open.from, open.path) {
            (None, "") => {
                self.access.insert(open.conn, Access::Client);
                Ok(kind::SERVICE)
            }
            (None, _) => Err(NOT_FOUND),
            (Some(_), _) => Err(UNSUPPORTED),
        }
    }

    fn request(
        &mut self,
        conn: u64,
        msg: &[u8],
        info: &MsgInfo,
        handles: &[Handle],
    ) -> Option<Reply> {
        let Ok(header) = Header::decode(msg) else {
            close(handles);
            return None;
        };
        if header.txid == 0 || self.access.get(&conn) != Some(&Access::Client) {
            close(handles);
            return (header.txid != 0).then(|| Reply::status(&header, NOT_FOUND));
        }
        // The requester: the kernel's stamp, never the message (N10, Review Focus 4).
        let s = &info.stamp;
        let ngroups = (s.ngroups as usize).min(s.groups.len());
        let who = Who {
            uid: s.uid,
            gid: s.gid,
            groups: s.groups[..ngroups].to_vec(),
            app: s.app,
        };
        let bad = |status: Status| {
            close(handles);
            Some(Reply::status(&header, status))
        };
        match header.ordinal {
            REQUEST => {
                if !handles.is_empty() {
                    return bad(BAD_MESSAGE);
                }
                let r = match Request::decode(msg) {
                    Ok(r) => r,
                    Err(s) => return bad(s),
                };
                let wanted = match Wanted::from_request(r.action, r.target) {
                    Ok(w) => w,
                    Err(s) => return bad(s),
                };
                self.start(Job {
                    conn,
                    header,
                    who,
                    wanted,
                    run: None,
                })
            }
            RUN_AS_ROOT => {
                let Ok(handles) = <[Handle; RunAsRoot::HANDLES]>::try_from(handles) else {
                    return bad(BAD_MESSAGE);
                };
                let r = match RunAsRoot::decode(msg) {
                    Ok(r) => r,
                    Err(s) => {
                        close(&handles);
                        return Some(Reply::status(&header, s));
                    }
                };
                self.start(Job {
                    conn,
                    header,
                    who,
                    wanted: Wanted::RunAsRoot(r.path.to_string()),
                    run: Some(Run {
                        path: r.path.to_string(),
                        startup: r.startup.to_vec(),
                        handles,
                    }),
                })
            }
            _ => bad(UNSUPPORTED),
        }
    }

    fn closed(&mut self, conn: u64) {
        self.access.remove(&conn);
    }
}

/// The policy file, its names resolved on `/svc/accounts`; empty (refusing everything) if it
/// cannot be read or parsed.
fn load_policy(log: Handle, view: Handle) -> Privilege {
    let say = |level, args: std::fmt::Arguments<'_>| {
        let _ = log_write(log, level, &args.to_string());
    };
    let text = match std::fs::read_to_string(POLICY_PATH) {
        Ok(t) => t,
        Err(e) => {
            say(
                LOG_WARN,
                format_args!("{POLICY_PATH}: {e}; refusing everything"),
            );
            return Privilege::default();
        }
    };
    let mut policy = match sumi_policy::parse(&text) {
        Ok(p) => p,
        Err((line, e)) => {
            say(
                LOG_WARN,
                format_args!("{POLICY_PATH} line {line}: {e:?}; refusing everything"),
            );
            return Privilege::default();
        }
    };
    let accounts = ns::open_wait(view, ACCOUNTS_PATH, 0, deadline_after(START_NS))
        .ok()
        .map(|(c, _)| c);
    let ask = |req: Result<Vec<u8>, String>| -> Option<Vec<u8>> {
        let conn = accounts?;
        let mut req = req.ok()?;
        let mut reply = vec![0u8; REPLY_MAX];
        let mut handles = [Handle(0); sumi_abi::MSG_MAX_HANDLES];
        let info = call(
            conn,
            &mut req,
            &[],
            &mut reply,
            &mut handles,
            deadline_after(CALL_NS),
        )
        .ok()?;
        close(&handles[..(info.handles as usize).min(handles.len())]);
        reply.truncate(info.bytes as usize);
        (Header::decode(&reply).ok()?.status == OK).then_some(reply)
    };
    let missing = policy.resolve(
        |name| {
            let r = ask(encode(|b| LookupName { name }.encode(b)))?;
            UserReply::decode(&r).ok().map(|u| u.user.uid)
        },
        |name| {
            let key = GroupKey::Name(name);
            let r = ask(encode(|b| GetGroup { key }.encode(b)))?;
            GroupReply::decode(&r).ok().map(|g| g.gid)
        },
    );
    if let Some(c) = accounts {
        close(&[c]);
    }
    for m in missing {
        say(
            LOG_WARN,
            format_args!("{POLICY_PATH}: no {m}: its lines match nobody"),
        );
    }
    Privilege::new(policy)
}

pub fn main() -> ExitCode {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return ExitCode::from(1);
    };
    let say = |args: std::fmt::Arguments<'_>| {
        let _ = log_write(log, LOG_INFO, &args.to_string());
    };
    let (Some(outgoing), Some(authority)) =
        (boot.take("outgoing"), boot.take("identity_authority"))
    else {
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
    let privilege = load_policy(log, view);
    let Ok(mut server) = Server::new(port, outgoing) else {
        say(format_args!("cannot serve /svc/privilege"));
        return ExitCode::from(2);
    };
    server.set_log(log);
    let (done, finished): (Sender<Done>, Receiver<Done>) = mpsc::channel();
    let mut privd = Privd {
        shared: Arc::new(Shared {
            log,
            view,
            authority,
            privilege: Mutex::new(privilege),
        }),
        port,
        done,
        access: BTreeMap::new(),
        busy: 0,
    };
    loop {
        let packet = match port_wait(port, WAIT_FOREVER) {
            Ok(p) => p,
            Err(e) => {
                say(format_args!("port: {e:?}"));
                return ExitCode::from(3);
            }
        };
        if server.owns(packet.key) {
            server.dispatch(&packet, &mut privd);
        }
        // Finished workers (their packets may be fewer than their answers).
        while let Ok(d) = finished.try_recv() {
            privd.busy = privd.busy.saturating_sub(1);
            server.send_reply(d.conn, d.reply, &mut privd);
        }
    }
}
