//! `elements-check`: Print Shop, the test app in `apps/Shop`, in a guest. Each of its pages is used
//! once by keys alone and once by mouse alone, on a small and on a large screen. An app has no log,
//! so what it shows is the proof: the check waits for colours at known places, and the pictures of
//! the mouse have to be those of the keys.
use super::acceptance;
use crate::{
    boot_files, boot_parent, desktop, desktop_memory, guest::Guest, image, image::SysFile, kura,
    qemu, qemu::Step,
};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub(crate) mod kokoro;

/// Installs Print Shop from a terminal. The only place that knows how an app is installed.
const INSTALL: &str =
    "cp -r /sys/share/test/Shop.app applications/ && /sys/share/test/signal 310 210\n";
/// The word for it in the launcher, and what the log says of its window.
const PRINT_SHOP: (&str, &str) = ("print", "size=800x600 serial=1");
/// Seconds for the boot and the walk on one screen. The small one took up to 146 s and the large one
/// up to 167 s on a Mac with other work.
const LIMIT: u64 = 260;
/// Seconds for a picture. The guest's clock can run at half speed on a busy host.
const PICTURE: u64 = 30;

/// Kami's light colours, as a check sees them.
const FACE: [u8; 3] = [0xc9, 0xc8, 0xc3];
const PAPER: [u8; 3] = [0xd8, 0xd7, 0xd2];
const INK: [u8; 3] = [0x26, 0x26, 0x24];
/// A selected row in a table with the focus, and a bar of the chart.
const DARK: [u8; 3] = [0x4a, 0x4a, 0x47];
/// A selected row while something else has the focus, and behind selected text.
const QUIET: [u8; 3] = [0xb3, 0xb2, 0xad];
/// The line around the element with the focus.
const MARK: [u8; 3] = [0x5e, 0x5e, 0x5a];
/// The paper of a terminal, its letters, and a text between quotes in Fude.
const TERMINAL: [u8; 3] = [0x32, 0x33, 0x32];
const LETTER: [u8; 3] = [0xd3, 0xd2, 0xcd];
const QUOTED: [u8; 3] = [0x9c, 0xbf, 0x84];
/// Where a scroll bar is free.
const TRACK: [u8; 3] = [0xbd, 0xbc, 0xb7];

/// A point of the window, or a size.
type Point = (i32, i32);
/// Where the pointer waits while two pictures are compared: right of the tabs, where nothing is. A
/// screen without a cursor plane has the pointer in its pictures, so it has to be at the same place.
const PARK: Point = (400, 12);

/// The window of Print Shop on one screen.
struct Place {
    name: &'static str,
    /// `None` is the screen of 1280x800 that a guest has by itself.
    screen: Option<(u32, u32)>,
    /// Where the window's own picture begins on the screen.
    origin: Point,
    size: Point,
    /// The scroll bar of the table, and how far four steps of the splitter move it.
    bar: i32,
    moved: i32,
}

const SMALL: Place = Place {
    name: "small",
    screen: None,
    // The second window opens 32 pixels right of and below the terminal.
    origin: (132, 140),
    size: (800, 600),
    bar: 508,
    moved: 84,
};
/// The window fills the screen.
const LARGE: Place = Place {
    name: "large",
    screen: Some((1920, 1200)),
    origin: (4, 28),
    size: (1912, 1138),
    bar: 1231,
    moved: 85,
};

impl Place {
    /// The end of the table. The status bar is below it.
    fn bottom(&self) -> i32 {
        self.size.1 - 36
    }
    /// A point of the screen as one of the window. The terminal is at the same place on each screen.
    fn point(&self, (x, y): Point) -> Point {
        (x - self.origin.0, y - self.origin.1)
    }
    /// The terminal is on screen again. A window that filled the screen covered all of it.
    fn terminal(&self) -> Look {
        Colour(self.point((300, 400)), TERMINAL)
    }
    /// The page "Description" has more lines than fit, so it scrolls.
    fn scrolls(&self) -> bool {
        self.screen.is_none()
    }
}

enum Act {
    Do(Step<'static>),
    /// Puts the pointer into the corner of the screen, as nothing says where it is.
    Corner,
    /// Moves the pointer to this point of the window.
    To(Point),
    /// Turns the wheel by this many notches, down if positive.
    Wheel(i32),
    /// Takes a picture as soon as all of this is in it.
    See(&'static str, Vec<Look>),
}
#[derive(Clone, Copy)]
enum Look {
    Colour(Point, [u8; 3]),
    /// The part at this point and of this size is as in that picture. The pointer is parked first.
    As(&'static str, Point, Point),
}
use Act::{Corner, Do, See, To, Wheel};
use Look::{As, Colour};

fn key(command: &'static str) -> Act {
    Do(Step::Monitor(command))
}
fn keys(command: &'static str, times: usize) -> impl Iterator<Item = Act> {
    std::iter::repeat_with(move || key(command)).take(times)
}
fn log(text: &'static str) -> Act {
    Do(Step::Expect {
        tag: "windowd",
        text,
    })
}
fn pause(ms: u64) -> Act {
    Do(Step::Pause(ms))
}
/// These keys and then this text, without waiting for a picture in between. A key is for whatever has
/// the focus at its turn (D7s), and a large window needs up to a second for a picture here.
fn at_once(first: &'static [&'static str], rest: &'static str) -> [Act; 2] {
    [Do(Step::Batch(first)), Do(Step::Type(rest))]
}
/// Waits until this element has the focus on screen.
fn focus(name: &'static str, element: Point) -> Act {
    See(name, vec![Colour(element, MARK)])
}
/// The dot in "Card" once it is chosen. No other page has something dark there.
const CARD_CHOSEN: Look = Colour((136, 224), INK);
/// The lines below these elements of the page "Customer".
const NAME: Point = (300, 82);
const PHONE: Point = (300, 186);
const PASSWORD: Point = (300, 284);
fn click(at: Point) -> [Act; 4] {
    [
        To(at),
        key("mouse_button 1"),
        pause(60),
        key("mouse_button 0"),
    ]
}
fn drag(from: Point, to: Point) -> [Act; 5] {
    [
        To(from),
        key("mouse_button 1"),
        pause(100),
        To(to),
        key("mouse_button 0"),
    ]
}

/// Opens an app with the launcher, and fills a large screen with it. `app` is what to look for and what
/// the log says of its window, and the names are those of the pictures before that: the terminal, and
/// the launcher.
fn open(
    place: &Place,
    (word, opened): (&'static str, &'static str),
    terminal: &'static str,
    launcher: &'static str,
) -> Vec<Act> {
    let mut acts = vec![See(terminal, vec![place.terminal()])];
    acts.extend(desktop::LAUNCHER.map(Do));
    // The launcher is in the middle, and at 11 of 60 parts of the height. Its first row is chosen.
    // It shows before it has its list. Until then it keeps the letters, has no row, and Return only
    // closes it.
    let (width, height) = place.screen.unwrap_or((1280, 800));
    let row = place.point((width as i32 / 2 - 40, height as i32 * 11 / 60 + 57));
    acts.extend([
        // It asks for letters only after its first picture, and nothing says when it has. Those
        // before that are lost.
        pause(1200),
        Do(Step::Type(word)),
        See(launcher, vec![Colour(row, DARK)]),
        key("sendkey ret"),
        log(opened),
        pause(300),
    ]);
    if place.screen.is_some() {
        acts.extend([key("sendkey meta_l-up"), log("size=1912x1138 serial=2")]);
    }
    acts
}
/// Closes the window with the menu of its frame. The menu is no window of its own, so no line tells
/// of it, and a letter that comes too early would go to the page. It is 202 by 184 and in the
/// middle of the screen, above the panel. Beside its heading is nothing but its colour.
fn close(place: &Place, name: &'static str) -> [Act; 4] {
    let (width, height) = place.screen.unwrap_or((1280, 800));
    let left = (width as i32 - 202) / 2 - place.origin.0;
    let top = (height as i32 - 30 - 184) / 2 - place.origin.1;
    [
        key("sendkey meta_l-esc"),
        See(name, vec![Colour((left + 120, top + 4), TRACK)]),
        key("sendkey c"),
        log("retired launch"),
    ]
}

fn by_keys(place: &Place) -> Vec<Act> {
    let (width, height) = place.size;
    let (bar, bottom) = (place.bar, place.bottom());
    let mut acts = vec![Corner, To(PARK)];
    acts.push(See(
        "keys-open",
        vec![
            Colour((300, 130), PAPER),
            // Letters of order 1042, and of what 1040 costs.
            Colour((98, 101), INK),
            Colour((bar - 45, 73), INK),
            Colour((bar, 68), FACE),
            Colour((bar, bottom - 4), TRACK),
            // The arrow of the column "Order" points up.
            Colour((48, 48), INK),
        ],
    ));
    // Past the four tabs, the splitter and the names of the three columns to the table. The last of
    // the 5,000 orders is a key away from there.
    acts.extend(keys("sendkey tab", 9));
    acts.extend([
        key("sendkey end"),
        See(
            "keys-last",
            vec![
                Colour((300, bottom - 12), DARK),
                Colour((bar, 68), TRACK),
                Colour((bar, bottom - 4), FACE),
                // The first digit of "Order 6039" in the details.
                Colour((bar + 55, 50), INK),
            ],
        ),
        key("sendkey home"),
    ]);
    acts.extend(keys("sendkey down", 2));
    acts.extend([
        key("sendkey shift-down"),
        See(
            "keys-two",
            vec![
                Colour((300, 105), PAPER),
                Colour((300, 130), DARK),
                Colour((300, 150), DARK),
                Colour((300, 170), PAPER),
            ],
        ),
    ]);
    // Past the four tabs to the splitter, and from there to the column "Total".
    acts.extend(keys("sendkey tab", 5));
    acts.extend(keys("sendkey right", 4));
    acts.push(See(
        "keys-split",
        vec![
            Colour((bar + 9, 300), PAPER),
            Colour((bar + place.moved, 300), TRACK),
        ],
    ));
    acts.extend(keys("sendkey tab", 3));
    acts.extend(keys("sendkey spc", 2));
    acts.push(See(
        "keys-sorted",
        vec![
            // The largest total comes first, and the order that was chosen last stays in sight, with
            // a row below it.
            Colour((bar + place.moved - 18, 45), INK),
            Colour((300, bottom - 37), QUIET),
            Colour((300, bottom - 12), PAPER),
        ],
    ));
    acts.extend(keys("sendkey shift-tab", 2));
    acts.extend([
        key("sendkey spc"),
        See(
            "keys-back",
            vec![
                Colour((48, 48), INK),
                Colour((300, 72), QUIET),
                Colour((300, 97), QUIET),
                Colour((300, 122), PAPER),
            ],
        ),
    ]);
    acts.extend(keys("sendkey shift-tab", 4));
    acts.extend([
        key("sendkey spc"),
        See(
            "keys-customer",
            vec![
                Colour((300, 45), FACE),
                Colour((300, 69), PAPER),
                Colour((12, 203), INK),
                Colour((63, 223), INK),
                // The address that is there from the start.
                Colour((125, 118), INK),
            ],
        ),
    ]);
    acts.extend(keys("sendkey tab", 2));
    acts.extend(at_once(&["tab", "shift-i"], "nk Works"));
    acts.extend(at_once(&["tab", "tab", "0"], "20 555 0142"));
    // The checkbox and "Card".
    acts.push(Do(Step::Batch(&["tab", "spc"])));
    acts.push(Do(Step::Batch(&["tab", "tab", "spc"])));
    acts.extend(at_once(&["tab", "t"], "ulip-7731"));
    acts.push(See(
        "keys-filled",
        vec![
            Colour((12, 203), PAPER),
            Colour((63, 223), PAPER),
            CARD_CHOSEN,
            // The last digit of the telephone number.
            Colour((102, 177), INK),
            // The last of the ten dots.
            Colour((85, 271), INK),
        ],
    ));
    // The name goes to the terminal, where a shell compares it. That is the third row there: the line
    // that installs takes two, and prints nothing.
    let pasted = |colour| Colour(place.point((298, 164)), colour);
    acts.extend(keys("sendkey shift-tab", 6));
    acts.extend([
        key("sendkey home"),
        key("sendkey shift-end"),
        See(
            "keys-selected",
            vec![Colour((12, 62), QUIET), Colour((80, 62), QUIET)],
        ),
        key("sendkey meta_l-c"),
        // Nothing says that the text was copied.
        pause(1500),
        key("sendkey meta_l-tab"),
        See("keys-terminal", vec![place.terminal()]),
        Do(Step::Type("[ '")),
        key("sendkey meta_l-v"),
        // The `n` of "Ink". It turns green with the second quote.
        See("keys-paste", vec![pasted(LETTER)]),
        Do(Step::Type(
            "' = 'Ink Works' ] && /sys/share/test/signal 310 210",
        )),
        See("keys-pasted", vec![place.terminal(), pasted(QUOTED)]),
        key("sendkey ret"),
        log("size=310x210 serial=1"),
        log("retired launch"),
        pause(600),
        key("sendkey meta_l-tab"),
        See("keys-front-again", vec![CARD_CHOSEN]),
    ]);
    acts.extend([
        // Out of the field to the tab "Drawing".
        Do(Step::Batch(&["shift-tab", "shift-tab", "spc"])),
        See(
            "keys-drawing",
            vec![
                Colour((width / 10, height - 60), DARK),
                Colour((width / 5, height - 60), PAPER),
                Colour((width * 3 / 10, height - 60), DARK),
                Colour((width * 7 / 10, height - 60), DARK),
                // The third bar is not as high as the fifth.
                Colour((width / 2, height - 60), DARK),
                Colour((width / 2, height / 4), PAPER),
                Colour((width * 9 / 10, height / 4), DARK),
            ],
        ),
    ]);
    acts.extend(keys("sendkey shift-tab", 2));
    acts.extend([
        key("sendkey spc"),
        See(
            "keys-again",
            vec![
                Colour((300, 105), PAPER),
                Colour((300, 130), QUIET),
                Colour((300, 150), QUIET),
                // The splitter is where it was left.
                Colour((bar + place.moved, 300), TRACK),
            ],
        ),
    ]);
    acts.extend(keys("sendkey tab", 3));
    acts.push(key("sendkey spc"));
    acts.push(See("keys-description", description(place)));
    if place.scrolls() {
        acts.extend([
            key("sendkey end"),
            See("keys-description-end", description_end(place)),
        ]);
    }
    acts
}

fn description(place: &Place) -> Vec<Look> {
    // Two letters of the text. An empty page has none, and the other pages have nothing dark there.
    let mut looks = vec![
        Colour((163, 70), INK),
        Colour((70, 87), INK),
        Colour((700, 300), FACE),
    ];
    if place.scrolls() {
        looks.extend([
            Colour((place.size.0 - 12, 60), FACE),
            Colour((place.size.0 - 12, place.size.1 - 20), TRACK),
        ]);
    } else {
        // A letter of the last line.
        looks.push(Colour((137, 835), INK));
    }
    looks
}
fn description_end(place: &Place) -> Vec<Look> {
    vec![
        Colour((place.size.0 - 12, 60), TRACK),
        Colour((place.size.0 - 12, place.size.1 - 20), FACE),
        // A letter of the last line.
        Colour((137, place.size.1 - 17), INK),
    ]
}

/// The same with the mouse. The keyboard only writes into the fields and holds Ctrl for a click. It
/// waits for the line around a field, so that the letters typed at once are compared with these.
/// What has the focus differs from the first time on some pages, and its marks are left out there.
fn by_mouse(place: &Place) -> Vec<Act> {
    let (width, height) = place.size;
    let (bar, bottom) = (place.bar, place.bottom());
    let table = bar + place.moved;
    let whole = |name| As(name, (0, 0), place.size);
    let page = |name| As(name, (0, 35), (width, height - 35));
    let details = |name| {
        let left = table + 14;
        As(name, (left, 40), (width - 6 - left, bottom - 44))
    };
    let status = |name| As(name, (0, height - 34), (width, 34));
    let mut acts = vec![Corner];
    // The scroll bar goes to the last of the 5,000 orders, and the wheel goes away and back.
    acts.extend(drag((bar, 68), (bar, bottom - 4)));
    acts.extend(click((200, bottom - 12)));
    acts.extend([
        See("mouse-last", vec![whole("keys-last")]),
        To((200, 200)),
        Wheel(-3),
        See(
            "mouse-wheel",
            vec![
                Colour((300, bottom - 12), PAPER),
                // The wheel is at its end when the last row is 6030, nine above 6039. This is the
                // side of its last digit, a colour that neither 6036 nor 6033 has there.
                Colour((39, bottom - 12), [0x28, 0x28, 0x26]),
                As("keys-last", (bar + 14, 40), (width - bar - 20, bottom - 44)),
            ],
        ),
        // The pointer was parked for the picture.
        To((200, 200)),
        Wheel(3),
        See("mouse-wheel-back", vec![whole("keys-last")]),
    ]);
    acts.extend(drag((bar, bottom - 8), (bar, 40)));
    acts.extend(click((200, 122)));
    acts.extend([
        To((200, 147)),
        key("sendkey ctrl 1500"),
        key("mouse_button 1"),
        key("mouse_button 0"),
        pause(1500),
        See("mouse-two", vec![whole("keys-two")]),
    ]);
    acts.extend(drag((bar + 9, 300), (bar + 9 + place.moved, 300)));
    acts.push(See(
        "mouse-split",
        vec![
            Colour((table, 300), TRACK),
            details("keys-split"),
            status("keys-split"),
        ],
    ));
    acts.extend(click((table - 40, 47)));
    acts.extend(click((table - 40, 47)));
    acts.push(See(
        "mouse-sorted",
        vec![
            Colour((table - 18, 45), INK),
            Colour((300, bottom - 37), DARK),
            As("keys-sorted", (10, 62), (table - 22, bottom - 111)),
            details("keys-sorted"),
        ],
    ));
    acts.extend(click((46, 47)));
    acts.push(See(
        "mouse-back",
        vec![
            Colour((300, 97), DARK),
            As("keys-back", (10, 112), (table - 22, bottom - 114)),
        ],
    ));
    acts.extend(click((102, 18)));
    acts.push(See("mouse-customer", vec![page("keys-customer")]));
    acts.extend(click((400, 69)));
    acts.extend([focus("mouse-name", NAME), Do(Step::Type("Ink Works"))]);
    acts.extend(click((400, 173)));
    acts.extend([focus("mouse-phone", PHONE), Do(Step::Type("020 555 0142"))]);
    acts.extend(click((90, 200)));
    acts.extend(click((160, 223)));
    acts.extend(click((400, 271)));
    acts.extend([
        focus("mouse-password", PASSWORD),
        Do(Step::Type("tulip-7731")),
        See("mouse-filled", vec![page("keys-filled")]),
    ]);
    acts.extend(click((175, 18)));
    acts.push(See("mouse-drawing", vec![page("keys-drawing")]));
    acts.extend(click((34, 18)));
    acts.push(See("mouse-again", vec![page("keys-again")]));
    acts.extend(click((252, 18)));
    let mut looks = description(place);
    looks.push(page("keys-description"));
    acts.push(See("mouse-description", looks));
    if place.scrolls() {
        let bar = width - 12;
        acts.extend([
            To((300, 300)),
            Wheel(2),
            See(
                "mouse-description-wheel",
                vec![
                    Colour((bar, 45), TRACK),
                    Colour((bar, 340), FACE),
                    Colour((bar, height - 20), TRACK),
                ],
            ),
        ]);
        acts.extend(drag((bar, 340), (bar, height - 10)));
        let mut looks = description_end(place);
        looks.push(page("keys-description-end"));
        acts.push(See("mouse-description-end", looks));
    }
    acts
}

/// All that happens on one screen, from a terminal in front.
fn walk(place: &Place) -> Vec<Act> {
    let mut acts = vec![
        Do(Step::Type(INSTALL)),
        log("size=310x210 serial=1"),
        log("retired launch"),
    ];
    acts.extend(open(place, PRINT_SHOP, "terminal-first", "launcher-first"));
    acts.extend(by_keys(place));
    acts.extend(close(place, "keys-menu"));
    acts.extend(open(
        place,
        PRINT_SHOP,
        "terminal-second",
        "launcher-second",
    ));
    acts.extend(by_mouse(place));
    acts.extend(close(place, "mouse-menu"));
    // The desktop still opens a window. This is typed at once, on purpose: the window that closed
    // covered all of the terminal on the large screen, and no picture has shown the terminal yet.
    // What a person types right after a window closes has to arrive all the same. So never wait here.
    acts.extend([
        Do(Step::Type("/sys/share/test/signal 320 220\n")),
        log("size=320x220 serial=1"),
        log("retired launch"),
    ]);
    acts
}

/// What the runner gets. The steps borrow their texts from here.
enum Word {
    Step(Step<'static>),
    Command(String),
    Picture(PathBuf, Seen),
}
enum Seen {
    Colour((usize, usize), [u8; 3]),
    As(PathBuf, (usize, usize), (usize, usize)),
}

/// Moves the pointer to a point of the screen. A mouse says at most 127 pixels at a time.
fn go(out: &mut Vec<Word>, pointer: &mut Point, to: Point) {
    while *pointer != to {
        let part = |from: i32, to: i32| (to - from).clamp(-110, 110);
        let (dx, dy) = (part(pointer.0, to.0), part(pointer.1, to.1));
        *pointer = (pointer.0 + dx, pointer.1 + dy);
        out.push(Word::Command(format!("mouse_move {dx} {dy}")));
    }
}

fn words(place: &Place, acts: Vec<Act>, shots: &Path) -> Vec<Word> {
    let on_screen = |(x, y): Point| (place.origin.0 + x, place.origin.1 + y);
    // No point is negative, as the whole window is on the screen.
    let point = |(x, y): Point| (x as usize, y as usize);
    let mut pointer = (0, 0);
    let mut out = Vec::new();
    for act in acts {
        match act {
            Do(step) => out.push(Word::Step(step)),
            Corner => {
                pointer = (0, 0);
                let push = || Word::Command("mouse_move -110 -110".into());
                out.extend(std::iter::repeat_with(push).take(18));
            }
            To(at) => go(&mut out, &mut pointer, on_screen(at)),
            Wheel(notches) => {
                let notch = || Word::Command(format!("mouse_move 0 0 {}", -notches.signum()));
                out.extend(std::iter::repeat_with(notch).take(notches.unsigned_abs() as usize));
            }
            See(name, looks) => {
                if looks.iter().any(|look| matches!(look, As(..))) {
                    go(&mut out, &mut pointer, on_screen(PARK));
                }
                let shot = |name: &str| shots.join(format!("{name}.ppm"));
                for look in looks {
                    let seen = match look {
                        Colour(at, colour) => Seen::Colour(point(on_screen(at)), colour),
                        As(other, at, size) => {
                            Seen::As(shot(other), point(on_screen(at)), point(size))
                        }
                    };
                    out.push(Word::Picture(shot(name), seen));
                }
                let png = shots.join(format!("{name}.png"));
                out.push(Word::Command(format!(
                    "screendump {} -f png",
                    png.display()
                )));
            }
        }
    }
    out
}

fn steps(words: &[Word]) -> Vec<Step<'_>> {
    let mut out = Vec::new();
    for word in words {
        match word {
            Word::Step(step) => out.push(*step),
            Word::Command(command) => out.push(Step::Monitor(command)),
            Word::Picture(capture, seen) => {
                let (reference, at, size) = match seen {
                    Seen::Colour(at, colour) => (qemu::PixelSource::Solid(*colour), *at, (1, 1)),
                    Seen::As(path, at, size) => (qemu::PixelSource::Screenshot(path), *at, *size),
                };
                out.extend([
                    Step::Within(PICTURE),
                    Step::Screendump {
                        capture,
                        wait_for: Some(qemu::PixelMatch {
                            reference,
                            from: at,
                            to: at,
                            alternate: None,
                            size,
                        }),
                    },
                ]);
            }
        }
    }
    out
}

/// `signal W H [TITLE]` as the file `/sys/share/test/signal`.
fn signal(root: &Path, guest: Guest) -> Result<SysFile, String> {
    let dir = root
        .join(boot_parent(guest))
        .join(format!("signal-{}", std::process::id()));
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let built = signal_in(root, guest, &dir);
    // Also after a failed build: its messages say more than the sources, which are in the fixtures.
    fs::remove_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    built
}
fn signal_in(root: &Path, guest: Guest, dir: &Path) -> Result<SysFile, String> {
    let project = dir.join("signal");
    super::create(root, &project)?;
    fs::write(
        project.join("src/main.rs"),
        include_str!("fixtures/signal.rs"),
    )
    .map_err(|e| e.to_string())?;
    let binary = acceptance::build(root, guest, &project, "signal")?;
    let data = fs::read(&binary).map_err(|e| format!("{}: {e}", binary.display()))?;
    Ok(SysFile {
        path: "share/test/signal".into(),
        mode: 0o755,
        data,
    })
}

/// What a check adds to the disposable desktop, which has Print Shop and `signal` by itself.
struct Added {
    /// For the folders of the check, so that nothing of it meets another one.
    name: &'static str,
    /// Files for `/sys`.
    sys: Vec<SysFile>,
    /// Files for `/etc`.
    etc: Vec<(String, Vec<u8>)>,
    /// Makes the services of the second stage from those of the image.
    services: fn(&str) -> Result<String, String>,
    /// Kokoro with the feature `guest-check`, for the place of the sealed one.
    kokoro: Option<Vec<u8>>,
    /// Lines that end the boot, besides those of each boot.
    fail_on: &'static [(&'static str, &'static str)],
}

/// The second stage's services among the files of `/sys`.
const SERVICES: &str = "etc/services.conf";

/// The files of `/sys` for a disk: those of the image, with what the check adds.
fn sys_with(
    image: &[SysFile],
    more: Vec<SysFile>,
    services: fn(&str) -> Result<String, String>,
) -> Result<Vec<SysFile>, String> {
    if let Some(file) = more.iter().find(|f| image.iter().any(|s| s.path == f.path)) {
        return Err(format!("the image has {} by itself", file.path));
    }
    let mut sys = image.to_vec();
    let file = sys
        .iter_mut()
        .find(|f| f.path == SERVICES)
        .ok_or_else(|| format!("the image has no {SERVICES}"))?;
    let text = std::str::from_utf8(&file.data).map_err(|e| format!("{SERVICES}: {e}"))?;
    file.data = services(text)?.into_bytes();
    sys.extend(more);
    Ok(sys)
}

/// Boot a disposable desktop with Print Shop and `signal` in `/sys/share/test` and with what `added`
/// says, sign in as `shelltest` with a terminal in front, and run `steps`. `seconds` is the limit for
/// the whole boot, and each step that waits has one too.
fn boot(
    root: &Path,
    guest: Guest,
    screen: Option<(u32, u32)>,
    added: Added,
    steps: &[Step<'_>],
    seconds: u64,
) -> Result<(), String> {
    let mut more = added.sys;
    for mut file in super::shop_files(root, guest)? {
        file.path.insert_str(0, "share/test/");
        more.push(file);
    }
    more.push(signal(root, guest)?);
    let mut image =
        image::test_image(root, guest, image::Ramdisk::Graphical)?.with_etc_files(added.etc);
    if let Some(program) = &added.kokoro {
        image.use_checked_kokoro(program)?;
    }
    let sys = image.sys().ok_or("missing test sys volume")?;
    let sys = sys_with(sys, more, added.services)?;
    let name = format!("{}-{}", added.name, std::process::id());
    let files = boot_files(root, &name, &image)?;
    image::assemble(root, &image, "sumi.boot=graphical", screen, &files)?;
    let disk = root.join(&files.disk);
    kura::sync_sys(&disk, &sys, kura::now_ns())?;
    let launcher = root.join(files.esp.parent().unwrap()).join("launcher.ppm");
    let mut script = acceptance::signed_in(desktop_memory::selected(), &launcher, screen.is_some());
    script.extend_from_slice(steps);
    let script = acceptance::limited(script);
    let started = std::time::Instant::now();
    acceptance::boot(root, &files, &script, seconds, added.fail_on)?;
    println!(
        "xtask: the boot took {:.0} s",
        started.elapsed().as_secs_f32()
    );
    kura::check_sys_files(&disk, &sys)
}

/// The folder for the pictures of the check `name` on this screen.
fn shots(root: &Path, guest: Guest, name: &str, place: &Place) -> Result<PathBuf, String> {
    let shots = root
        .join(boot_parent(guest))
        .join(format!("{name}-shots-{}", std::process::id()))
        .join(place.name);
    fs::create_dir_all(&shots).map_err(|e| format!("{}: {e}", shots.display()))?;
    Ok(shots)
}

pub(crate) fn check(root: &Path, guest: Guest) -> Result<(), String> {
    for place in [&SMALL, &LARGE] {
        let shots = shots(root, guest, "elements", place)?;
        println!("xtask: pictures of Print Shop: {}", shots.display());
        let words = words(place, walk(place), &shots);
        let added = Added {
            name: "elements",
            sys: Vec::new(),
            etc: Vec::new(),
            services: |text| Ok(text.into()),
            kokoro: None,
            fail_on: &[],
        };
        let ran = boot(root, guest, place.screen, added, &steps(&words), LIMIT);
        tidy(&words);
        ran?;
        println!("xtask: elements-check: the {} screen passed", place.name);
    }
    Ok(())
}

/// Removes the large pictures that were compared, if there is a PNG of the same for people. The one
/// that a failed boot waited for has none and stays, as it shows what was there instead.
fn tidy(words: &[Word]) {
    for word in words {
        if let Word::Picture(capture, _) = word
            && capture.with_extension("png").exists()
        {
            let _ = fs::remove_file(capture);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLACES: [&Place; 2] = [&SMALL, &LARGE];

    #[test]
    fn a_check_changes_the_services_and_adds_files_that_are_new() {
        let file = |path: &str, text: &str| SysFile {
            path: path.into(),
            mode: 0o640,
            data: text.into(),
        };
        let image = [file("bin/ls", "ls"), file(SERVICES, "[service a]\n")];
        let more = || vec![file("share/test/signal", "signal")];
        let sys = sys_with(&image, more(), |text| Ok(format!("{text}\n[service b]\n"))).unwrap();
        let seen: Vec<_> = sys.iter().map(|f| (&*f.path, &*f.data, f.mode)).collect();
        assert_eq!(
            seen,
            [
                ("bin/ls", &b"ls"[..], 0o640),
                (SERVICES, b"[service a]\n\n[service b]\n", 0o640),
                ("share/test/signal", b"signal", 0o640),
            ]
        );
        let same = |text: &str| Ok(text.to_owned());
        assert!(sys_with(&image, vec![file("bin/ls", "")], same).is_err());
        assert!(sys_with(&image[..1], more(), same).is_err());
        assert!(sys_with(&image, more(), |_| Err("no".into())).is_err());
    }

    /// The lines that a passing boot writes for the steps, in their order.
    fn lines(place: &Place) -> Vec<String> {
        let frame = |size: &str, serial| {
            format!(
                "26.866  windowd  client frame 1 pid 39 read+convert=4623us submit=943us size={size} serial={serial}"
            )
        };
        let gone = || "27.100  windowd  retired launch 3 (closed its window)".to_string();
        let mut open = vec![frame("500x320", 1), frame("800x600", 1)];
        if place.screen.is_some() {
            open.push(frame("1912x1138", 2));
        }
        let mut lines = vec![frame("310x210", 1), gone()];
        lines.extend(open.clone());
        lines.extend([frame("310x210", 1), gone(), gone()]);
        lines.extend(open);
        lines.extend([gone(), frame("320x220", 1), gone()]);
        lines
    }

    #[test]
    fn the_steps_of_elements_check_name_real_lines() {
        // The lines above are made with these. If windowd says something else, they change too.
        let client = include_str!("../../../user-std/windowd/src/client.rs");
        assert!(client.contains(
            "client frame {} pid {} read+convert={}us submit={}us size={}x{} serial={}{}"
        ));
        let hub = include_str!("../../../user-std/windowd/src/program/hub.rs");
        assert!(hub.contains("retired launch {} ({why})"));

        for place in PLACES {
            let words = words(place, walk(place), Path::new("shots"));
            let mut steps = steps(&words);
            steps.retain(|step| !matches!(step, Step::Within(_)));
            let lines = lines(place);
            let all: Vec<_> = lines.iter().map(String::as_str).collect();
            assert_eq!(qemu::replay(&steps, &[], &all), Ok(true), "{}", place.name);
            for missing in 0..all.len() {
                let mut fewer = all.clone();
                fewer.remove(missing);
                assert_eq!(
                    qemu::replay(&steps, &[], &fewer),
                    Ok(false),
                    "{} without line {missing}",
                    place.name
                );
            }
        }
    }

    /// No picture comes between a Tab and what is typed into the element after it.
    #[test]
    fn the_keys_do_not_wait_for_the_focus() {
        for place in PLACES {
            let mut first = Vec::new();
            for act in by_keys(place) {
                let Do(Step::Batch(keys)) = act else { continue };
                let (last, tabs) = keys.split_last().unwrap();
                assert!(tabs.iter().all(|key| key.ends_with("tab")), "{keys:?}");
                // The keyboard of a PC holds 16 bytes: three for a key, and as many for Shift.
                let bytes: usize = keys.iter().map(|key| 3 * key.split('-').count()).sum();
                assert!(!tabs.is_empty() && bytes <= 16, "{keys:?}");
                first.push(*last);
            }
            assert_eq!(first, ["shift-i", "0", "spc", "spc", "t", "spc"]);
        }
    }

    /// Each press is in the window and at the point that was meant, however the way is cut.
    #[test]
    fn the_mouse_goes_where_the_walk_says() {
        let name = |path: &Path| path.file_name().unwrap().to_str().unwrap().to_owned();
        for place in PLACES {
            let mut wanted = Vec::new();
            let mut at = None;
            for act in walk(place) {
                match act {
                    To(to) => at = Some(to),
                    Do(Step::Monitor("mouse_button 1")) => wanted.push(at.unwrap()),
                    _ => (),
                }
            }
            // From the far corner of the larger screen.
            let (mut x, mut y) = (1919, 1199);
            let mut pressed = Vec::new();
            for word in words(place, walk(place), Path::new("shots")) {
                match word {
                    Word::Command(command) if command.starts_with("mouse_move") => {
                        let by = command.split(' ').skip(1).map(|n| n.parse().unwrap());
                        let by: Vec<i32> = by.collect();
                        assert!(by.iter().all(|n| n.abs() <= 110), "{command}");
                        if let [dx, dy] = by[..] {
                            (x, y) = ((x + dx).max(0), (y + dy).max(0));
                        } else {
                            assert!(matches!(by[..], [0, 0, 1 | -1]), "{command}");
                            // Parked it is beside everything that scrolls.
                            assert_ne!((x - place.origin.0, y - place.origin.1), PARK);
                        }
                    }
                    Word::Step(Step::Monitor("mouse_button 1")) => {
                        pressed.push((x - place.origin.0, y - place.origin.1));
                    }
                    // A pointer in both pictures has to be at the same place.
                    Word::Picture(capture, seen)
                        if name(&capture).starts_with("keys") || matches!(seen, Seen::As(..)) =>
                    {
                        let at = (x - place.origin.0, y - place.origin.1);
                        assert_eq!(at, PARK, "{}", capture.display());
                    }
                    _ => (),
                }
            }
            assert!(wanted.len() > 15);
            assert_eq!(pressed, wanted, "{}", place.name);
            let (width, height) = place.size;
            assert!(
                pressed
                    .iter()
                    .all(|&(x, y)| (1..width).contains(&x) && (1..height).contains(&y))
            );
        }
    }

    /// The mouse is compared with pictures that are there, page by page, and inside of the window.
    #[test]
    fn each_page_is_used_by_keys_and_by_mouse() {
        for place in PLACES {
            let mut taken = Vec::new();
            for act in walk(place) {
                let See(name, looks) = act else { continue };
                assert!(!looks.is_empty(), "{name} proves nothing");
                for look in looks {
                    let ((x, y), (w, h)) = match look {
                        Colour(at, _) => (at, (1, 1)),
                        As(other, at, size) => {
                            assert!(taken.contains(&other), "{name}: {other}");
                            (at, size)
                        }
                    };
                    assert!(x >= 0 && y >= 0 && w > 0 && h > 0, "{name}");
                    assert!(x + w <= place.size.0 && y + h <= place.size.1, "{name}");
                }
                assert!(!taken.contains(&name), "{name} twice");
                taken.push(name);
            }
            for page in ["last", "customer", "filled", "drawing", "description"] {
                for hand in ["keys", "mouse"] {
                    let name = format!("{hand}-{page}");
                    assert!(taken.contains(&name.as_str()), "{} {name}", place.name);
                }
            }
        }
    }

    #[test]
    fn a_failed_boot_keeps_only_the_picture_it_waited_for() {
        let dir = std::env::temp_dir().join(format!("sumi-elements-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let picture = |name: &str| {
            let capture = dir.join(name).with_extension("ppm");
            fs::write(&capture, "").unwrap();
            Word::Picture(capture, Seen::Colour((0, 0), INK))
        };
        let words = [picture("seen"), picture("seen"), picture("waited-for")];
        fs::write(dir.join("seen.png"), "").unwrap();
        tidy(&words);
        let mut left: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|file| file.unwrap().file_name())
            .collect();
        left.sort();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(left, ["seen.png", "waited-for.ppm"]);
    }
}
