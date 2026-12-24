//! A second app for plain text. It says which file it has and which build it
//! is. The guide installs, replaces and removes it as `Sketch`.
use kami::prelude::*;
use sumi::{
    action::{Caller, Method, Type, Value},
    document::{
        Document,
        selected::{File, Files},
    },
};

/// The check builds this twice, so that a newer build has other code.
const BUILD: u32 = 1;

fn main() -> kami::Result<()> {
    let file = State::new(String::from("no file"));
    let (opened, shown) = (file.clone(), file.clone());
    let says = Method {
        name: "file".into(),
        arguments: vec![],
        result: Type::String,
        policy: Caller::User,
    };
    App::new("Sketch")
        // The build can be seen in windowd's log.
        .size(400 + 20 * BUILD, 200 + 10 * BUILD)
        .export(says, move |_| Some(Value::String(file.get())))
        .unwrap()
        .on_document(move |selected| {
            let file = Document::open(&mut Files::default(), File::Selected(selected))?;
            let text = String::from_utf8_lossy(file.version().bytes());
            opened.set(format!("{}: {}", file.name(), text.trim_end()));
            Ok(())
        })
        .window("Sketch", move |_| {
            Text::new(format!("Build {BUILD}. {}", shown.get())).padding(24)
        })
        .run()
}
