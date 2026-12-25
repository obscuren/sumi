//! `signal W H [TITLE]` shows a window of W by H. The log says the size of each window, so a line of a
//! shell can tell a check what it found: `test … && signal 310 210`. It ends by itself, but with a
//! title of its own the window stays until somebody closes it.
use kami::prelude::*;
use sumi::lifecycle::Event::DidOpen;

fn main() -> kami::Result<()> {
    let mut args = std::env::args().skip(1);
    let sides = [args.next(), args.next()].map(|side| side.and_then(|side| side.parse().ok()));
    let (title, more) = (args.next(), args.next());
    let ([Some(width), Some(height)], None) = (sides, more) else {
        eprintln!("usage: signal W H [TITLE]");
        std::process::exit(2);
    };
    let stays = title.is_some();
    App::new("signal")
        .size(width, height)
        .window(title.unwrap_or_else(|| "signal".into()), |_| {
            Text::new("signal")
        })
        .on_event(move |event| {
            // The window is open, but windowd may not have shown the picture yet, and the line comes
            // with that. A window that is gone by then never gets one, so this is longer than a busy
            // desktop needs. Another thread waits: while the sheet is open, a new window gets a
            // smaller size at once, and only the picture for that size has a line.
            if !stays && matches!(event, DidOpen(_)) {
                std::thread::spawn(|| {
                    std::thread::sleep(std::time::Duration::from_secs(3));
                    std::process::exit(0);
                });
            }
        })
        .run()
}
