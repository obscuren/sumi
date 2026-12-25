//! Isolated issuer. Stage the distribution manifest and the boot executable
//! together, pin the actual code and start two independent application jobs.
use super::*;
mod binding;
mod siblings;
use std::os::sumi::handle::{IntoRawHandle, OwnedHandle};
use sumi_exchange::{
    Peer,
    transfer::{Format, Gesture, Operation, Payload, Session as Transfers, Slot},
    wire::{Message, channel},
};
use sumi_proto::window::admission::Purpose;
use sumi_rt::channel_create;

type Check<T> = Result<T, String>;
/// Holds memory until Enter. It runs twice at once, since Fude gives a pipeline
/// no more than half of the shell's 4096 pages: `./hold 2 &` and `./hold`. The
/// marker says which step failed.
const HOLD: &str = r#"#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
static int say(const char *file, const char *text) {
    FILE *f = fopen(file, "w");
    if (!f || fputs(text, f) < 0 || fclose(f)) {
        perror(file);
        return 1;
    }
    return 0;
}
static int hear(const char *file, char *text, int size, int seconds) {
    struct timespec step = { 0, 50 * 1000 * 1000 };
    for (int i = 0; i < seconds * 20; i++) {
        FILE *f = fopen(file, "r");
        char *line = f ? fgets(text, size, f) : 0;
        if (f) fclose(f);
        if (line) return 1;
        nanosleep(&step, 0);
    }
    return 0;
}
int main(int argc, char **argv) {
    char text[80] = "";
    const char *mine = argc > 1 ? "/tmp/half" : "/tmp/held";
    size_t n = 5 << 20;
    char *p = malloc(n);
    if (!p) {
        say(mine, "malloc failed");
        return 1;
    }
    memset(p, 1, n);
    if (argc > 1) return say(mine, "ok") || !hear("/tmp/enough", text, sizeof text, 60);
    if (!hear("/tmp/half", text, sizeof text, 15)) strcpy(text, "nothing from the other one");
    if (say(mine, text) || strcmp(text, "ok")) return 1;
    getchar();
    return say("/tmp/enough", "ok") || p[n - 1] != 1;
}
"#;
fn until() -> u64 {
    deadline_after(30_000_000_000)
}
struct App {
    issuer: Option<OwnedHandle>,
    child: ChildJob,
    channel: OwnedHandle,
    generation: u64,
}
impl App {
    fn send(&self, m: Message) -> Check<()> {
        channel::send(raw(&self.channel), &m).map_err(err)
    }
    fn recv(&self) -> Check<(Peer, Message)> {
        let (stamp, m) = channel::receive(raw(&self.channel), None, until()).map_err(err)?;
        let peer =
            appd::exchange::authenticate(self.generation, self.child.owner, &stamp).map_err(err)?;
        Ok((peer, m))
    }
    fn physical(&self, purpose: Purpose) -> Check<Peer> {
        let (peer, Message::Input(q)) = self.recv()? else {
            return Err("missing gesture".into());
        };
        require(q.purpose == purpose)?;
        self.child.exchange(q, until()).map_err(err)?;
        require(self.child.exchange(q, until()).is_err())?;
        Ok(peer)
    }
}
struct Login {
    parent: Handle,
    view: Handle,
    generation: u64,
    root: OwnedHandle,
    entry: sumi_bundle::catalogue::Entry,
    registry: Registry,
    installation: sumi_bundle::installation::Record,
    broker: Broker,
}
impl Login {
    fn start(&mut self, home: &str) -> Check<App> {
        self.open(home, None, false)
    }
    fn open(&mut self, home: &str, line: Option<&str>, enable_direct: bool) -> Check<App> {
        let draft = line
            .map(appd::terminal::prepare_draft)
            .transpose()
            .map_err(err)?;
        let r = &self.installation;
        let program = appd::terminal::pin(raw(&self.root), &self.entry, &self.registry, r, until())
            .map_err(err)?;
        let profile = Profile {
            installation: r.installation,
            multiple: true,
            document: false,
            background: false,
        };
        let ticket = self
            .broker
            .submit(profile, None, Intent::Launch, clock_get(), until(), None)
            .map_err(|(e, _)| err(e))?;
        fs::create_dir(home).map_err(err)?;
        fs::set_permissions(home, fs::Permissions::from_mode(0o700)).map_err(err)?;
        let borrower = format!("{home}/borrowtest");
        fs::write(&borrower, fs::read("/boot/bin/borrowtest").map_err(err)?).map_err(err)?;
        fs::set_permissions(&borrower, fs::Permissions::from_mode(0o755)).map_err(err)?;
        let private = own(
            ns::open(self.view, home, sumi_proto::dir::DIRECTORY, until())
                .map_err(err)?
                .0,
        );
        // Give Fude the machine name without exposing the supervisor or
        // test configuration tree. Only this read-only directory is mounted.
        let settings = format!("{home}-etc");
        fs::create_dir(&settings).map_err(err)?;
        let config =
            sumi_config::console::load(fs::read(sumi_config::console::PATH).map_err(err)).0;
        fs::write(
            format!("{settings}/console.conf"),
            format!("hostname = {}\n", config.hostname),
        )
        .map_err(err)?;
        let etc = own(
            ns::open(self.view, &settings, sumi_proto::dir::DIRECTORY, until())
                .map_err(err)?
                .0,
        );
        crate::files::confine(raw(&etc), sumi_proto::dir::Access::ReadOnly, until())
            .map_err(err)?;
        let quota = quota_create(64).map_err(err)?;
        if enable_direct {
            for (file, bytes) in [
                (
                    "hello.c",
                    include_bytes!("../../../../user/c/window/hello.c").as_slice(),
                ),
                (
                    "check.c",
                    include_bytes!("../../../../user/c/window/check.c").as_slice(),
                ),
                ("hold.c", HOLD.as_bytes()),
            ] {
                fs::write(format!("{home}/{file}"), bytes).map_err(err)?;
            }
            let out = format!("{home}/rusthello");
            fs::write(&out, fs::read("/boot/bin/windowhello").map_err(err)?).map_err(err)?;
            fs::set_permissions(&out, fs::Permissions::from_mode(0o755)).map_err(err)?;
        }
        let narrow = own(ns::derive(
            self.view,
            if enable_direct {
                &["/bin", "/sys"]
            } else {
                &["/bin"]
            },
            &[
                ("/tmp", Handle(private.into_raw_handle())),
                ("/etc", Handle(etc.into_raw_handle())),
            ],
            quota,
            until(),
        )
        .map_err(err)?);
        let (a, b) = channel_create().map_err(err)?;
        let channel = own(a);
        let (issuer, direct) = if enable_direct {
            let (tx, rx) = channel_create().map_err(err)?;
            (Some(own(tx)), Some(own(rx)))
        } else {
            (None, None)
        };
        let role = Terminal {
            shortcut: None,
            commands: None,
            placement: None,
            draft,
            direct,
            exchange: own(b),
            user: "root".into(),
            home: "/tmp".into(),
            zone: config.timezone.to_string(),
        };
        let child = ChildJob::spawn(
            self.parent,
            program,
            "/applications/Suzuri.app/bin/suzuri",
            narrow,
            Some((self.view, 0)),
            ticket,
            &mut self.broker,
            Some(role),
        )
        .map_err(|e| format!("terminal job {e:?}"))?;
        let app = App {
            issuer,
            child,
            channel,
            generation: self.generation,
        };
        app.send(Message::Start(self.generation))?;
        // Suzuri says at once that it can be asked what is in its window.
        require(app.recv()?.1 == Message::Describes)?;
        app.child
            .receive(&mut self.broker, until())
            .map_err(|e| format!("Suzuri readiness {e:?}"))?;
        require(app.child.deliver(&mut self.broker).map_err(err)?)?;
        app.child.receive(&mut self.broker, until()).map_err(err)?;
        require(self.broker.take(ticket.id) == Some(Outcome::Replied(Reply::Handled)))?;
        Ok(app)
    }
}
fn written(home: &str, name: &str, expected: &str) -> Check<()> {
    let path = format!("{home}/{name}");
    let deadline = until();
    loop {
        if let Ok(bytes) = fs::read(&path)
            && !bytes.is_empty()
        {
            if bytes != expected.as_bytes() {
                let start = String::from_utf8_lossy(&bytes[..bytes.len().min(60)]);
                return Err(format!(
                    "wrong {name} marker length {}: {start:?}",
                    bytes.len()
                ));
            }
            return Ok(());
        }
        if clock_get() >= deadline {
            return Err(format!("missing {name} marker"));
        }
        std::thread::sleep(std::time::Duration::from_millis(40))
    }
}
pub fn run(log: Handle, view: Handle, parent: Handle) -> Check<()> {
    let generation = clock_get().max(1);
    let path = format!("/tmp/terminal-{generation}");
    let dir = format!("{path}/Suzuri.app");
    let home1 = format!("{path}/one");
    let home2 = format!("{path}/two");
    drop(own(ns::open_wait(view, "/tmp", 0, until()).map_err(err)?.0));
    fs::create_dir(&path).map_err(err)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).map_err(err)?;
    binding::check(log, view, parent, &path)?;
    fs::create_dir(&dir).map_err(err)?;
    fs::create_dir(format!("{dir}/bin")).map_err(err)?;
    fs::write(
        format!("{dir}/app.toml"),
        include_bytes!("../../../suzuri/Suzuri.app/app.toml"),
    )
    .map_err(err)?;
    let exe = format!("{dir}/bin/suzuri");
    fs::write(&exe, fs::read("/boot/bin/suzuri").map_err(err)?).map_err(err)?;
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).map_err(err)?;
    let root = own(ns::open(view, &path, 0, until()).map_err(err)?.0);
    let mut catalogue = Catalogue::default();
    catalogue
        .scan(Origin::System, raw(&root), until())
        .map_err(err)?;
    let entry = catalogue
        .get(&Location::new(Origin::System, "Suzuri.app").map_err(err)?)
        .map_err(err)?
        .clone();
    entry.manifest.supported(&[]).map_err(err)?;
    let code = pin_static(raw(&root), &entry, 4 << 20, until()).map_err(err)?;
    let mut ns = [0; 32];
    ns[..8].copy_from_slice(&generation.to_le_bytes());
    let mut registry = Registry::new(0, ns).map_err(err)?;
    registry.install(&entry, &code).map_err(err)?;
    let installation = registry
        .get(&entry.location)
        .ok_or("installation absent")?
        .clone();
    drop(code);
    let broker = Broker::new(generation, 0).map_err(err)?;
    let mut login = Login {
        view,
        parent,
        generation,
        root,
        entry,
        registry,
        installation,
        broker,
    };
    let mut clipboard = Transfers::new(generation, 0).map_err(err)?;
    let _ = debug_write(log, "Suzuri.app pinned");
    let first = login.start(&home1)?;
    let _ = debug_format(
        log,
        format_args!(
            "first Suzuri ready pid={} frames={}",
            first.child.owner.pid,
            first.child.frames().map_err(err)?
        ),
    );
    written(&home1, "first", "one\n")?;
    let _ = debug_write(log, "first shell wrote one");
    written(&home1, "interrupted", "ok\n")?;
    require(!std::path::Path::new(&format!("{home1}/completed")).exists())?;
    let _ = debug_write(log, "shell resumed after interruption");
    let src = first.physical(Purpose::Copy)?;
    let o = clipboard
        .offer(src, Slot::Clipboard, vec![Format::Text], false)
        .map_err(err)?;
    first.send(Message::Offered(o.serial))?;
    let _ = debug_write(log, "terminal offered selection");
    let second = login.start(&home2)?;
    require(
        first.child.owner.app != second.child.owner.app
            && first.child.instance != second.child.instance,
    )?;
    let _ = debug_format(
        log,
        format_args!(
            "second Suzuri ready pid={} frames={}",
            second.child.owner.pid,
            second.child.frames().map_err(err)?
        ),
    );
    let dst = second.physical(Purpose::Paste)?;
    clipboard
        .gesture(dst, Gesture::Paste, clock_get())
        .map_err(err)?;
    let t = clipboard
        .request(dst, o, Format::Text, Operation::Copy, clock_get())
        .map_err(err)?;
    require(clipboard.fetch(t).map_err(err)?.0 == src)?;
    first.send(Message::Fetch(t.serial))?;
    let (sender, Message::Data(id, s)) = first.recv()? else {
        return Err("source refused".into());
    };
    require(sender == src && id == t.serial)?;
    let delivery = clipboard
        .deliver(src, t, Payload::<()>::Bytes(s.into_bytes()), clock_get())
        .map_err(err)?;
    require(delivery.destination == dst)?;
    let Payload::Bytes(bytes) = delivery.payload else {
        return Err("type".into());
    };
    second.send(Message::Insert(id, String::from_utf8(bytes).map_err(err)?))?;
    require(second.recv()? == (dst, Message::Accepted(id)))?;
    clipboard.finish(dst, t, true, clock_get()).map_err(err)?;
    let _ = debug_write(log, "second terminal accepted selection");
    written(&home2, "second", "suminine\n")?;
    require(!std::path::Path::new(&format!("{home1}/second")).exists())?;
    let _ = debug_write(log, "second shell wrote suminine");
    for step in ["presenting", "lost", "regained", "stuck"] {
        written(&home2, &format!("borrow-{step}"), "ok")?;
        let used = sumi_rt::job_usage(parent).map_err(err)?;
        let _ = debug_format(
            log,
            format_args!(
                "borrower {step} job={} aggregate={} kernel={}",
                second.child.frames().map_err(err)?,
                used.frames,
                used.kernel_bytes
            ),
        );
    }
    written(&home1, "unaffected", "alive\n")?;
    let _ = debug_write(log, "other terminal still responsive");
    written(&home2, "size", "resized\n")?;
    let _ = debug_format(
        log,
        format_args!(
            "resized shell wrote marker frames={}",
            second.child.frames().map_err(err)?
        ),
    );
    second
        .child
        .finish(&mut login.broker, until())
        .map_err(|e| format!("second drain {e:?}"))?;
    let _ = debug_write(log, "second Suzuri drained");
    written(&home1, "return", "back\n")?;
    // Typed for the second one, right after its `exit`.
    if std::path::Path::new(&format!("{home1}/hole")).exists() {
        let why = "the next window ran a line that was not for it, or two of its keys came \
                   half a second apart on a busy computer";
        return Err(why.into());
    }
    let _ = debug_write(log, "first terminal retained its job");
    first
        .child
        .finish(&mut login.broker, until())
        .map_err(|e| format!("first drain {e:?}"))?;
    let _ = debug_write(log, "first Suzuri drained");
    desktop(log, &path, &mut login)
}
fn desktop(log: Handle, path: &str, login: &mut Login) -> Check<()> {
    use super::editor::Shell;
    use appd::terminal::{Role, Selection};
    use sumi_exchange::program::Message as Request;
    use sumi_proto::app::control::{Answer, ResultCode};
    let mut panel = Shell::launch(login.view, login.parent, Role::Panel)
        .map_err(|why| format!("panel {why}"))?;
    let mut launcher = Shell::launch(login.view, login.parent, Role::Launcher)
        .map_err(|why| format!("launcher {why}"))?;
    let mut book = appd::programs::Book::default();
    let list = |l: &mut Shell, login: &Login, book: &mut appd::programs::Book| -> Check<()> {
        let (n, Selection::Scan) =
            l.next(&login.broker, book, (&login.entry, &login.installation))?
        else {
            return Err("missing scan".into());
        };
        let mut catalogue = Catalogue::default();
        catalogue
            .scan(Origin::System, raw(&login.root), until())
            .map_err(err)?;
        let entry = catalogue.get(&login.entry.location).map_err(err)?;
        let pinned = appd::terminal::pin(
            raw(&login.root),
            entry,
            &login.registry,
            &login.installation,
            until(),
        )
        .is_ok();
        let rows = book
            .refresh(vec![(entry, pinned.then_some(login.installation.code))])
            .map_err(err)?;
        l.send(&Request::List(n, rows).encode().map_err(err)?)
    };
    list(&mut launcher, login, &mut book)?;
    let _ = debug_write(log, "terminal routes bound");
    for (name, msg) in [
        ("shortcut", "shortcut ready"),
        ("panel", "menu ready"),
        ("catalogue", "catalogue ready"),
        ("draft", "draft ready"),
    ] {
        if matches!(name, "draft" | "catalogue") {
            list(&mut launcher, login, &mut book)?;
        }
        let route = if name == "panel" {
            &mut panel
        } else {
            &mut launcher
        };
        let (serial, Selection::Terminal(draft)) =
            route.next(&login.broker, &book, (&login.entry, &login.installation))?
        else {
            return Err("unexpected terminal route".into());
        };
        require(if name == "draft" {
            draft.as_deref() == Some("echo reviewed > draft")
        } else {
            draft.is_none()
        })?;
        let home = format!("{path}/{name}");
        let mut app = login.open(&home, draft.as_deref(), name == "shortcut")?;
        if name != "panel" {
            let mut b = [0; 64];
            let n = Answer {
                serial,
                instance: app.child.instance.serial,
                result: ResultCode::Handled,
            }
            .encode(&mut b)
            .map_err(err)?;
            route.send(&b[..n])?;
        }
        let _ = debug_write(log, msg);
        if name == "shortcut" {
            written(&home, "checked", "ok")?;
            let _ = debug_write(log, "child view checked");
            use appd::admission::shell::{Event, Listener};
            let grant = login
                .broker
                .terminal_grant(app.child.instance)
                .map_err(err)?;
            let mut listener = Listener::new(
                login.view,
                app.issuer.take().ok_or("missing issuer")?,
                grant,
            )
            .map_err(err)?;
            let mut next = || -> Check<Event> {
                let deadline = until();
                loop {
                    let e = listener.step(&login.broker, deadline).map_err(err)?;
                    if e != Event::Pending {
                        return Ok(e);
                    }
                }
            };
            let event = next()?;
            let Event::Attached(child) = event else {
                return Err(format!("direct admission {event:?}"));
            };
            require(child.pid != app.child.owner.pid && child.app == app.child.owner.app)?;
            written(&home, "window-shown", "ok")?;
            fs::write(format!("{home}/borrowtest"), b"replaced after exec").map_err(err)?;
            let _ = debug_write(log, "direct survived replacement");
            require(next()? == Event::Exited(child))?;
            written(&home, "window-closed", "ok")?;
            let _ = debug_write(log, "direct child retired");
            written(&home, "built", "ok\n")?;
            let _ = debug_write(log, "TCC built window clients");
            written(&home, "held", "ok")?;
            let _ = debug_write(log, "program holds memory");
            written(&home, "released", "ok\n")?;
            let _ = debug_write(log, "terminal ran on without a picture");
            for sample in ["hello", "cd", "cl", "rd", "rl", "kami", "static"] {
                let event = next()?;
                let Event::Attached(o) = event else {
                    return Err(format!("hello admission {sample} {event:?}"));
                };
                let _ = debug_format(log, format_args!("attached {sample} client"));
                require(next()? == Event::Exited(o))?;
                written(&home, &format!("{sample}ok"), "ok\n")?;
                if sample == "kami" {
                    written(&home, sample, "kami menu\n")?;
                } else if sample != "hello" {
                    written(&home, sample, "1\n2\n3\n4\n7\n8\n9\n10\n11\n12\n")?;
                }
                let _ = debug_format(log, format_args!("verified {sample} client"));
            }
            require(matches!(next()?, Event::Attached(_)))?;
            written(&home, "mapped", "ok")?;
            drop(listener);
            written(&home, "lostok", "ok\n")?;
            written(&home, "loss", "1\n2\n3\n4\nlost\n")?;
            let _ = debug_write(log, "C disconnect delivered once");
        }
        if name == "draft" {
            std::thread::sleep(std::time::Duration::from_millis(650));
            require(!std::path::Path::new(&format!("{home}/draft")).exists())?;
            let _ = debug_write(log, "draft awaiting confirmation");
            written(&home, "draft", "reviewed\n")?;
            let _ = debug_write(log, "draft confirmed");
        }
        app.child.finish(&mut login.broker, until()).map_err(err)?;
        let _ = debug_format(log, format_args!("{name} terminal drained"));
    }
    launcher.stop()?;
    panel.stop()?;
    let _ = debug_write(log, "shell components drained");
    siblings::siblings(log, login, path)
}
