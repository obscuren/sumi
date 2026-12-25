//! Probe asks for the windows that are open and for what is in one, and shows the two answers. It is
//! an ordinary app, so both have to be `Denied`, also for a window that it only guesses.
use kami::{Reader, WindowRow, prelude::*};
use sumi::lifecycle::Event::DidOpen;

/// The two answers, as Probe shows them.
#[derive(Clone)]
struct Said {
    windows: State<String>,
    read: State<String>,
}

fn main() -> kami::Result<()> {
    let app = App::new("Probe").size(400, 200);
    let reader = app.reader();
    let waits = || State::new(String::from("no answer yet"));
    let said = Said {
        windows: waits(),
        read: waits(),
    };
    let shown = said.clone();
    app.on_event(move |event| {
        if matches!(event, DidOpen(_)) {
            ask(&reader, &said);
        }
    })
    .window("Probe", move |_| {
        Column::new((
            Text::new(format!("windows: {}", shown.windows.get())).padding(16),
            Text::new(format!("read: {}", shown.read.get())).padding(16),
        ))
    })
    .run()
}

fn ask(reader: &Reader, said: &Said) {
    let (next, said) = (reader.clone(), said.clone());
    reader.windows(move |rows| {
        said.windows.set(match &rows {
            Ok(rows) => format!("{} of them", rows.len()),
            Err(why) => format!("{why:?}"),
        });
        // The first window of all has these numbers.
        let guess = WindowRow {
            window: 1,
            generation: 1,
            ..WindowRow::default()
        };
        let row = rows.ok().and_then(|rows| rows.into_iter().next());
        next.read(&row.unwrap_or(guess), move |window| {
            said.read.set(match window {
                Ok(window) => format!("{} things in it", window.nodes.len()),
                Err(why) => format!("{why:?}"),
            });
        });
    });
}
