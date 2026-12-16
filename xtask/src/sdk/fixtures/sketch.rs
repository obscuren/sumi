use kami::prelude::*;
use sumi::action::{Caller, Method, Type, Value};
use sumi::lifecycle::Event::*;

fn main() -> kami::Result<()> {
    let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = events.clone();
    let replied = State::new(false);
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
        .window("Sketch", move |_| {
            let reply = replied.clone();
            let received = replied.get();
            let label = if received {
                "Paper replied"
            } else {
                "Welcome to Sumi"
            };
            Column::new((
                Text::new(label).padding(24),
                Drawing::new("Sample selection", |_, _| {})
                    .autofocus(true)
                    .on_rich_clipboard(
                        move || {
                            let bytes = if received {
                                vec![0, 255, 2]
                            } else {
                                vec![0, 255, 1]
                            };
                            kami::ClipboardSelection::rich(
                                u64::from(received),
                                "sample".into(),
                                bytes,
                                false,
                            )
                            .ok()
                        },
                        |_| {},
                    )
                    .on_text_checked(move |text| {
                        if text != "Paper receipt" {
                            return false;
                        }
                        reply.set(true);
                        true
                    }),
            ))
        })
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
