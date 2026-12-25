//! `signal W H` shows a window of W by H and ends. The log says the size of each window, so a line
//! of a shell can tell a check what it found: `test … && signal 310 210`.
use kami::prelude::*;
use sumi::lifecycle::Event::DidOpen;

fn main() -> kami::Result<()> {
    let sides: Vec<_> = std::env::args()
        .skip(1)
        .map_while(|side| side.parse().ok())
        .collect();
    let [width, height] = sides[..] else {
        eprintln!("usage: signal W H");
        std::process::exit(2);
    };
    App::new("signal")
        .size(width, height)
        .window("signal", |_| Text::new("signal"))
        .on_event(|event| {
            // The window is open, but windowd may not have shown the picture yet, and the line comes
            // with that. A window that is gone by then never gets one, so this is longer than a busy
            // desktop needs.
            if matches!(event, DidOpen(_)) {
                std::thread::sleep(std::time::Duration::from_secs(3));
                std::process::exit(0);
            }
        })
        .run()
}
