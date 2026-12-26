//! The program of Kokoro. It connects what Kokoro wants done to the desktop and to the model service.
//! What is shown and what is sent is decided in the library, and tested there.

#[cfg(any(test, feature = "guest-check"))]
mod guest_check;
#[cfg(feature = "guest-hang")]
mod hang;

#[cfg(feature = "guest-check")]
use std::rc::Rc;
use std::time::Instant;

use kami::{App, Background, ExportRequest, Reader};
use kokoro::{Act, Wants, Window, commands, view};
use sumi_ai::Service;

fn main() -> kami::Result<()> {
    #[cfg(feature = "guest-hang")]
    hang::hang();
    #[cfg(not(feature = "guest-check"))]
    let title = "Kokoro";
    // In the boot image of `kokoro-check` alone.
    #[cfg(feature = "guest-check")]
    let title = guest_check::title();
    #[cfg(feature = "guest-check")]
    let told = Rc::new(guest_check::Told::new(&title));
    let mut app = App::new("Kokoro").size(640, 480);
    let reader = app.reader();
    // Only the Kokoro that the desktop starts by itself has this one. By it come the apps.
    let programs = app.line("programs");
    let window = Window::with_sheet(app.sheet(), move |window, act| look(&reader, window, act));
    let (sends, says) = (programs.clone(), window.clone());
    let window = window.with_apps(move |message| sends.send(message));
    programs.on_message(move |message| says.apps_say(message));
    // Sumi asks once more before it saves anything.
    let saves = ExportRequest::default();
    let asks = saves.clone();
    let window = window.with_files(move |file| asks.ask(file));
    let (events, jobs, ticks, drawn) = (
        window.clone(),
        window.clone(),
        window.clone(),
        window.clone(),
    );
    #[cfg(feature = "guest-check")]
    let (sends, shows, fronts) = (told.clone(), told.clone(), told);
    let hears = move |event: &sumi::lifecycle::Event<()>| {
        #[cfg(feature = "guest-check")]
        if matches!(event, sumi::lifecycle::Event::DidBecomeActive) {
            fronts.in_front();
        }
        events.event(event)
    };
    let app = app
        .exports(saves)
        .on_event(hears)
        .on_background(move || {
            let job = work(&jobs);
            #[cfg(feature = "guest-check")]
            let job = job.or_else(|| guest_check::tell(&sends));
            job
        })
        .on_tick(move || {
            let wait = ticks.turn(Instant::now());
            // What waits here goes in the next turn, or in the one after the message before it.
            #[cfg(feature = "guest-check")]
            let wait = match shows.shows(&ticks.shown()) {
                true => Some(std::time::Duration::from_millis(20)),
                false => wait,
            };
            wait
        })
        .window(title, move |env| view(&drawn, env));
    let with = |app: App, command| app.command(command);
    let app = commands().into_iter().try_fold(app, with);
    app.map_err(|_| kami::Error::Host)?.run()
}

/// Looks at the windows. The answer comes later, on this thread. The desktop decides whether Kokoro may:
/// a copy of it that somebody has installed gets [`Denied`](kami::ReadError::Denied), and says so.
fn look(reader: &Reader, window: &Window, act: Act) {
    let window = window.clone();
    match act {
        Act::ListWindows(ticket) => reader.windows(move |rows| window.windows(ticket, rows)),
        Act::Read(ticket, row) => reader.read(&row, move |inside| window.read(ticket, inside)),
        // The same for a step of a model with tools.
        Act::Run { ticket, what } => match what {
            Wants::Windows => look(reader, &window, Act::ListWindows(ticket)),
            Wants::Inside(row) => look(reader, &window, Act::Read(ticket, row)),
            Wants::Found(row, query) => {
                reader.find(&row, query, move |found| window.searched(ticket, found));
            }
        },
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
