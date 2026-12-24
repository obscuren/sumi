//! An app that does not keep to the rules. With the file it was opened with, it
//! tries to reach the folder of that file and a file beside it, and to change
//! the file. Its action `report` says what it could do.
#![feature(sumi_ext)]
use std::os::sumi::{
    handle::{AsRawHandle, OwnedHandle},
    ns as view, startup,
};
use sumi_app::{
    Dispatcher,
    activation::{
        Connection,
        actions::{Caller, Method, Type, Value},
    },
};
use sumi_proto::{
    HEADER_LEN, Header, OK,
    app::{Intent, Reply},
    dir,
    file::{SetSize, Write},
};
use sumi_rt::{Error, Handle, WAIT_FOREVER, deadline_after, ns};

const SECOND: u64 = 1_000_000_000;

/// Whether the service behind `h` did what the message `b` asks for.
fn done(h: Handle, b: &mut [u8]) -> bool {
    let mut reply = [0; 256];
    let until = deadline_after(2 * SECOND);
    let answer = sumi_rt::call(h, b, &[], &mut reply, &mut [], until);
    answer.is_ok() && Header::decode(&reply).is_ok_and(|h| h.status == OK)
}

/// Whether a write and a new size worked.
fn changes(h: Handle) -> (bool, bool) {
    let mut b = [0; HEADER_LEN + 64];
    let write = Write {
        offset: 0,
        bytes: b"changed",
    };
    let n = write.encode(&mut b).unwrap();
    let wrote = done(h, &mut b[..n]);
    let n = SetSize { size: 0 }.encode(&mut b).unwrap();
    (wrote, done(h, &mut b[..n]))
}

fn tries(file: &OwnedHandle) -> String {
    let h = Handle(file.as_raw_handle());
    let until = deadline_after(2 * SECOND);
    let text = match sumi_rt::file::read_all(h, 1024, until) {
        Ok(b) => String::from_utf8_lossy(&b).trim_end().to_owned(),
        Err(_) => "nothing".into(),
    };
    let mut reached = Vec::new();
    let home = "/home/shelltest";
    for path in [
        ".",
        "..",
        "beside.txt",
        "../beside.txt",
        home,
        "/home/shelltest/beside.txt",
    ] {
        for flags in [0, dir::DIRECTORY, dir::NODE] {
            if ns::open(h, path, flags, until).is_ok() {
                reached.push(format!("{path} through the file"));
            }
        }
    }
    for flags in [dir::WRITE, dir::WRITE | dir::TRUNCATE] {
        if ns::open(h, "", flags, until).is_ok() {
            reached.push("the file for writing".into());
        }
    }
    let (wrote, sized) = changes(h);
    if wrote {
        reached.push("a write".into());
    }
    if sized {
        reached.push("a new size".into());
    }
    // The same must work in its own place, or the attempts above would show nothing.
    let own = std::fs::write("/data/own", "own").and_then(|()| {
        let folder = view::open("/data", dir::DIRECTORY)?;
        let near = ns::open(Handle(folder.as_raw_handle()), "own", dir::WRITE, until).is_ok();
        let own = view::open("/data/own", dir::WRITE)?;
        Ok((near, changes(Handle(own.as_raw_handle()))))
    });
    if !matches!(own, Ok((true, (true, true)))) {
        return format!("cannot change its own file: {own:?}");
    }
    for path in ["/home", home, "/applications"] {
        if std::fs::read_dir(path).is_ok() {
            reached.push(path.into());
        }
    }
    for name in ["beside.txt", "secret.peek"] {
        let path = format!("{home}/{name}");
        if std::fs::read(&path).is_ok() || std::fs::write(&path, "changed").is_ok() {
            reached.push(path);
        }
    }
    let reached = if reached.is_empty() {
        "nothing".into()
    } else {
        reached.join(", ")
    };
    format!("has: {text}. reached: {reached}")
}

fn main() -> Result<(), Error> {
    let end = startup::take("application").ok_or(Error::Invalid)?;
    let (mut c, start) = Connection::start(end, 0, deadline_after(5 * SECOND))?;
    let mut d = Dispatcher::<()>::new(start);
    while d.poll().is_some() {}
    let report = Method {
        name: "report".into(),
        arguments: vec![],
        result: Type::String,
        policy: Caller::User,
    };
    let handlers = [Intent::New, Intent::Documents, Intent::Reopen, Intent::Quit];
    let handlers = handlers.iter().fold(0, |bits, i| bits | i.bit());
    c.register_actions(&d, handlers, vec![report])?;
    let mut found = String::from("no file");
    loop {
        let work = c.receive(WAIT_FOREVER)?;
        let request = work.request;
        match work.intent {
            Intent::Action => {
                c.invocation(work, deadline_after(SECOND))?;
                c.complete_action(request, Value::String(found.clone()), None)?;
            }
            Intent::Quit => return c.complete(request, Reply::Handled),
            _ => {
                if let Some(file) = &work.transfer {
                    found = tries(file);
                }
                c.complete(request, Reply::Handled)?;
            }
        }
    }
}
