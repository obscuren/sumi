//! An app that has too little memory for a bigger picture for a while. Nothing tells it when there
//! is memory again: the thread that gives it back sends no event, so the window has to ask by
//! itself. The check makes it bigger meanwhile, and waits for the picture.
use kami::prelude::*;
use sumi::lifecycle::Event::DidOpen;
use sumi_rt::{Handle, handle_close, vmo_create};

const PAGE: u64 = 4096;
/// Pages that stay free. The app needs some to go on. The small picture has 79 and is given back
/// first, so the big one, 917 pages, finds 579 or fewer.
const FREE: u64 = 500;
/// Seconds. The check needs one or two of them to make the window bigger.
const HELD: u64 = 8;

/// Takes all memory of this app's job except `FREE` pages. The number of pages is not written down,
/// because it changes with each version of Kami and with the processor.
fn hold() -> Vec<Handle> {
    let free = vmo_create(FREE * PAGE).expect("room at the start");
    let mut held = Vec::new();
    // The big pieces first, so that the kernel has few to keep.
    for pages in [256, 16, 1] {
        while let Ok(piece) = vmo_create(pages * PAGE) {
            held.push(piece);
        }
    }
    let _ = handle_close(free);
    held
}

fn main() -> kami::Result<()> {
    App::new("Full")
        .window("Full", |_| {
            Drawing::new("Full", |r, canvas| {
                canvas.fill(r, kami::Color::rgba(0x2f, 0x6b, 0x4f, 255));
            })
        })
        // The first picture is on screen, and the app waits for an event.
        .on_event(|e| {
            if matches!(e, DidOpen(_)) {
                let held = hold();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(HELD));
                    for piece in held {
                        let _ = handle_close(piece);
                    }
                });
            }
        })
        .run()
}
