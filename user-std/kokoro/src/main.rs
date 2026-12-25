//! The program of Kokoro. It connects what Kokoro wants done to the desktop and to the model service.
//! What is shown and what is sent is decided in the library, and tested there.

use std::time::Instant;

use kami::{App, Background, ReadError, Reader};
use kokoro::{Act, Window, view};
use sumi_ai::Service;

/// Whether the desktop lets Kokoro see windows. It ends every program that asks and may not, so as
/// long as this is `false`, nothing asks.
const MAY_LOOK: bool = false;

fn main() -> kami::Result<()> {
    let app = App::new("Kokoro").size(640, 480);
    let reader = app.reader();
    let window = Window::new(move |window, act| look(&reader, window, act));
    let (events, jobs, ticks, drawn) = (
        window.clone(),
        window.clone(),
        window.clone(),
        window.clone(),
    );
    app.on_event(move |event| events.event(event))
        .on_background(move || work(&jobs))
        .on_tick(move || ticks.turn(Instant::now()))
        .window("Kokoro", move |env| view(&drawn, env))
        .run()
}

/// Looks at the windows. The answer comes later, on this thread.
fn look(reader: &Reader, window: &Window, act: Act) {
    let window = window.clone();
    match act {
        Act::ListWindows(ticket) if !MAY_LOOK => window.windows(ticket, Err(ReadError::Denied)),
        Act::Read(ticket, _) if !MAY_LOOK => window.read(ticket, Err(ReadError::Denied)),
        Act::ListWindows(ticket) => reader.windows(move |rows| window.windows(ticket, rows)),
        Act::Read(ticket, row) => reader.read(&row, move |inside| window.read(ticket, inside)),
        // Those two are a `Job`.
        Act::ListModels(_) | Act::Ask { .. } => {}
    }
}

/// Asks the model service, one thing after the other, in the one thread that an app has for this.
fn work(window: &Window) -> Option<Background> {
    let job = window.job()?;
    let (ticket, hears, ends) = (job.ticket(), window.clone(), window.clone());
    Some(Background::pieces(
        move |pieces| job.run(&Service, |heard| pieces.send(heard)),
        move |heard| hears.heard(ticket, heard),
        move |_started| ends.done(ticket),
    ))
}
