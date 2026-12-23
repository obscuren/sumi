//! Typed I2 commands. Only the shell started with the session's issuer
//! can reach appd. The endpoint stays in this process. The shell also uses it
//! to offer a connection for each `open`, `tell` and `security` that it starts.
mod install;
use sumi_exchange::open::{Answer as Opened, App, Keep, Request as File};
use sumi_exchange::program::{Message as Request, Program};
use sumi_proto::app::{
    Instance, Intent,
    action::{Body, Call, MAX, MAX_ARGS, Message, Value},
    consent::{BACKGROUND, GEOMETRY, OVERLAY},
    control::{Answer, Open, ResultCode as Code},
    permissions::{Operation, Place, Query, Record},
};
const NONE: Instance = Instance {
    session: 0,
    serial: 0,
};
const USAGE: &str = "app list [--running] | refresh | install [--home|--system] PATH.app | remove [--home|--system] NAME | info [--home|--system] NAME | run [--home|--system] NAME | open NAME PATH | activate NAME [--instance ID] | quit NAME [--instance ID] | actions NAME | send NAME ACTION [VALUE ...] | permissions | reset NAME SCOPE";
fn directory(s: &str) -> Result<String, String> {
    let s = s.strip_suffix(".app").unwrap_or(s);
    if s.is_empty()
        || s.len() > 251
        || s.starts_with('.')
        || s.contains(['/', '\\'])
        || s.chars().any(char::is_control)
    {
        return Err("invalid bundle name".into());
    }
    Ok(format!("{s}.app"))
}
fn value(s: &str) -> Result<Value, String> {
    if let Some(v) = s.strip_prefix("str=") {
        return Ok(Value::String(v.into()));
    }
    let digits = s.strip_prefix('-').unwrap_or(s);
    match s {
        "true" | "false" => Ok(Value::Boolean(s == "true")),
        _ if !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit()) => s
            .parse()
            .map(Value::Integer)
            .map_err(|_| "invalid integer".into()),
        _ => Ok(Value::String(s.into())),
    }
}
fn scopes(bits: u16) -> String {
    let names = [
        (OVERLAY, "overlay"),
        (GEOMETRY, "geometry"),
        (BACKGROUND, "desktop"),
    ]
    .into_iter()
    .filter_map(|(bit, name)| (bits & bit != 0).then_some(name))
    .collect::<Vec<_>>();
    if names.is_empty() {
        "-".into()
    } else {
        names.join(",")
    }
}
fn safe(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}') {
            out.extend(c.escape_default());
        } else {
            out.push(c)
        }
    }
    out
}
fn origin(home: bool) -> &'static str {
    if home { "home" } else { "system" }
}
fn selection<'a>(args: &[&'a str]) -> Result<(Option<bool>, &'a str), String> {
    match args {
        [name] if !name.starts_with("--") => Ok((None, name)),
        ["--home", name] => Ok((Some(true), name)),
        ["--system", name] => Ok((Some(false), name)),
        _ => Err(USAGE.into()),
    }
}
fn describe(p: &Program) -> String {
    format!(
        "{} {} {} {} {}\n",
        origin(p.home),
        safe(&p.directory),
        safe(&p.bundle),
        safe(&p.title),
        if p.available {
            "ready".into()
        } else if p.problem.is_empty() {
            "unavailable".into()
        } else {
            safe(&p.problem)
        }
    )
}
enum Reply {
    Catalogue(Vec<Program>),
    Answer(Answer),
    Opened(Opened),
    Action(Message),
    Record(Vec<u8>),
}
struct Client<F> {
    serial: u64,
    exchange: F,
}
impl<F: FnMut(&[u8]) -> Result<Vec<u8>, String>> Client<F> {
    fn ask<E>(
        &mut self,
        encode: impl FnOnce(u64, &mut [u8]) -> Result<usize, E>,
    ) -> Result<Reply, String> {
        let id = self.serial.checked_add(1).ok_or("session expired")?;
        let mut b = vec![0; MAX];
        let n = encode(id, &mut b).map_err(|_| "invalid or oversized request")?;
        self.serial = id;
        let response = (self.exchange)(&b[..n])?;
        if let Ok(Request::List(serial, items)) = Request::decode(&response)
            && serial == id
        {
            return Ok(Reply::Catalogue(items));
        }
        if let Ok(a) = Answer::decode(&response)
            && a.serial == id
        {
            return Ok(Reply::Answer(a));
        }
        if let Ok((serial, answer)) = Opened::decode(&response)
            && serial == id
        {
            return Ok(Reply::Opened(answer));
        }
        if let Ok(m) = Message::decode(&response, 0)
            && m.serial == id
        {
            return Ok(Reply::Action(m));
        }
        if let Ok(r) = Record::decode(&response)
            && r.serial == id
        {
            return Ok(Reply::Record(response));
        }
        Err("invalid broker reply, outcome unknown".into())
    }
    fn program(&mut self, request: impl FnOnce(u64) -> Request) -> Result<Reply, String> {
        self.send(|serial| request(serial).encode())
    }
    fn send(
        &mut self,
        encode: impl FnOnce(u64) -> sumi_exchange::Result<Vec<u8>>,
    ) -> Result<Reply, String> {
        self.ask(|serial, b| {
            let bytes = encode(serial)?;
            b.get_mut(..bytes.len())
                .ok_or(sumi_exchange::Error::TooLarge)?
                .copy_from_slice(&bytes);
            Ok::<_, sumi_exchange::Error>(bytes.len())
        })
    }
    fn scan(&mut self) -> Result<Vec<Program>, String> {
        match self.program(Request::Scan)? {
            Reply::Catalogue(items) => Ok(items),
            other => Err(failure(other)),
        }
    }
    fn lookup(&mut self, name: &str, home: Option<bool>) -> Result<Program, String> {
        let directory = directory(name)?;
        let rows = self.scan()?;
        if home.is_none() && Program::truncated(&rows) {
            return Err("incomplete catalogue, use --home or --system".into());
        }
        let mut matches = rows
            .into_iter()
            .filter(|p| p.directory == directory && home.is_none_or(|h| h == p.home));
        let p = matches.next().ok_or("installation unavailable")?;
        if matches.next().is_some() {
            return Err("ambiguous installation, use --home or --system".into());
        }
        Ok(p)
    }
    fn action(&mut self, target: Instance, body: Body) -> Result<Reply, String> {
        self.ask(|serial, b| {
            Message {
                serial,
                target,
                body,
            }
            .encode(b)
        })
    }
    fn each(&mut self, mut visit: impl FnMut(Instance, &str, bool, bool)) -> Result<(), String> {
        let mut last = 0;
        loop {
            match self.action(NONE, Body::List(last))? {
                Reply::Answer(a) if a.result == Code::Stale => return Ok(()),
                Reply::Action(Message {
                    target,
                    body:
                        Body::Running {
                            directory,
                            background,
                            ready,
                            ..
                        },
                    ..
                }) => {
                    // So the list always ends.
                    if target.serial <= last {
                        return Err("running list changed".into());
                    }
                    last = target.serial;
                    visit(target, &directory, background, ready);
                }
                other => return Err(failure(other)),
            }
        }
    }
    #[cfg(test)]
    fn execute(&mut self, args: &[String]) -> Result<String, String> {
        self.execute_in(args, None, std::path::Path::new("/"))
    }
    fn execute_in(
        &mut self,
        args: &[String],
        shell_home: Option<&str>,
        cwd: &std::path::Path,
    ) -> Result<String, String> {
        use std::fmt::Write;
        let args = args.iter().map(String::as_str).collect::<Vec<_>>();
        let mut out = String::new();
        match args.as_slice() {
            ["list"] | ["refresh"] => {
                for item in self.scan()? {
                    out.push_str(&describe(&item));
                }
            }
            [verb @ ("install" | "remove"), rest @ ..] => {
                let (home, name) = selection(rest)?;
                // Include broker-only installations such as the boot terminal.
                if *verb == "remove" && home.is_none() && !self.lookup(name, None)?.home {
                    return Err("system removal requires --system".into());
                }
                out = install::manage(*verb == "install", home, name, shell_home, cwd)?;
                // Let the broker observe removal even when identical bytes are
                // immediately reinstalled under the same name.
                self.scan()
                    .map_err(|e| format!("{}, catalogue refresh failed: {e}", out.trim_end()))?;
            }
            [verb @ ("info" | "run"), rest @ ..]
                if *verb == "info" || rest.first().is_some_and(|s| s.starts_with("--")) =>
            {
                let (home, name) = selection(rest)?;
                let p = self.lookup(name, home)?;
                if *verb == "info" {
                    out = describe(&p);
                } else if !p.available {
                    return Err(describe(&p).trim_end().into());
                } else {
                    match self.program(|serial| Request::Open(serial, p.id))? {
                        Reply::Answer(a) if a.result == Code::Handled => {
                            out = format!("{}\n", a.instance)
                        }
                        other => return Err(failure(other)),
                    }
                }
            }
            ["open", name, path] if !path.is_empty() && !name.starts_with("--") => {
                let directory = directory(name)?;
                let file = std::path::Path::new(path).file_name();
                let file = file.and_then(|f| f.to_str()).ok_or("invalid path")?;
                let app = App {
                    origin: None,
                    directory: &directory,
                };
                let answer = self.send(|serial| {
                    File::File {
                        serial,
                        name: file,
                        app: Some(app),
                        mime: None,
                        keep: Keep::No,
                    }
                    .encode()
                })?;
                match answer {
                    Reply::Opened(Opened::Opened { .. }) => (),
                    Reply::Opened(why) => return Err(unopened(&directory, &why)),
                    other => return Err(failure(other)),
                }
            }
            ["list", "--running"] => self.each(|id, name, bg, ready| {
                let _ = writeln!(
                    out,
                    "{} {} {} {}",
                    id.serial,
                    safe(name),
                    if bg { "background" } else { "foreground" },
                    if ready { "ready" } else { "starting" }
                );
            })?,
            [verb @ ("run" | "activate" | "quit"), name, options @ ..] => {
                let directory = directory(name)?;
                let target = match options {
                    [] => 0,
                    ["--instance", id]
                        if *verb != "run" && id.bytes().all(|b| b.is_ascii_digit()) =>
                    {
                        id.parse::<u64>()
                            .ok()
                            .filter(|n| *n != 0)
                            .ok_or("invalid instance ID")?
                    }
                    _ => return Err(USAGE.into()),
                };
                let intent = match *verb {
                    "run" => Intent::Launch,
                    "activate" => Intent::Reopen,
                    _ => Intent::Quit,
                };
                match self.ask(|serial, b| {
                    Open {
                        serial,
                        target,
                        directory: &directory,
                        intent,
                    }
                    .encode(b)
                })? {
                    Reply::Answer(a) if a.result == Code::Handled => {
                        if target != 0 && a.instance != target {
                            return Err("unexpected instance".into());
                        }
                        out = format!("{}\n", a.instance)
                    }
                    // The answer does not say why, but the list of apps does if
                    // something is wrong with this one.
                    Reply::Answer(a) if *verb == "run" && a.result == Code::Denied => {
                        return Err(match self.lookup(name, None) {
                            Ok(p) if !p.available && !p.problem.is_empty() => {
                                format!("{}: {}", safe(&p.directory), safe(&p.problem))
                            }
                            _ => failure(Reply::Answer(a)),
                        });
                    }
                    other => return Err(failure(other)),
                }
            }
            ["actions", name] => {
                let directory = directory(name)?;
                let mut choices = Vec::new();
                self.each(|id, d, _, ready| {
                    if d == directory && ready {
                        choices.push(id)
                    }
                })?;
                let [target] = choices.as_slice() else {
                    return Err("need one ready instance".into());
                };
                for n in 0..=64 {
                    match self.action(*target, Body::Describe(n))? {
                        Reply::Answer(a) if a.result == Code::Unsupported => break,
                        Reply::Action(Message {
                            target: id,
                            body: Body::Description { method, label },
                            ..
                        }) if *target == id => {
                            let _ = writeln!(
                                out,
                                "{} {:?} -> {:?}  {}",
                                method.name,
                                method.arguments,
                                method.result,
                                safe(&label)
                            );
                        }
                        other => return Err(failure(other)),
                    }
                }
            }
            ["send", name, method, rest @ ..] if rest.len() <= MAX_ARGS => {
                let call = Call {
                    name: (*method).into(),
                    arguments: rest.iter().map(|s| value(s)).collect::<Result<_, _>>()?,
                };
                match self.action(
                    NONE,
                    Body::Send {
                        directory: directory(name)?,
                        call,
                    },
                )? {
                    Reply::Action(Message {
                        body: Body::Result(v),
                        ..
                    }) => match v {
                        Value::Unit => (),
                        Value::String(s) => out = format!("{}\n", safe(&s)),
                        Value::Integer(i) => out = format!("{i}\n"),
                        Value::Boolean(b) => out = format!("{b}\n"),
                        Value::Document => return Err("document requires a receiver".into()),
                    },
                    other => return Err(failure(other)),
                }
            }
            ["permissions"] | ["reset", _, _] => {
                let reset = if args.len() == 3 {
                    Some((
                        directory(args[1])?,
                        match args[2] {
                            "overlay" => OVERLAY,
                            "geometry" => GEOMETRY,
                            "desktop" => BACKGROUND,
                            _ => return Err("expected overlay, geometry or desktop".into()),
                        },
                    ))
                } else {
                    None
                };
                let mut identity = None;
                let mut seen: Option<(bool, String)> = None;
                loop {
                    let last = seen.as_ref().map(|(home, directory)| Place {
                        home: *home,
                        directory,
                    });
                    match self.ask(|serial, b| {
                        Query {
                            serial,
                            op: Operation::List(last),
                        }
                        .encode(b)
                    })? {
                        // Only the end marker proves we scanned for every
                        // matching name. A truncated list may hide a duplicate.
                        Reply::Answer(a) if a.result == Code::Stale => break,
                        Reply::Record(bytes) => {
                            let r = Record::decode(&bytes).map_err(|_| "bad record")?;
                            // So the list always ends.
                            if Some(r.place()) <= last {
                                return Err("permission list changed".into());
                            }
                            if let Some((name, _)) = &reset {
                                if name == r.directory && identity.replace(r.identity).is_some() {
                                    return Err("ambiguous installation".into());
                                }
                            } else {
                                let _ = writeln!(
                                    out,
                                    "{} {} allowed={} denied={} live={}",
                                    if r.system { "system" } else { "home" },
                                    safe(r.directory),
                                    scopes(r.allowed),
                                    scopes(r.denied),
                                    scopes(r.live)
                                );
                            }
                            seen = Some((r.place().home, r.directory.into()));
                        }
                        other => return Err(failure(other)),
                    }
                }
                if let Some((_, bits)) = reset {
                    let id = identity.ok_or("installation unavailable")?;
                    match self.ask(|serial, b| {
                        Query {
                            serial,
                            op: Operation::Reset(id, bits),
                        }
                        .encode(b)
                    })? {
                        Reply::Answer(a) if a.result == Code::Reset => (),
                        other => return Err(failure(other)),
                    }
                }
            }
            _ => return Err(USAGE.into()),
        }
        Ok(out)
    }
}
fn failure(reply: Reply) -> String {
    match reply {
        Reply::Answer(a) => format!("{:?}", a.result),
        _ => "unexpected broker reply".into(),
    }
}
/// Why the app did not open the file.
fn unopened(directory: &str, why: &Opened) -> String {
    match why {
        Opened::Missing => {
            format!("there is no {directory} in /applications or ~/applications")
        }
        Opened::Ambiguous(_) => {
            format!("{directory} is in both /applications and ~/applications")
        }
        Opened::Unsupported { kind } | Opened::Nothing { kind } if !kind.is_empty() => {
            format!(
                "{directory} does not open this type of file: {}",
                safe(kind)
            )
        }
        Opened::Unsupported { .. } | Opened::Nothing { .. } | Opened::Unknown => {
            "the type of the file is unknown".into()
        }
        Opened::Broken { reason } => safe(reason),
        Opened::Refused => "this is not allowed, or not now".into(),
        Opened::Expired => "the file or the app did not answer in time".into(),
        Opened::Uncertain => "the app may have opened the file".into(),
        Opened::Busy => "too many files are being opened, try again".into(),
        Opened::Outdated { app } => format!(
            "{} was built with an older SDK and cannot be given a file. Build it again",
            safe(app)
        ),
        Opened::Ended { app } => format!(
            "{} ended before it took the file. It may have crashed, or be too old to be given one",
            safe(app)
        ),
        Opened::Opened { .. } | Opened::Choose { .. } => "unexpected broker reply".into(),
    }
}
// A console Fude can manage files subject to its own namespace
// permissions. It never inherits a desktop launch endpoint.
fn offline(args: &[String], home: Option<&str>, cwd: &std::path::Path) -> Result<String, String> {
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    match args.as_slice() {
        [verb @ ("install" | "remove"), rest @ ..] => {
            let (origin, name) = selection(rest)?;
            install::manage(*verb == "install", origin, name, home, cwd)
        }
        _ => Err("no authorised desktop session".into()),
    }
}
#[cfg(test)]
#[test]
fn offline_management_does_not_grant_desktop_access() {
    let dir = tempfile::tempdir().unwrap();
    for verb in [
        "list",
        "info",
        "refresh",
        "run",
        "activate",
        "quit",
        "actions",
        "permissions",
        "reset",
        "send",
    ] {
        assert_eq!(
            offline(&[verb.to_string()], None, dir.path()).unwrap_err(),
            "no authorised desktop session"
        );
    }
    assert!(offline(&["install".into(), "No.app".into()], None, dir.path()).is_err());
    assert!(
        offline(
            &["remove".into(), "../Other.app".into()],
            dir.path().to_str(),
            dir.path()
        )
        .is_err()
    );
}
/// The channel to appd that Suzuri gave this shell, until appd closes it. The
/// first call takes it. A request of `app` and an offer can use it at once:
/// each is one message, and only a request gets an answer. So starting a
/// program never waits for `app`.
#[cfg(target_os = "sumi")]
pub(crate) fn issuer() -> Option<std::sync::Arc<std::os::sumi::handle::OwnedHandle>> {
    use std::{
        os::sumi::{
            handle::{AsRawHandle, OwnedHandle},
            startup,
        },
        sync::{Arc, OnceLock},
    };
    use sumi_rt::{Handle, SIG_PEER_CLOSED, wait_one};
    static CHANNEL: OnceLock<Option<Arc<OwnedHandle>>> = OnceLock::new();
    let channel = CHANNEL.get_or_init(|| startup::take("app-issuer").map(Arc::new));
    let channel = channel.as_ref()?;
    let closed = wait_one(Handle(channel.as_raw_handle()), SIG_PEER_CLOSED, 0).is_ok();
    (!closed).then(|| channel.clone())
}
#[cfg(target_os = "sumi")]
pub(crate) fn execute(
    args: &[String],
    home: Option<&str>,
    cwd: &std::path::Path,
) -> Result<String, String> {
    use std::{
        os::sumi::handle::{AsRawHandle, IntoRawHandle, OwnedHandle},
        sync::{Arc, Mutex, OnceLock},
    };
    use sumi_rt::{
        Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, channel_read, channel_write,
        deadline_after, handle_close, wait_one,
    };
    struct Issuer {
        channel: Arc<OwnedHandle>,
        serial: u64,
        stamp: Option<sumi_proto::Stamp>,
    }
    static SESSION: OnceLock<Mutex<Option<Issuer>>> = OnceLock::new();
    let mut slot = SESSION
        .get_or_init(|| {
            Mutex::new(issuer().map(|channel| Issuer {
                channel,
                serial: 0,
                stamp: None,
            }))
        })
        .lock()
        .map_err(|_| "session unavailable")?;
    let Some(issuer) = slot.as_mut() else {
        return offline(args, home, cwd);
    };
    let mut document = match args {
        [verb, _, path] if verb == "open" && !path.is_empty() => {
            let input = std::path::Path::new(path);
            let path = if input.has_root() {
                input.to_owned()
            } else {
                cwd.join(input)
            };
            Some(
                std::os::sumi::ns::open(path.to_str().ok_or("invalid path")?, 0)
                    .map_err(|_| "cannot open file")?,
            )
        }
        _ => None,
    };
    let mut failed = false;
    let mut client = Client {
        serial: issuer.serial,
        exchange: |bytes: &[u8]| -> Result<Vec<u8>, String> {
            failed = true;
            let h = Handle(issuer.channel.as_raw_handle());
            if let Some(file) = document.take() {
                if File::decode(bytes, 1).is_err() {
                    return Err("invalid document request".into());
                }
                channel_write(h, bytes, &[Handle(file.as_raw_handle())])
                    .map_err(|_| "cannot send document")?;
                let _ = file.into_raw_handle();
            } else {
                channel_write(h, bytes, &[]).map_err(|_| "cannot send to desktop")?;
            }
            let unknown = "desktop connection lost, outcome unknown";
            wait_one(
                h,
                SIG_READABLE | SIG_PEER_CLOSED,
                deadline_after(sumi_exchange::open::PATIENCE),
            )
            .map_err(|_| unknown)?;
            let mut b = vec![
                0;
                MAX.max(sumi_exchange::program::MAX)
                    .max(sumi_exchange::open::ANSWER_MAX)
            ];
            let mut info = MsgInfo::default();
            let mut handles = [Handle(0)];
            channel_read(h, &mut b, &mut handles, &mut info).map_err(|_| unknown)?;
            if info.handles == 1 {
                let _ = handle_close(handles[0]);
            }
            if info.stamp.pid == 0 || issuer.stamp.is_some_and(|s| s != info.stamp) {
                return Err("desktop session changed".into());
            }
            issuer.stamp = Some(info.stamp);
            failed = false;
            if info.handles != 0 {
                return Err("document results require a file receiver".into());
            }
            b.truncate(info.bytes as usize);
            Ok(b)
        },
    };
    let result = client.execute_in(args, home, cwd);
    issuer.serial = client.serial;
    if failed {
        // `app` cannot know which answer comes next, so it stops here. The
        // channel stays open for offers, which have no answer.
        *slot = None
    }
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    fn words(s: &[&str]) -> Vec<String> {
        s.iter().map(|s| s.to_string()).collect()
    }
    use sumi_proto::app::permissions::{Identity, SIZE};

    const GLAZE: Identity = Identity {
        installation: [31; 32],
        code: [57; 32],
    };
    const GLAZE_AT: Place = Place {
        home: true,
        directory: "Glaze.app",
    };

    fn permission_record(
        serial: u64,
        directory: &str,
        id: Identity,
        system: bool,
        rights: (u16, u16, u16),
    ) -> Vec<u8> {
        let mut b = vec![0; SIZE];
        let n = Record {
            serial,
            directory,
            identity: id,
            system,
            allowed: rights.0,
            denied: rights.1,
            live: rights.2,
        }
        .encode(&mut b)
        .unwrap();
        b.truncate(n);
        b
    }

    fn answer(serial: u64, result: Code) -> Vec<u8> {
        let mut b = vec![0; SIZE];
        let n = Answer {
            serial,
            instance: 0,
            result,
        }
        .encode(&mut b)
        .unwrap();
        b.truncate(n);
        b
    }

    #[test]
    fn permission_rows_distinguish_remembered_decisions_from_live_grants() {
        let both = GEOMETRY | BACKGROUND;
        for (rights, expected) in [
            ((0, both, 0), "allowed=- denied=geometry,desktop live=-"),
            (
                (both, 0, both),
                "allowed=geometry,desktop denied=- live=geometry,desktop",
            ),
            (
                (BACKGROUND, 0, BACKGROUND),
                "allowed=desktop denied=- live=desktop",
            ),
            ((BACKGROUND, 0, 0), "allowed=desktop denied=- live=-"),
            ((both, 0, 0), "allowed=geometry,desktop denied=- live=-"),
            ((0, 0, 0), "allowed=- denied=- live=-"),
        ] {
            let mut c = Client {
                serial: 0,
                exchange: |bytes: &[u8]| {
                    let q = Query::decode(bytes).unwrap();
                    Ok(match q.op {
                        Operation::List(None) => {
                            permission_record(q.serial, "Glaze.app", GLAZE, false, rights)
                        }
                        Operation::List(Some(_)) => answer(q.serial, Code::Stale),
                        _ => panic!("unexpected permission query"),
                    })
                },
            };
            assert_eq!(
                c.execute(&words(&["permissions"])).unwrap(),
                format!("home Glaze.app {expected}\n")
            );
        }
    }

    #[test]
    fn reset_uses_exact_installation_code_and_single_scope_without_retry() {
        for (scope, bit, result) in [
            ("geometry", GEOMETRY, Code::Reset),
            ("desktop", BACKGROUND, Code::Reset),
            ("overlay", OVERLAY, Code::Stale),
        ] {
            let mut c = Client {
                serial: 0,
                exchange: |bytes: &[u8]| {
                    let q = Query::decode(bytes).unwrap();
                    Ok(match (q.serial, q.op) {
                        (1, Operation::List(None)) => {
                            permission_record(1, "Glaze.app", GLAZE, false, (0, bit, 0))
                        }
                        (2, Operation::List(Some(GLAZE_AT))) => permission_record(
                            2,
                            "Other.app",
                            Identity {
                                installation: [12; 32],
                                code: [13; 32],
                            },
                            false,
                            (bit, 0, 0),
                        ),
                        (3, Operation::List(Some(_))) => answer(3, Code::Stale),
                        (4, Operation::Reset(id, mask)) => {
                            assert_eq!((id, mask), (GLAZE, bit));
                            answer(4, result)
                        }
                        _ => panic!("unexpected query or fallback"),
                    })
                },
            };
            let reply = c.execute(&words(&["reset", "Glaze", scope]));
            assert_eq!(c.serial, 4);
            if result == Code::Reset {
                assert_eq!(reply, Ok(String::new()));
            } else {
                assert_eq!(reply, Err("Stale".into()));
            }
        }
    }

    #[test]
    fn reset_rejects_stale_records_duplicate_names_and_missing_targets() {
        for (name, second, serial, error) in [
            (
                "Glaze.app",
                "Other.app",
                1,
                "invalid broker reply, outcome unknown",
            ),
            ("Other.app", "Sketch.app", 2, "installation unavailable"),
            ("Glaze.app", "Glaze.app", 2, "ambiguous installation"),
        ] {
            let mut c = Client {
                serial: 0,
                exchange: |bytes: &[u8]| {
                    let q = Query::decode(bytes).unwrap();
                    Ok(match q.op {
                        Operation::List(None) => {
                            permission_record(q.serial, name, GLAZE, true, (0, 0, 0))
                        }
                        Operation::List(Some(last)) if !last.home => permission_record(
                            serial,
                            second,
                            Identity {
                                installation: [12; 32],
                                ..GLAZE
                            },
                            false,
                            (0, 0, 0),
                        ),
                        Operation::List(_) => answer(q.serial, Code::Stale),
                        _ => panic!("unexpected reset"),
                    })
                },
            };
            assert_eq!(
                c.execute(&words(&["reset", "Glaze", "geometry"])),
                Err(error.into())
            );
        }
    }

    /// A list that is not complete could hide a second app of the same name.
    #[test]
    fn reset_requires_a_complete_permission_list() {
        for second in ["App.app", "Aaa.app"] {
            let mut c = Client {
                serial: 0,
                exchange: |bytes: &[u8]| {
                    let q = Query::decode(bytes).unwrap();
                    let name = match q.op {
                        Operation::List(None) => "App.app",
                        Operation::List(Some(_)) => second,
                        _ => panic!("reset on an incomplete list"),
                    };
                    Ok(permission_record(q.serial, name, GLAZE, false, (0, 0, 0)))
                },
            };
            assert_eq!(
                c.execute(&words(&["reset", "App", "geometry"])),
                Err("permission list changed".into())
            );
        }
    }

    #[test]
    fn the_permission_list_misses_nothing_when_an_app_goes() {
        let mut apps = vec![(false, "Snow.app"), (true, "Glaze.app"), (true, "Snow.app")];
        let mut c = Client {
            serial: 0,
            exchange: |bytes: &[u8]| {
                let q = Query::decode(bytes).unwrap();
                let Operation::List(last) = q.op else {
                    panic!("reset although two apps have the name")
                };
                if q.serial == 3 {
                    apps.retain(|app| *app != (true, "Glaze.app"));
                }
                let place = |&(home, directory)| Place { home, directory };
                let next = apps.iter().map(place).find(|p| Some(*p) > last);
                Ok(match next {
                    Some(p) => permission_record(q.serial, p.directory, GLAZE, !p.home, (0, 0, 0)),
                    None => answer(q.serial, Code::Stale),
                })
            },
        };
        assert_eq!(
            c.execute(&words(&["reset", "Snow", "geometry"])),
            Err("ambiguous installation".into())
        );
    }

    #[test]
    fn typed_arguments_are_data_and_text_cannot_control_the_terminal() {
        let mut c = Client {
            serial: 13,
            exchange: |b: &[u8]| {
                let m = Message::decode(b, 0).unwrap();
                assert_eq!(m.serial, 14);
                assert_eq!(m.target, NONE);
                assert_eq!(
                    m.body,
                    Body::Send {
                        directory: "Meter.app".into(),
                        call: Call {
                            name: "mix".into(),
                            arguments: vec![
                                Value::Integer(-7),
                                Value::Boolean(true),
                                Value::String("42".into()),
                                Value::String("$(run)".into())
                            ]
                        }
                    }
                );
                let mut b = vec![0; MAX];
                let n = Message {
                    serial: m.serial,
                    target: Instance {
                        session: 1,
                        serial: 9,
                    },
                    body: Body::Result(Value::String("\x1b[2J\n".into())),
                }
                .encode(&mut b)
                .unwrap();
                b.truncate(n);
                Ok(b)
            },
        };
        let s = c
            .execute(&words(&[
                "send", "Meter", "mix", "-7", "true", "str=42", "$(run)",
            ]))
            .unwrap();
        assert_eq!(s, "\\u{1b}[2J\\n\n");
    }
    /// `appd` only answers that it refused. Its list of apps says why.
    #[test]
    fn an_app_that_cannot_start_says_what_is_wrong_with_it() {
        let row = |available, problem: &str| Program {
            id: 1,
            title: "Edit.app".into(),
            bundle: if available { "org.sumi.edit" } else { "" }.into(),
            directory: "Edit.app".into(),
            available,
            home: true,
            problem: problem.into(),
        };
        let run = |refusal, rows: Option<Vec<Program>>| {
            let mut c = Client {
                serial: 0,
                exchange: |b: &[u8]| {
                    if let Ok(q) = Open::decode(b, 0) {
                        return Ok(answer(q.serial, refusal));
                    }
                    let Ok(Request::Scan(serial)) = Request::decode(b) else {
                        panic!("unexpected request")
                    };
                    Ok(match rows.clone() {
                        Some(rows) => Request::List(serial, rows).encode().unwrap(),
                        None => answer(serial, Code::Denied),
                    })
                },
            };
            c.execute(&words(&["run", "Edit"])).unwrap_err()
        };
        let problem = "Check code, libraries and icon";
        let broken = Some(vec![row(false, problem)]);
        assert_eq!(
            run(Code::Denied, broken.clone()),
            format!("Edit.app: {problem}")
        );
        // Refused for another reason: the user said no, or the screen is locked.
        assert_eq!(run(Code::Denied, Some(vec![row(true, "")])), "Denied");
        assert_eq!(run(Code::Denied, None), "Denied");
        assert_eq!(run(Code::Busy, broken), "Busy");
    }
    #[test]
    fn invalid_commands_send_nothing() {
        let mut c = Client {
            serial: 0,
            exchange: |_: &[u8]| panic!("unexpected message"),
        };
        for args in [
            &["run", "../bad"][..],
            &["run", "Notes", "--instance", "8"],
            &["activate", "Notes", "--instance", "0"],
            &["quit", "Notes", "--instance", "-1"],
            &["quit", "Notes", "--instance", "18446744073709551616"],
            &["reset", "Notes", "all"],
            &["send", "A", "Bad"],
            &["send", "A", "open", "9223372036854775808"],
            &["send", "A", "open", &"a".repeat(4097)],
        ] {
            assert!(c.execute(&words(args)).is_err());
        }
    }
    #[test]
    fn opening_a_file_sends_its_name_and_one_handle_but_no_folder() {
        for path in ["/secret/notes.txt", "secret/notes.txt", "notes.txt"] {
            let mut c = Client {
                serial: 4,
                exchange: |bytes: &[u8]| {
                    assert!(File::decode(bytes, 0).is_err());
                    let expected = File::File {
                        serial: 5,
                        name: "notes.txt",
                        app: Some(App {
                            origin: None,
                            directory: "Edit.app",
                        }),
                        mime: None,
                        keep: Keep::No,
                    };
                    assert_eq!(File::decode(bytes, 1), Ok(expected));
                    assert!(!bytes.windows(6).any(|s| s == b"secret"));
                    let answer = Opened::Opened {
                        app: "Edit".into(),
                        unsaved: None,
                    };
                    Ok(answer.encode(5).unwrap())
                },
            };
            let done = c.execute(&words(&["open", "Edit", path]));
            assert_eq!(done, Ok(String::new()));
        }
    }
    #[test]
    fn every_reason_why_a_file_was_not_opened_is_told_safely() {
        use sumi_exchange::open::{Choice, Origin, Place};
        let bad = || "\x1b[2J".to_owned();
        let place = || Place {
            origin: Origin::Home,
            directory: "Edit.app".into(),
        };
        let choice = Choice {
            place: place(),
            name: bad(),
            mime: "text/plain".into(),
        };
        for (answer, expected) in [
            (Opened::Missing, "no Edit.app"),
            (Opened::Ambiguous(vec![place()]), "both"),
            (Opened::Unsupported { kind: bad() }, "\\u{1b}[2J"),
            (
                Opened::Unsupported {
                    kind: String::new(),
                },
                "unknown",
            ),
            (Opened::Nothing { kind: bad() }, "\\u{1b}[2J"),
            (Opened::Unknown, "unknown"),
            (Opened::Broken { reason: bad() }, "\\u{1b}[2J"),
            (Opened::Refused, "not allowed"),
            (Opened::Expired, "in time"),
            (Opened::Uncertain, "may have"),
            (Opened::Busy, "too many"),
            (Opened::Outdated { app: bad() }, "older SDK"),
            (Opened::Ended { app: bad() }, "ended before"),
            (
                Opened::Choose {
                    apps: vec![choice],
                    more: false,
                    unsaved: None,
                },
                "unexpected",
            ),
        ] {
            let mut c = Client {
                serial: 0,
                exchange: |_: &[u8]| Ok(answer.encode(1).unwrap()),
            };
            let why = c.execute(&words(&["open", "Edit", "a.txt"])).unwrap_err();
            assert!(why.contains(expected), "{answer:?}: {why}");
            assert!(!why.contains('\x1b'), "{why:?}");
        }
        // The answer to another request says nothing about this one.
        let mut c = Client {
            serial: 0,
            exchange: |_: &[u8]| Ok(Opened::Busy.encode(2).unwrap()),
        };
        let why = c.execute(&words(&["open", "Edit", "a.txt"])).unwrap_err();
        assert!(why.contains("unknown"), "{why}");
    }
    #[test]
    fn the_default_app_is_no_longer_set_here() {
        let mut c = Client {
            serial: 0,
            exchange: |_: &[u8]| panic!("unexpected message"),
        };
        for args in [
            &["default", "text/plain", "Edit"][..],
            &["default", "text/plain", "--clear"],
            &["open", "--default", "text/plain", "/secret"],
            &["open", "Edit", "/"],
        ] {
            assert!(c.execute(&words(args)).is_err());
        }
        assert!(!USAGE.contains("default"));
    }
    /// The apps 2 to 4 run. `ends` ends before the answer to this look.
    fn changing(ends: (u64, u64)) -> impl FnMut(&[u8]) -> Result<Vec<u8>, String> {
        let mut apps = vec![(2, "Meter.app"), (3, "Edit.app"), (4, "Edit.app")];
        move |bytes| {
            let q = Message::decode(bytes, 0).unwrap();
            let Body::List(after) = q.body else {
                panic!("{:?} was sent", q.body)
            };
            if q.serial == ends.0 {
                apps.retain(|(n, _)| *n != ends.1);
            }
            let Some((n, name)) = apps.iter().find(|(n, _)| *n > after) else {
                return Ok(answer(q.serial, Code::Stale));
            };
            Ok(listed(q.serial, *n, name))
        }
    }
    fn listed(serial: u64, number: u64, name: &str) -> Vec<u8> {
        let mut b = vec![0; MAX];
        let target = Instance {
            session: 1,
            serial: number,
        };
        let body = Body::Running {
            directory: name.into(),
            home: false,
            background: false,
            ready: true,
        };
        let m = Message {
            serial,
            target,
            body,
        };
        let n = m.encode(&mut b).unwrap();
        b.truncate(n);
        b
    }
    #[test]
    fn the_running_list_misses_nothing_when_an_app_ends() {
        let row = |(n, name)| format!("{n} {name} foreground ready\n");
        let all = [(2, "Meter.app"), (3, "Edit.app"), (4, "Edit.app")].map(row);
        for (ends, expected) in [
            ((9, 9), all.concat()),
            ((2, 2), all.concat()),
            ((3, 2), all.concat()),
            ((2, 3), [&*all[0], &*all[2]].concat()),
        ] {
            let mut c = Client {
                serial: 0,
                exchange: changing(ends),
            };
            assert_eq!(c.execute(&words(&["list", "--running"])).unwrap(), expected);
        }
        // Both copies of Edit are seen, although Meter ends.
        let mut c = Client {
            serial: 0,
            exchange: changing((2, 2)),
        };
        let error = c.execute(&words(&["actions", "Edit"])).unwrap_err();
        assert_eq!(error, "need one ready instance");
    }
    #[test]
    fn a_running_list_always_ends() {
        let mut c = Client {
            serial: 0,
            exchange: |bytes: &[u8]| {
                let q = Message::decode(bytes, 0).unwrap();
                assert!(q.serial <= 2);
                Ok(listed(q.serial, 5, "Edit.app"))
            },
        };
        let error = c.execute(&words(&["list", "--running"])).unwrap_err();
        assert_eq!(error, "running list changed");
    }
    #[test]
    fn explicit_activation_and_quit_use_the_requested_instance() {
        for (verb, intent) in [("activate", Intent::Reopen), ("quit", Intent::Quit)] {
            let mut c = Client {
                serial: 0,
                exchange: |bytes: &[u8]| {
                    let q = Open::decode(bytes, 0).unwrap();
                    assert_eq!((q.directory, q.intent, q.target), ("Notes.app", intent, 19));
                    let mut reply = vec![0; 64];
                    let n = Answer {
                        serial: q.serial,
                        instance: 19,
                        result: Code::Handled,
                    }
                    .encode(&mut reply)
                    .unwrap();
                    reply.truncate(n);
                    Ok(reply)
                },
            };
            assert_eq!(
                c.execute(&words(&[verb, "Notes", "--instance", "19"]))
                    .unwrap(),
                "19\n"
            );
        }
    }
    #[test]
    fn uncertain_results_are_never_retried() {
        let mut c = Client {
            serial: 0,
            exchange: |b: &[u8]| {
                let o = Open::decode(b, 0).unwrap();
                assert_eq!(o.intent, Intent::Reopen);
                assert_eq!(o.serial, 1);
                let mut buf = vec![0; MAX];
                let n = Answer {
                    serial: 1,
                    instance: 2,
                    result: Code::Uncertain,
                }
                .encode(&mut buf)
                .unwrap();
                buf.truncate(n);
                Ok(buf)
            },
        };
        assert_eq!(
            c.execute(&words(&["activate", "A.app"])),
            Err("Uncertain".into())
        );
        assert_eq!(c.serial, 1);
    }

    #[test]
    fn catalogue_disambiguates_origin_and_uses_the_fresh_key() {
        let mut c = Client {
            serial: 0,
            exchange: |bytes: &[u8]| match Request::decode(bytes).unwrap() {
                Request::Scan(n) => {
                    let mut p = Program {
                        id: n * 10,
                        title: "Clock".into(),
                        directory: "Clock.app".into(),
                        bundle: "test.clock".into(),
                        home: false,
                        available: true,
                        problem: String::new(),
                    };
                    let system = p.clone();
                    p.id += 1;
                    p.home = true;
                    p.available = false;
                    p.problem = "missing executable".into();
                    Ok(Request::List(n, vec![system, p]).encode().unwrap())
                }
                Request::Open(6, 50) => {
                    let mut reply = vec![0; 64];
                    let n = Answer {
                        serial: 6,
                        instance: 42,
                        result: Code::Handled,
                    }
                    .encode(&mut reply)
                    .unwrap();
                    reply.truncate(n);
                    Ok(reply)
                }
                other => panic!("unexpected request {other:?}"),
            },
        };
        let list = c.execute(&words(&["list"])).unwrap();
        assert_eq!(
            list,
            "system Clock.app test.clock Clock ready\nhome Clock.app test.clock Clock missing executable\n"
        );
        assert_eq!(c.execute(&words(&["refresh"])).unwrap(), list);
        assert!(
            c.execute(&words(&["info", "Clock"]))
                .unwrap_err()
                .contains("ambiguous")
        );
        assert!(
            c.execute(&words(&["run", "--home", "Clock"]))
                .unwrap_err()
                .contains("missing executable")
        );
        assert_eq!(
            c.execute(&words(&["run", "--system", "Clock"])).unwrap(),
            "42\n"
        );
        assert_eq!(c.serial, 6);
    }

    #[test]
    fn bare_lookups_never_assume_a_hidden_duplicate_is_absent() {
        let mut c = Client {
            serial: 0,
            exchange: |bytes: &[u8]| {
                let Request::Scan(n) = Request::decode(bytes).unwrap() else {
                    panic!()
                };
                let p = Program {
                    id: 1,
                    title: "Clock".into(),
                    directory: "Clock.app".into(),
                    home: true,
                    bundle: "test.clock".into(),
                    available: true,
                    problem: String::new(),
                };
                let mut other = Program {
                    id: 2,
                    home: false,
                    ..p.clone()
                };
                if n > 1 {
                    other.directory = "Omitted.app".into();
                    other.available = false;
                    other.problem = Program::OVERFLOW.into();
                }
                Ok(Request::List(n, vec![p, other]).encode().unwrap())
            },
        };
        assert!(
            c.execute(&words(&["remove", "Clock"]))
                .unwrap_err()
                .contains("ambiguous")
        );
        for verb in ["info", "remove"] {
            assert!(
                c.execute(&words(&[verb, "Clock"]))
                    .unwrap_err()
                    .contains("incomplete catalogue")
            );
        }
        assert!(
            c.execute(&words(&["info", "--home", "Clock"]))
                .unwrap()
                .starts_with("home Clock.app")
        );
    }

    #[test]
    fn catalogue_rejects_stale_replies() {
        let mut c = Client {
            serial: 3,
            exchange: |_: &[u8]| Ok(Request::List(3, vec![]).encode().unwrap()),
        };
        assert!(c.execute(&words(&["list"])).is_err());
        assert_eq!(c.serial, 4);
    }
}
