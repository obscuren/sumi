//! An app that has too little memory for a bigger picture for a while. Nothing tells it when there
//! is memory again: the thread that gives it back sends no event, so the window has to ask by
//! itself. The check makes it bigger meanwhile, and waits for the picture. Then it does the same with
//! a second window, which has a part of Kami of its own.
use kami::{WindowRequest, prelude::*};
use sumi::lifecycle::Event::DidOpen;
use sumi_rt::{Handle, handle_close, vmo_create};

const PAGE: u64 = 4096;
/// Pages that stay free. The app needs some to go on. The small picture has 79 and is given back
/// first, so the big one, 917 pages, finds 579 or fewer. The first picture of the second window, 235
/// pages, is made after this and given back too, so there the big one finds 500 or fewer.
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

/// Takes the memory now and gives it back later.
fn hold_a_while() {
    let held = hold();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(HELD));
        for piece in held {
            let _ = handle_close(piece);
        }
    });
}

fn green() -> View {
    Drawing::new("Full", |r, canvas| {
        canvas.fill(r, kami::Color::rgba(0x2f, 0x6b, 0x4f, 255));
    })
}

fn main() -> kami::Result<()> {
    let second = WindowRequest::default();
    let request = second.clone();
    App::new("Full")
        .window("Full", move |_| {
            let request = request.clone();
            let open = Button::new("Second", move || request.open());
            Column::new((green(), open.grow(0)))
        })
        .additional_window(second, "Second", |_| {
            hold_a_while();
            Scene::new(|_| green())
        })
        // The first picture is on screen, and the app waits for an event.
        .on_event(|e| {
            if matches!(e, DidOpen(_)) {
                hold_a_while()
            }
        })
        .run()
}
