//! What one key press and one step of a scroll cost in a window of 200 labels and buttons with
//! a field, and in one of 5,000 where a label repeats what is typed. After that, what it costs to
//! move, to select and to scroll in a table of 5,000 rows and in one of 50,000, and to scroll, to
//! select and to add in a text of 4 KiB and one of 256 KiB that wrap, plain and with code and lists. It
//! draws into memory, so it needs no desktop:
//! `cargo run --release --manifest-path user-std/Cargo.toml -p kami --example keypress`
use kami::{Canvas, Style, keys, prelude::*, table::*};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    ops::Range,
    rc::Rc,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    time::{Duration, Instant},
};
use sumi_gfx::Format;
use sumi_proto::screen::mods;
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

#[derive(Clone)]
struct Numbers {
    rows: u64,
    /// The largest comes first.
    down: bool,
    version: Version,
}
impl Rows for Numbers {
    fn len(&self) -> usize {
        self.rows as usize
    }
    fn version(&self) -> Version {
        self.version
    }
    fn key(&self, at: usize) -> u64 {
        let at = at as u64;
        if self.down { self.rows - 1 - at } else { at }
    }
    fn row(&self, at: usize) -> RowData {
        let i = self.key(at);
        let row = RowData::default().cell(1, format!("Document {i}.txt"));
        row.cell(2, format!("{} KB", i * 7 % 900))
    }
}
/// A table, and below it a status that shows `turn`.
struct Window {
    scene: Scene,
    numbers: State<Rc<Numbers>>,
    picked: State<Picked>,
    turn: State<usize>,
}
impl Window {
    fn new(rows: u64) -> Self {
        let numbers = State::new(Rc::new(Numbers {
            rows,
            down: false,
            version: Version::new(),
        }));
        let (picked, turn) = (State::new(Picked::default()), State::new(0));
        let (shown, selected, step) = (numbers.clone(), picked.clone(), turn.clone());
        let scene = Scene::new(move |_| {
            let name = TableColumn {
                width: 200,
                ..TableColumn::new(1, "Name")
            };
            let size = TableColumn {
                width: 90,
                grow: 0,
                end: true,
                ..TableColumn::new(2, "Size")
            };
            let table = Table::new(vec![name, size], shown.get(), selected.binding());
            let status = Text::new(format!("Step {}", step.get()));
            Column::new((table.key(1).autofocus(true), StatusBar::new(status)))
        });
        Self {
            scene,
            numbers,
            picked,
            turn,
        }
    }
    fn down(&mut self) {
        self.scene.key(0x51, 0, false)
    }
    fn click(&mut self, i: usize, held: u16) {
        let r = self.scene.tree().bounds(1).unwrap();
        let (x, y) = (r.x + 20, r.y + 40 + 20 * (i % 10) as i32);
        for down in [true, false] {
            self.scene.pointer_with(x, y, false, down, held).unwrap()
        }
    }
    fn select_all(&mut self) {
        self.scene.invoke(Command::SelectAll).unwrap()
    }
}
/// What a person or the app does, whether all rows are selected before, and the step.
type Case = (&'static str, bool, fn(&mut Window, usize));

fn table(pixels: &mut [u32], rows: u64) {
    let wheel = |w: &mut Window, _| {
        let r = w.scene.tree().bounds(1).unwrap();
        w.scene.wheel(r.x + 20, r.y + 60, 3).unwrap()
    };
    let status = |w: &mut Window, i| w.turn.set(i + 1);
    let turned = |w: &mut Window, _| {
        w.numbers.update(|now| {
            let now = Rc::make_mut(now);
            now.down = !now.down
        })
    };
    let cases: [Case; 9] = [
        ("an arrow key", false, |w, _| w.down()),
        ("a click", false, |w, i| w.click(i, 0)),
        ("a turn of the wheel", false, wheel),
        ("the other order", false, turned),
        ("select all, then one", false, |w, i| match i % 2 {
            0 => w.select_all(),
            _ => w.down(),
        }),
        ("all selected, a click with Ctrl", true, |w, i| {
            w.click(i, mods::CTRL)
        }),
        ("all selected, a turn of the wheel", true, wheel),
        ("all selected, another status", true, status),
        ("all selected, the other order", true, turned),
    ];
    for (what, all, step) in cases {
        let used = USED.load(Relaxed);
        PEAK.store(used, Relaxed);
        let mut w = Window::new(rows);
        show(&mut w.scene, pixels);
        w.down();
        if all {
            w.select_all()
        }
        show(&mut w.scene, pixels);
        let selected = if all { rows } else { 1 };
        assert_eq!(w.picked.get().keys.len(), selected as usize);
        measure(what, used, |i| {
            step(&mut w, i);
            show(&mut w.scene, pixels)
        })
    }
}

type Act = fn(&mut Scene, &State<Rc<str>>, usize);
fn more(_: &mut Scene, text: &State<Rc<str>>, _: usize) {
    text.set((text.get().to_string() + " more").into())
}
/// A text that scrolls, above a field. If it has spans, it is one with code and lists.
fn reading(pixels: &mut [u32], what: &str, text: &str, spans: &[(Range<usize>, Style)]) {
    println!("A text of {} KiB, {what}", text.len() / 1024);
    let used = USED.load(Relaxed);
    let steps: [(&str, Act); 9] = [
        ("a scroll", |scene, _, _| scene.wheel(20, 20, 1).unwrap()),
        ("a key press beside it", |scene, _, i| {
            if i % 40 == 0 {
                scene.edit(Edit::SelectAll).unwrap();
            }
            scene.edit(Edit::Insert("a")).unwrap()
        }),
        ("a word more", more),
        ("a word more, with the end in view", more),
        ("a drag", |scene, _, i| {
            if i == 0 {
                scene.pointer(20, 20, false, true).unwrap()
            }
            scene.motion(20 + (i * 7 % 600) as i32, 30 + (i * 13 % 300) as i32)
        }),
        ("a drag out of the view", |scene, _, i| {
            if i == 0 {
                scene.pointer(20, 20, false, true).unwrap()
            }
            scene.motion(20 + i as i32, HEIGHT as i32 + 20)
        }),
        ("a key that selects a line", |scene, _, i| {
            if i == 0 {
                scene.focus(scene.id(1).unwrap()).unwrap()
            }
            scene.key(keys::DOWN, mods::SHIFT, false)
        }),
        ("a word more, with all selected", |scene, text, i| {
            if i == 0 {
                scene.focus(scene.id(1).unwrap()).unwrap();
                scene.key(keys::A, mods::SUPER, false);
            }
            more(scene, text, i)
        }),
        ("all of it anew", |_, text, i| {
            // Another start, so nothing of the lines can stay.
            let old = text.get();
            text.set((["a", "b"][i % 2].to_owned() + &old[1..]).into())
        }),
    ];
    for (step, act) in steps {
        PEAK.store(used, Relaxed);
        // So that also the last word is within the limit.
        let end = text.floor_char_boundary(text.len() - 5 * STEPS);
        let text = State::new(Rc::from(&text[..end]));
        let (shown, question) = (text.clone(), State::new(String::new()));
        let at_end = step.ends_with("in view");
        let spans: Vec<_> = spans
            .iter()
            .filter(|(r, _)| r.end <= end)
            .cloned()
            .collect();
        let mut scene = Scene::new(move |_| {
            let text = shown.get();
            // Who reads an answer has a list that grows, and gives a new copy of it each time.
            let shown = if spans.is_empty() {
                Paragraph::new(text)
            } else {
                Paragraph::rich(Rich {
                    text,
                    spans: spans.as_slice().into(),
                })
            };
            Column::new((
                Scroll::new(shown.key(1)).follow_end(at_end),
                TextEditor::new(question.binding()).autofocus(true),
            ))
        });
        show(&mut scene, pixels);
        measure(step, used, |i| {
            act(&mut scene, &text, i);
            show(&mut scene, pixels)
        })
    }
}

fn main() {
    let mut pixels = vec![0; (WIDTH * HEIGHT) as usize];
    for (pairs, repeat) in [(100, false), (2_500, true)] {
        println!("{} labels and buttons", 2 * pairs);
        typing(&mut pixels, pairs, repeat);
        scrolling(&mut pixels, pairs);
    }
    for rows in [5_000, 50_000] {
        println!("A table of {rows} rows");
        table(&mut pixels, rows)
    }
    let words = "The assistant answers with a text, and nobody knows how long it gets. ";
    for kib in [4, 256] {
        for (what, part) in [
            ("in lines", format!("{words}\n")),
            ("in one line", words.to_owned()),
            ("without a space", "x".to_owned()),
            ("in Chinese", "墨在纸上慢慢地散开，留下一个字。".to_owned()),
            (
                "of web addresses",
                "http://sumi.example/docs/kami/long-windows?page=2&all=well-known#costs "
                    .to_owned(),
            ),
            ("of characters that show as \u{fffd}", "\u{1}".to_owned()),
        ] {
            let text = "a".to_owned() + &part.repeat(kib * 1024 / part.len());
            reading(&mut pixels, what, &text, &[])
        }
        let part = "Run ls -l and look at these orders, of which none is paid:\n1042 from North \
                    Paper\n1043 from Studio Ink\nfor order in open {\n    remind(order);\n}\n";
        let (mut text, mut spans) = (String::new(), Vec::new());
        while text.len() < kib * 1024 {
            for (words, style) in [
                ("ls -l", Style::Code),
                ("1042 from North Paper", Style::Item),
                ("1043 from Studio Ink", Style::Item),
                ("for order in open {\n    remind(order);\n}", Style::Block),
            ] {
                let start = text.len() + part.find(words).unwrap();
                spans.push((start..start + words.len(), style))
            }
            text += part
        }
        reading(&mut pixels, "with code and lists", &text, &spans)
    }
}
