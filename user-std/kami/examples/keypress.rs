//! What one key press and one step of a scroll cost in a window of 200 labels and buttons with
//! a field, and in one of 5,000 where a label repeats what is typed. It draws into memory, so it
//! needs no desktop:
//! `cargo run --release --manifest-path user-std/Cargo.toml -p kami --example keypress`
use kami::{Canvas, prelude::*};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    time::{Duration, Instant},
};
use sumi_gfx::Format;
use sumi_ui::Work;

/// Counts the bytes that are in use, and the most there were.
struct Counting;
static USED: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
// SAFETY: every call goes to the system's allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let new = unsafe { System.alloc(layout) };
        if !new.is_null() {
            let used = USED.fetch_add(layout.size(), Relaxed) + layout.size();
            PEAK.fetch_max(used, Relaxed);
        }
        new
    }
    unsafe fn dealloc(&self, old: *mut u8, layout: Layout) {
        unsafe { System.dealloc(old, layout) };
        USED.fetch_sub(layout.size(), Relaxed);
    }
}
#[global_allocator]
static COUNTING: Counting = Counting;

const WIDTH: u32 = 640;
const HEIGHT: u32 = 480;
const STEPS: usize = 200;

fn canvas(pixels: &mut [u32]) -> Canvas<'_> {
    Canvas::new(pixels, WIDTH, HEIGHT, WIDTH as usize, 1, Format::Opaque).unwrap()
}

/// Times each step, and prints the median, the slowest, the most memory in use meanwhile and the
/// work of the last step. `used` is what was in use before the window was made.
fn measure(what: &str, used: usize, mut step: impl FnMut(usize) -> Work) {
    let mut times: Vec<Duration> = Vec::with_capacity(STEPS);
    let mut work = Work::default();
    for i in 0..STEPS {
        let start = Instant::now();
        work = step(i);
        times.push(start.elapsed());
    }
    let peak = PEAK.load(Relaxed) - used;
    times.sort();
    println!(
        "{what}: median {:?}, slowest {:?}, peak {} KiB, {work:?}",
        times[STEPS / 2],
        times[STEPS - 1],
        peak / 1024
    );
}

/// A field, and below it labels and buttons that scroll. With `repeat` the first label shows what
/// is typed.
fn window(text: &State<String>, pairs: u64, repeat: bool) -> Scene {
    let value = text.clone();
    Scene::new(move |_| {
        let mut rows = Vec::new();
        if repeat {
            rows.push(Text::new(value.get()));
        }
        for i in 0..pairs {
            rows.push(Text::new(format!("Label {i}")));
            rows.push(Button::new(format!("Button {i}"), || {}));
        }
        Column::new((
            TextEditor::new(value.binding()).key(1).autofocus(true),
            Scroll::new(rows).key(2),
        ))
    })
}

fn show(scene: &mut Scene, pixels: &mut [u32]) -> Work {
    scene.update(WIDTH, HEIGHT, 1).unwrap();
    scene.paint(&mut canvas(pixels), true).unwrap();
    black_box(&mut *pixels);
    scene.take_work()
}

fn typing(pixels: &mut [u32], pairs: u64, repeat: bool) {
    let used = USED.load(Relaxed);
    PEAK.store(used, Relaxed);
    let text = State::new(String::new());
    let mut scene = window(&text, pairs, repeat);
    show(&mut scene, pixels);
    measure("a key press", used, |i| {
        // A label wider than the window would make all others wider too.
        if repeat && i % 40 == 0 {
            scene.edit(Edit::SelectAll).unwrap();
        }
        let letter = [b'a' + (i % 26) as u8];
        scene
            .edit(Edit::Insert(std::str::from_utf8(&letter).unwrap()))
            .unwrap();
        show(&mut scene, pixels)
    });
    assert_eq!(text.get().len(), if repeat { 40 } else { STEPS });
}

fn scrolling(pixels: &mut [u32], pairs: u64) {
    let used = USED.load(Relaxed);
    PEAK.store(used, Relaxed);
    let mut scene = window(&State::new(String::new()), pairs, false);
    show(&mut scene, pixels);
    let area = scene.id(2).unwrap();
    let r = scene.tree().bounds(area).unwrap();
    let first = scene.tree().drawn();
    measure("a scroll", used, |_| {
        scene.wheel(r.x + 10, r.y + 10, 1).unwrap();
        show(&mut scene, pixels)
    });
    assert_ne!(scene.tree().drawn(), first);
}

fn main() {
    let mut pixels = vec![0; (WIDTH * HEIGHT) as usize];
    for (pairs, repeat) in [(100, false), (2_500, true)] {
        println!("{} labels and buttons", 2 * pairs);
        typing(&mut pixels, pairs, repeat);
        scrolling(&mut pixels, pairs);
    }
}
