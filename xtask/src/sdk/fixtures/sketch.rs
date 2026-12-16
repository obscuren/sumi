use kami::prelude::*;
use sumi::action::{Caller, Method, Type, Value};
use sumi::lifecycle::Event::*;

fn main() -> kami::Result<()> {
    let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = events.clone();
    App::new("Sketch")
        .export(
            Method {
                name: "double".into(),
                arguments: vec![Type::Integer],
                result: Type::Integer,
                policy: Caller::User,
            },
            |args| match args {
                [Value::Integer(n)] => n.checked_mul(2).map(Value::Integer),
                _ => None,
            },
        )
        .unwrap()
        .window("Sketch", |_| Text::new("Welcome to Sumi").padding(24))
        .on_event(move |e| {
            log.borrow_mut().push(match e {
                WillFinishLaunching(_) => 1,
                DidFinishLaunching(_) => 2,
                Ready => 3,
                DidOpen(_) => 4,
                ShouldClose(_) => 7,
                WillClose => 8,
                DidClose(_) => 9,
                LastWindowClosed => 10,
                ShouldTerminate(_) => 11,
                WillTerminate => 12,
                _ => return,
            })
        })
        .run()?;
    assert_eq!(&*events.borrow(), &[1, 2, 3, 4, 7, 8, 9, 10, 11, 12]);
    Ok(())
}
