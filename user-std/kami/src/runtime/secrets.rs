//! Letters for a password come into no field in which they can be read, and all others into the field in
//! which the person typed last.
use super::{chips::edit, pointer_input::*, *};
use crate::keys::*;
use std::cell::RefCell;
use sumi_proto::window::{BUTTON, COMMIT_TEXT, KEY, LocalInput};
use sumi_window::hold::LOOK_NS;

const TALK: u64 = 1;
/// Around it.
const AREA: u64 = 77;
/// It asks for the keys when nothing has them.
const ASKS: u64 = 2;
const OTHER: u64 = 3;
const SECRET: u64 = 4;
const INNER: u64 = 5;
const DIALOG: u64 = 20;
const SEND: u64 = 7;
/// In the walk below, a password that is no longer there. If one comes with the same key, it is a new one.
const GONE: u64 = 8;
const SIZE: (u32, u32) = (300, 500);
const MS: u64 = 1_000_000;
/// How long nobody presses a key, in ms, before one counts again: if the password is still there, and if
/// it is gone.
const LOOK: u64 = LOOK_NS / MS;
const GONE_FOR: u64 = 2000;

/// What is in the dialog, if one is open.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Asks {
    Nothing,
    Text,
    Button,
    List,
    Field,
    Secret,
}
/// Two fields, a password and a text, and what the app does with them. It has the time of a desktop.
struct Rig {
    scene: Scene,
    talk: State<bool>,
    /// How many lines it has. The area around one line has no bar.
    lines: State<usize>,
    /// The app wants the focus in the other field.
    wants: State<bool>,
    secret: State<bool>,
    dialog: State<Asks>,
    /// Of the two fields and of the one in the dialog.
    texts: [State<String>; 3],
    /// The row in the list of the dialog.
    row: State<Vec<u64>>,
    /// What was sent or pressed.
    sent: Rc<RefCell<Vec<u64>>>,
    now: u64,
}
impl Rig {
    fn new() -> Self {
        let (talk, secret) = (State::new(true), State::new(true));
        let dialog = State::new(Asks::Nothing);
        let texts = [(); 3].map(|()| State::new(String::new()));
        let sent = Rc::<RefCell<Vec<u64>>>::default();
        let all = (secret.clone(), dialog.clone(), texts.clone(), sent.clone());
        let wants = State::new(false);
        let (there, wanted) = (talk.clone(), wants.clone());
        let lines = State::new(60);
        let long = lines.clone();
        let row = State::new(vec![1]);
        let picked = row.clone();
        let scene = Scene::new(move |_| {
            let (secret, dialog, texts, sent) = &all;
            let field = |at: usize, key| {
                let sent = sent.clone();
                let field = TextEditor::new(texts[at].binding()).key(key);
                field.on_key(move |code, _, _| {
                    if code == RETURN {
                        sent.borrow_mut().push(key)
                    }
                    code == RETURN
                })
            };
            let send = sent.clone();
            let lines = Paragraph::new("One line.\n".repeat(long.get())).key(TALK);
            let mut views = Vec::new();
            if there.get() {
                views.push(Scroll::new(lines).key(AREA))
            }
            views.extend([
                field(0, ASKS).autofocus(true),
                field(1, OTHER).autofocus(wanted.get()),
                Button::new("Send", move || send.borrow_mut().push(SEND)).key(SEND),
            ]);
            if secret.get() {
                let sent = sent.clone();
                views.push(Password::new(SECRET, "Password").on_key(move |code, _, _| {
                    if code == RETURN {
                        sent.borrow_mut().push(SECRET)
                    }
                    code == RETURN
                }))
            }
            let inner = match dialog.get() {
                Asks::Nothing => None,
                Asks::Text => Some(Paragraph::new("Sure?").key(INNER)),
                Asks::Button => {
                    let sent = sent.clone();
                    Some(Button::new("Stop", move || sent.borrow_mut().push(INNER)).key(INNER))
                }
                Asks::List => {
                    let rows = (1..=20).map(|row| (row, format!("Row {row}"))).collect();
                    Some(FileTree::new(rows, picked.binding()).key(INNER))
                }
                Asks::Field => Some(field(2, INNER).autofocus(true)),
                Asks::Secret => Some(Password::new(INNER, "Pin").autofocus(true)),
            };
            // Each one is a dialog of its own, also if it comes right after another one.
            let dialog = DIALOG + dialog.get() as u64;
            views.extend(inner.map(|inner| Dialog::new(inner).key(dialog)));
            Column::new(views)
        });
        let mut rig = Self {
            scene,
            talk,
            lines,
            wants,
            secret,
            dialog,
            texts,
            row,
            sent,
            now: 1000 * MS,
        };
        rig.show();
        rig
    }
    fn draw(&mut self) {
        let (w, h) = SIZE;
        self.scene.update(w, h, 1).unwrap();
        let mut pixels = vec![0; (w * h) as usize];
        let mut c = Canvas::new(&mut pixels, w, h, w as usize, 1, Format::Opaque).unwrap();
        self.scene.paint(&mut c, true).unwrap()
    }
    /// A new picture is made and comes on the screen.
    fn show(&mut self) {
        self.draw();
        self.scene.picture_sent();
        self.scene.picture_ended(true, self.now)
    }
    fn later(&mut self, ms: u64) {
        self.now += ms * MS
    }
    fn input(&mut self, input: LocalInput, text: Option<&str>) {
        let input = LocalInput {
            time_ns: self.now,
            ..input
        };
        let edits = text.map(|text| edit(COMMIT_TEXT, text));
        let edits = edits.into_iter().collect();
        self.scene.dispatch_input(vec![input], edits).unwrap()
    }
    fn key(&mut self, code: u16) {
        self.input(event(KEY, code, 1, (0, 0)), None)
    }
    fn types(&mut self, words: &str) {
        for letter in words.chars() {
            self.input(event(KEY, A, 1, (0, 0)), Some(&letter.to_string()))
        }
    }
    /// Returns whether it can be clicked.
    fn click(&mut self, key: u64) -> bool {
        self.click_with(1, key)
    }
    fn click_with(&mut self, button: u16, key: u64) -> bool {
        let id = self.scene.id(key).filter(|id| self.scene.tree.active(*id));
        let Some(r) = id.and_then(|id| self.scene.tree.bounds(id)) else {
            return false;
        };
        let at = (r.x + r.w as i32 / 2, r.y + r.h as i32 / 2);
        for down in [1, 0] {
            self.input(event(BUTTON, button, down, at), None)
        }
        true
    }
    fn read(&self) -> [String; 3] {
        self.texts.each_ref().map(State::get)
    }
    fn focus(&self) -> Option<u64> {
        self.scene.focused_key()
    }
    fn secret_text(&mut self) -> String {
        let id = self.scene.id(SECRET).unwrap();
        self.scene.take_secret(id).unwrap()
    }
}
/// The three texts, in the order of the fields.
fn texts(asks: &str, other: &str, inner: &str) -> [String; 3] {
    [asks, other, inner].map(str::to_owned)
}

/// The field in the dialog had the focus last, but it is gone. The one from before is still there.
#[test]
fn after_a_dialog_the_letters_go_where_they_went_before() {
    for from in [OTHER, SECRET] {
        for asks in [Asks::Text, Asks::Field, Asks::Secret] {
            let mut rig = Rig::new();
            rig.click(from);
            rig.types("ab");
            rig.click(TALK);
            rig.dialog.set(asks);
            rig.show();
            rig.later(600);
            assert!(rig.click(INNER));
            rig.types("n");
            rig.show();
            rig.dialog.set(Asks::Nothing);
            rig.show();
            rig.later(GONE_FOR);
            assert_eq!(rig.focus(), Some(TALK), "{asks:?}");
            rig.types("cd");
            assert_eq!(rig.focus(), Some(from), "{asks:?}");
            let inner = if asks == Asks::Field { "n" } else { "" };
            if from == SECRET {
                assert_eq!(rig.secret_text(), "abcd");
                assert_eq!(rig.read(), texts("", "", inner))
            } else {
                assert_eq!(rig.read(), texts("", "abcd", inner))
            }
        }
    }
}
/// How a password goes while somebody types for it, which field has the letters after that, and how long
/// there must be no key.
type Goes = fn(&mut Rig);
const WAYS: [(&str, Goes, u64, u64); 4] = [
    ("gone", |rig| rig.secret.set(false), ASKS, GONE_FOR),
    (
        "gone behind a text",
        |rig| {
            rig.click(TALK);
            rig.secret.set(false)
        },
        ASKS,
        GONE_FOR,
    ),
    (
        "a dialog opens",
        |rig| rig.dialog.set(Asks::Field),
        INNER,
        LOOK,
    ),
    (
        "its dialog closes",
        |rig| {
            rig.click(OTHER);
            rig.dialog.set(Asks::Secret);
            rig.show();
            rig.later(600);
            rig.types("ab");
            rig.dialog.set(Asks::Nothing)
        },
        OTHER,
        GONE_FOR,
    ),
];
#[test]
fn what_is_typed_for_a_password_that_goes_comes_nowhere() {
    for (way, goes, then, wait) in WAYS {
        let start = || {
            let mut rig = Rig::new();
            rig.click(SECRET);
            rig.types("ab");
            goes(&mut rig);
            // Before there is a new picture, and just after it.
            rig.types("c");
            rig.later(wait + 200);
            rig.types("d");
            rig.show();
            rig.later(wait - 1);
            rig.types("e");
            // Each key begins the time anew.
            rig.later(wait - 1);
            rig.key(SPACE);
            rig.key(RETURN);
            rig.later(wait - 1);
            rig.types("f");
            assert_eq!(rig.read(), texts("", "", ""), "{way}");
            assert!(Responder::new(&rig.scene, true, false).is_none(), "{way}");
            // As the paste of a tool bar does. Outside of any input it is the app that pastes.
            rig.scene.clipboard = "p".into();
            rig.scene.pressed = Some(rig.now);
            assert!(rig.scene.invoke(Command::Paste).is_err(), "{way}");
            assert!(rig.sent.borrow().is_empty(), "{way}");
            rig
        };
        let right = |its: &str| {
            [ASKS, OTHER, INNER].map(|key| if key == then { its } else { "" }.to_owned())
        };
        // The person has looked up.
        let mut rig = start();
        rig.later(wait);
        rig.types("gh");
        assert_eq!(rig.read(), right("gh"), "{way}");
        // Or goes to a field, also with Tab.
        let mut rig = start();
        assert!(rig.click(then));
        rig.types("gh");
        rig.key(RETURN);
        assert_eq!(rig.read(), right("gh"), "{way}");
        assert_eq!(rig.sent.take(), [then], "{way}");
        if way == "gone" {
            let mut rig = start();
            rig.key(TAB);
            assert_eq!(rig.focus(), Some(OTHER));
            rig.types("gh");
            assert_eq!(rig.read(), texts("", "gh", ""))
        }
        // A click on a text chooses no field.
        let mut rig = start();
        rig.click(TALK);
        rig.types("gh");
        assert_eq!(rig.read(), texts("", "", ""), "{way}")
    }
}
/// Return was for the password. Held, it would act later on something else.
#[test]
fn a_key_that_was_held_for_a_password_does_nothing_later() {
    let mut rig = Rig::new();
    rig.click(SECRET);
    rig.secret.set(false);
    rig.input(event(KEY, B, 1, (0, 0)), Some("b"));
    rig.show();
    rig.later(3000);
    for _ in 0..3 {
        rig.input(event(KEY, B, 2, (0, 0)), Some("b"))
    }
    assert_eq!(rig.read(), texts("", "", ""));
    rig.later(3000);
    rig.input(event(KEY, B, 1, (0, 0)), Some("b"));
    assert_eq!(rig.read(), texts("b", "", ""));
    // Also if the person has gone to a field meanwhile.
    rig.secret.set(true);
    rig.show();
    rig.click(SECRET);
    rig.secret.set(false);
    rig.key(RETURN);
    rig.show();
    rig.click(ASKS);
    rig.input(event(KEY, RETURN, 2, (0, 0)), None);
    assert!(rig.sent.borrow().is_empty());
    rig.key(RETURN);
    assert_eq!(rig.sent.take(), [ASKS])
}
/// Whoever has left the password for something else types for that.
#[test]
fn a_password_that_was_left_holds_nothing_back() {
    let mut rig = Rig::new();
    rig.click(SECRET);
    rig.types("ab");
    rig.click(OTHER);
    rig.secret.set(false);
    rig.types("c");
    assert_eq!(rig.read(), texts("", "c", ""));
    rig.secret.set(true);
    rig.show();
    rig.click(SECRET);
    rig.types("ab");
    rig.click(SEND);
    rig.secret.set(false);
    rig.show();
    rig.key(RETURN);
    assert_eq!(rig.sent.take(), [SEND; 2]);
    // One that comes back has its letters at once.
    rig.secret.set(true);
    rig.show();
    rig.click(SECRET);
    rig.secret.set(false);
    rig.show();
    rig.types("d");
    rig.secret.set(true);
    rig.show();
    rig.click(SECRET);
    rig.types("ef");
    assert_eq!(rig.secret_text(), "ef");
    assert_eq!(rig.read(), texts("", "c", ""))
}
/// The password is still there, so the letters are for that.
#[test]
fn letters_go_to_the_password_if_only_the_text_goes() {
    let mut rig = Rig::new();
    rig.click(SECRET);
    rig.types("ab");
    rig.click(TALK);
    rig.talk.set(false);
    rig.types("c");
    rig.show();
    rig.types("d");
    assert_eq!(rig.secret_text(), "abcd");
    assert_eq!(rig.read(), texts("", "", ""))
}
/// Nobody can read them there.
#[test]
fn letters_for_a_password_go_on_in_another_password() {
    let mut rig = Rig::new();
    let there = rig.secret.clone();
    rig.scene = Scene::new(move |_| match there.get() {
        true => Password::new(SECRET, "Password").autofocus(true),
        false => Password::new(OTHER, "Again").autofocus(true),
    });
    rig.show();
    rig.types("ab");
    rig.secret.set(false);
    rig.types("cd");
    let other = rig.scene.id(OTHER).unwrap();
    assert_eq!(rig.scene.take_secret(other).unwrap(), "cd")
}
/// Also if a click on a text brings them there.
#[test]
fn from_a_text_letters_go_on_in_another_password() {
    let mut rig = Rig::new();
    rig.click(SECRET);
    rig.click(SEND);
    for asks in [Asks::Secret, Asks::Nothing] {
        rig.dialog.set(asks);
        rig.show()
    }
    rig.types("a");
    assert_eq!(rig.secret_text(), "");
    rig.click(TALK);
    rig.types("b");
    assert_eq!(rig.secret_text(), "b");
    assert_eq!(rig.read(), texts("", "", ""))
}
/// The person looks at the keyboard and types the end of the password and Return.
#[test]
fn a_dialog_over_a_password_takes_no_key_at_first() {
    let all = [
        Asks::Text,
        Asks::Button,
        Asks::List,
        Asks::Field,
        Asks::Secret,
    ];
    for asks in all {
        let start = || {
            let mut rig = Rig::new();
            rig.click(SECRET);
            rig.types("ab");
            rig.dialog.set(asks);
            rig
        };
        let untouched = |rig: &mut Rig| {
            assert!(rig.sent.borrow().is_empty(), "{asks:?}");
            assert_eq!(rig.row.get(), [1], "{asks:?}");
            assert_eq!(rig.read(), texts("", "", ""), "{asks:?}");
            if asks == Asks::Secret {
                let id = rig.scene.id(INNER).unwrap();
                assert_eq!(rig.scene.take_secret(id).unwrap(), "")
            }
        };
        let all_keys = |rig: &mut Rig| {
            rig.types("c");
            for code in [SPACE, RETURN, DOWN] {
                rig.key(code)
            }
        };
        // What works then, by its own key.
        let works = |rig: &mut Rig| match asks {
            Asks::Button => {
                rig.key(SPACE);
                rig.key(RETURN);
                assert_eq!(rig.sent.take(), [INNER; 2])
            }
            Asks::List => {
                rig.row.set(vec![1]);
                rig.key(DOWN);
                assert_eq!(rig.row.get(), [2])
            }
            Asks::Field => {
                rig.types("d");
                rig.key(RETURN);
                assert_eq!(rig.read(), texts("", "", "d"));
                assert_eq!(rig.sent.take(), [INNER])
            }
            Asks::Secret => {
                rig.types("d");
                let id = rig.scene.id(INNER).unwrap();
                assert_eq!(rig.scene.take_secret(id).unwrap(), "d")
            }
            _ => (),
        };
        // Before its first picture, and after it as long as the keys go on.
        let mut rig = start();
        all_keys(&mut rig);
        rig.later(1000);
        all_keys(&mut rig);
        rig.show();
        for _ in 0..3 {
            rig.later(400);
            all_keys(&mut rig);
            // Another window of the same dialog changes nothing.
            rig.talk.set(!rig.talk.get());
            rig.show()
        }
        untouched(&mut rig);
        rig.later(500);
        works(&mut rig);
        // Tab may still be for what is behind it, until the dialog was there for a while. Then it counts,
        // also right after another key.
        let mut rig = start();
        rig.key(TAB);
        rig.key(RETURN);
        rig.show();
        rig.key(TAB);
        rig.key(RETURN);
        rig.later(499);
        rig.key(TAB);
        all_keys(&mut rig);
        rig.later(1);
        all_keys(&mut rig);
        rig.input(event(KEY, TAB, 2, (0, 0)), None);
        all_keys(&mut rig);
        untouched(&mut rig);
        rig.key(TAB);
        works(&mut rig);
        let mut rig = start();
        rig.key(RETURN);
        rig.show();
        untouched(&mut rig);
        rig.click(INNER);
        rig.sent.take();
        works(&mut rig);
        // Over anything else a dialog has the keys at once.
        let mut rig = start();
        rig.dialog.set(Asks::Nothing);
        rig.show();
        rig.click(OTHER);
        rig.dialog.set(asks);
        works(&mut rig)
    }
}
/// It was only there for a moment, and the password has the keys again.
#[test]
fn a_password_goes_on_after_a_dialog() {
    let mut rig = Rig::new();
    rig.click(SECRET);
    rig.types("ab");
    rig.dialog.set(Asks::Button);
    rig.types("c");
    rig.dialog.set(Asks::Nothing);
    rig.types("d");
    assert_eq!(rig.secret_text(), "abd")
}
/// Nobody types outside of an input, and the app may paste at any time.
#[test]
fn a_paste_by_the_app_is_not_for_a_password() {
    let mut rig = Rig::new();
    rig.click(SECRET);
    rig.types("ab");
    rig.secret.set(false);
    rig.show();
    rig.types("c");
    rig.scene.clipboard = "p".into();
    rig.scene.pressed = Some(rig.now);
    assert_eq!(rig.scene.invoke(Command::Paste), Err(Reject::Disabled));
    rig.scene.pressed = None;
    rig.scene.invoke(Command::Paste).unwrap();
    assert_eq!(rig.read().concat(), "p")
}
/// The desktop can leave a picture out. Then the person still sees the password.
#[test]
fn a_picture_that_nobody_saw_does_not_begin_the_time() {
    let mut rig = Rig::new();
    rig.click(SECRET);
    rig.secret.set(false);
    rig.draw();
    rig.scene.picture_sent();
    rig.scene.picture_ended(false, rig.now);
    rig.later(3000);
    rig.types("a");
    assert_eq!(rig.read(), texts("", "", ""));
    rig.show();
    rig.later(GONE_FOR);
    rig.types("b");
    assert_eq!(rig.read(), texts("b", "", ""))
}
/// A scene that no desktop shows goes by the time that it is told. Without one it waits for a field.
#[test]
fn without_a_desktop_the_time_is_the_one_of_the_app() {
    for told in [true, false] {
        let mut rig = Rig::new();
        let at = |rig: &mut Rig, ms: u64| {
            if told {
                rig.scene.set_time(Duration::from_millis(ms))
            }
            rig.draw()
        };
        at(&mut rig, 0);
        rig.scene.focus(rig.scene.id(SECRET).unwrap()).unwrap();
        rig.secret.set(false);
        rig.scene.commit_text("a");
        at(&mut rig, 10);
        rig.scene.commit_text("b");
        at(&mut rig, 2010);
        rig.scene.commit_text("c");
        assert_eq!(rig.read()[0], if told { "c" } else { "" });
        rig.scene.focus(rig.scene.id(ASKS).unwrap()).unwrap();
        rig.scene.commit_text("d");
        assert_eq!(rig.read()[0], if told { "cd" } else { "d" })
    }
}

/// The app moves the focus into a dialog and takes the password away with it. The person has not gone
/// anywhere, and types on.
#[test]
fn nobody_leaves_a_password_by_a_dialog() {
    let all = [
        Asks::Text,
        Asks::Button,
        Asks::List,
        Asks::Field,
        Asks::Secret,
    ];
    for (first, second) in all.iter().flat_map(|a| all.map(|b| (*a, b))) {
        let mut rig = Rig::new();
        rig.click(SECRET);
        for asks in [first, second, Asks::Nothing] {
            rig.types("a");
            rig.later(120);
            if asks == Asks::Nothing {
                rig.secret.set(false)
            }
            rig.dialog.set(asks);
            rig.show();
            rig.later(120)
        }
        rig.types("er2");
        rig.key(RETURN);
        assert_eq!(rig.read(), texts("", "", ""), "{first:?}, {second:?}");
        assert!(rig.sent.borrow().is_empty());
        rig.later(GONE_FOR);
        rig.types("b");
        assert_eq!(rig.read(), texts("b", "", ""), "{first:?}, {second:?}")
    }
}
/// Who has looked up and typed in a dialog types for that, also if both go at once.
#[test]
fn whoever_has_looked_up_has_left_the_password() {
    let mut rig = Rig::new();
    rig.click(SECRET);
    rig.types("ab");
    rig.dialog.set(Asks::Field);
    rig.show();
    rig.types("c");
    rig.later(500);
    rig.types("d");
    rig.secret.set(false);
    rig.dialog.set(Asks::Nothing);
    rig.show();
    rig.types("e");
    assert_eq!(rig.read(), texts("e", "", "d"))
}
/// As long as the password is there, the app may move the focus, and the letters go with it. They are
/// held back when the password goes, unless the person has gone to that field.
#[test]
fn a_move_by_the_app_counts_only_while_the_password_is_there() {
    for goes in [false, true] {
        let mut rig = Rig::new();
        rig.click(SECRET);
        rig.types("ab");
        rig.wants.set(true);
        rig.show();
        rig.types("c");
        assert_eq!(rig.read(), texts("", "c", ""));
        if goes {
            rig.click(OTHER);
        }
        rig.secret.set(false);
        rig.show();
        rig.types("d");
        assert_eq!(rig.read(), texts("", if goes { "cd" } else { "c" }, ""));
        rig.later(GONE_FOR);
        rig.types("e");
        assert_eq!(rig.read(), texts("", if goes { "cde" } else { "ce" }, ""))
    }
}
/// People who look for each key. Nobody can read what they type after the password has gone.
#[test]
fn slow_letters_for_a_password_that_is_gone_come_nowhere() {
    for gap in [200, 700, 1500, 1999, 2000] {
        let mut rig = Rig::new();
        rig.click(SECRET);
        rig.types("ab");
        rig.secret.set(false);
        rig.show();
        for _ in 0..4 {
            rig.later(gap);
            rig.types("c");
            rig.show()
        }
        rig.key(RETURN);
        let read = if gap < GONE_FOR { "" } else { "cccc" };
        assert_eq!(rig.read(), texts(read, "", ""), "{gap}");
        assert_eq!(rig.sent.borrow().is_empty(), gap < GONE_FOR, "{gap}")
    }
}
/// The app has moved them there. A pause, and they have seen it and type for the new field, also when the
/// password goes much later.
#[test]
fn whoever_has_seen_a_move_by_the_app_has_left_the_password() {
    for (seen, gap) in [(true, 500), (true, 499), (false, 500)] {
        let mut rig = Rig::new();
        rig.click(SECRET);
        rig.types("ab");
        rig.wants.set(true);
        if seen {
            rig.show()
        } else {
            rig.draw()
        }
        rig.later(gap);
        rig.types("c");
        for _ in 0..100 {
            rig.later(200);
            rig.types("d")
        }
        let first = format!("c{}", "d".repeat(100));
        // The letters go there in any case.
        assert_eq!(rig.read(), texts("", &first, ""));
        rig.secret.set(false);
        rig.show();
        rig.later(100);
        rig.types("e");
        let left = seen && gap == 500;
        let all = if left { first + "e" } else { first };
        assert_eq!(rig.read(), texts("", &all, ""), "{seen}, {gap}")
    }
}
/// With Return the password is typed. What comes next is for what is there then.
#[test]
fn a_return_that_the_password_took_leaves_it() {
    let sent = |rig: &mut Rig| {
        rig.click(SECRET);
        rig.types("ab");
        rig.key(RETURN);
        assert_eq!(rig.sent.take(), [SECRET])
    };
    let mut rig = Rig::new();
    sent(&mut rig);
    rig.dialog.set(Asks::Button);
    rig.show();
    rig.key(RETURN);
    assert_eq!(rig.sent.take(), [INNER]);
    // The key is still down. That is no new one.
    let mut rig = Rig::new();
    sent(&mut rig);
    rig.dialog.set(Asks::Field);
    rig.show();
    rig.later(600);
    rig.input(event(KEY, RETURN, 2, (0, 0)), None);
    assert!(rig.sent.borrow().is_empty());
    rig.key(RETURN);
    assert_eq!(rig.sent.take(), [INNER]);
    let mut rig = Rig::new();
    sent(&mut rig);
    rig.secret.set(false);
    rig.show();
    rig.types("c");
    assert_eq!(rig.read(), texts("c", "", ""));
    // It was the wrong one, and they type it anew.
    for picture in [false, true] {
        let mut rig = Rig::new();
        sent(&mut rig);
        if picture {
            rig.show()
        }
        rig.types("c");
        rig.secret.set(false);
        rig.show();
        rig.types("d");
        assert_eq!(rig.read(), texts("", "", ""))
    }
}
/// Whoever goes back into it, with a click or with Tab, types for it again.
#[test]
fn whoever_goes_back_after_the_return_types_for_the_password() {
    for (tab, dialog) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut rig = Rig::new();
        rig.click(SECRET);
        rig.key(RETURN);
        assert_eq!(rig.sent.take(), [SECRET]);
        if tab {
            rig.click(SEND);
            rig.key(TAB)
        } else {
            rig.click(SECRET);
            // The Return is still down.
            rig.input(event(KEY, RETURN, 2, (0, 0)), None);
            assert!(rig.sent.borrow().is_empty())
        }
        assert_eq!(rig.focus(), Some(SECRET));
        rig.secret.set(dialog);
        rig.dialog
            .set(if dialog { Asks::Field } else { Asks::Nothing });
        rig.show();
        rig.types("x");
        assert_eq!(rig.read(), texts("", "", ""), "Tab {tab}, dialog {dialog}")
    }
}
/// A password that comes with the same key is another one, and that took no Return.
#[test]
fn a_new_password_is_not_the_one_that_took_the_return() {
    let mut rig = Rig::new();
    rig.click(SECRET);
    rig.key(RETURN);
    assert_eq!(rig.sent.take(), [SECRET]);
    for there in [false, true] {
        rig.secret.set(there);
        rig.show()
    }
    rig.click(SECRET);
    rig.secret.set(false);
    rig.show();
    rig.dialog.set(Asks::Field);
    rig.show();
    rig.later(LOOK + 100);
    rig.types("x");
    assert_eq!(rig.read(), texts("", "", ""));
    rig.later(GONE_FOR);
    rig.types("y");
    assert_eq!(rig.read(), texts("", "", "y"))
}
/// Nobody took this Return, so it says nothing.
/// A key that goes on nowhere is still for the password.
#[test]
fn a_return_that_the_password_refuses_does_not_leave_it() {
    let (there, text) = (State::new(true), State::new(String::new()));
    let (secret, read) = (there.clone(), text.clone());
    let mut rig = Rig::new();
    rig.scene = Scene::new(move |_| {
        let mut views = vec![TextEditor::new(read.binding()).key(ASKS).autofocus(true)];
        if secret.get() {
            views.push(Password::new(SECRET, "Password").on_key(|_, _, _| false))
        }
        Column::new(views)
    });
    rig.show();
    rig.click(SECRET);
    rig.types("ab");
    rig.key(RETURN);
    there.set(false);
    rig.show();
    rig.types("c");
    assert_eq!(text.get(), "")
}
const LEFT_SHIFT: u16 = 0xe1;
impl Rig {
    fn shift(&mut self, value: i32) {
        self.input(event(KEY, LEFT_SHIFT, value, (0, 0)), None)
    }
}
/// Each capital letter is two keys, and a pause is one between two of these.
#[test]
fn shift_is_a_key_but_ends_nothing() {
    for gone in [false, true] {
        let quiet = if gone { GONE_FOR } else { LOOK };
        let start = || {
            let mut rig = Rig::new();
            rig.click(SECRET);
            rig.types("ab");
            rig.secret.set(!gone);
            rig.dialog
                .set(if gone { Asks::Nothing } else { Asks::Field });
            rig.show();
            rig
        };
        let read = |rig: &Rig| rig.read()[usize::from(!gone) * 2].clone();
        let mut rig = start();
        for _ in 0..3 {
            rig.later(quiet * 3 / 4);
            rig.shift(1);
            rig.later(quiet / 2);
            rig.types("C");
            rig.shift(0);
            rig.show()
        }
        assert_eq!(read(&rig), "", "gone: {gone}");
        // As long as it is held it repeats.
        rig.shift(1);
        for _ in 0..4 {
            rig.later(quiet * 3 / 4);
            rig.shift(2)
        }
        rig.later(quiet - 1);
        rig.types("C");
        assert_eq!(read(&rig), "", "gone: {gone}");
        // Whoever has waited can begin with a capital letter, also with a slow one.
        for slow in [10, quiet / 2] {
            let mut rig = start();
            rig.later(quiet);
            rig.shift(1);
            rig.later(slow);
            rig.shift(2);
            rig.later(slow);
            rig.types("Cd");
            assert_eq!(read(&rig), "Cd", "gone: {gone}")
        }
        // But it does nothing itself, so the password is still the one they type for.
        let mut rig = start();
        rig.later(quiet);
        rig.shift(1);
        rig.dialog.set(Asks::Nothing);
        rig.secret.set(false);
        rig.show();
        rig.types("C");
        assert_eq!(rig.read(), texts(if gone { "C" } else { "" }, "", ""))
    }
}
#[test]
fn a_held_key_begins_the_pause_anew_each_time() {
    let mut rig = Rig::new();
    rig.click(SECRET);
    rig.types("ab");
    rig.dialog.set(Asks::Field);
    rig.show();
    rig.key(A);
    for _ in 0..3 {
        rig.later(400);
        rig.input(event(KEY, A, 2, (0, 0)), Some("a"))
    }
    rig.later(LOOK - 1);
    rig.types("c");
    assert_eq!(rig.read(), texts("", "", ""));
    rig.later(LOOK);
    rig.types("c");
    assert_eq!(rig.read(), texts("", "", "c"))
}
/// The first password goes, and a dialog opens. If it has a password of its own, nobody can read there.
#[test]
fn a_dialog_after_a_password_that_is_gone() {
    for (asks, ms, reads) in [
        (Asks::Secret, LOOK - 1, false),
        (Asks::Secret, LOOK, true),
        (Asks::Field, LOOK, false),
        (Asks::Field, GONE_FOR - 1, false),
        (Asks::Field, GONE_FOR, true),
    ] {
        for at_once in [false, true] {
            let mut rig = Rig::new();
            rig.click(SECRET);
            rig.types("ab");
            rig.secret.set(false);
            if !at_once {
                rig.show()
            }
            rig.dialog.set(asks);
            rig.show();
            rig.later(ms);
            rig.types("c");
            let read = match asks {
                Asks::Secret => {
                    let id = rig.scene.id(INNER).unwrap();
                    rig.scene.take_secret(id).unwrap()
                }
                _ => rig.read()[2].clone(),
            };
            assert_eq!(read, ["", "c"][usize::from(reads)], "{asks:?}, {ms}")
        }
    }
    // Tab is a choice once the dialog was there for 500 ms, although the password is gone.
    for (ms, sent) in [(LOOK - 1, vec![]), (LOOK, vec![INNER])] {
        let mut rig = Rig::new();
        rig.click(SECRET);
        rig.types("ab");
        rig.secret.set(false);
        rig.dialog.set(Asks::Button);
        rig.show();
        rig.later(ms);
        rig.key(TAB);
        rig.key(RETURN);
        assert_eq!(rig.sent.take(), sent, "{ms}")
    }
}
/// The keys were on a text or on the area around it, and nobody has asked for them: it takes none any more.
/// Kami has to choose another element, and the person has not left the password.
#[test]
fn if_kami_moves_the_focus_it_goes_to_the_password() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum How {
        Larger,
        Shorter,
        Removed,
        /// With all of the text also what had the focus before it.
        RemovedWithButton,
    }
    for (way, how, can_type) in ["text", "tab", "button"]
        .into_iter()
        .flat_map(|way| {
            use How::*;
            [Larger, Shorter, Removed, RemovedWithButton].map(|how| (way, how))
        })
        .flat_map(|(way, how)| [(way, how, true), (way, how, false)])
    {
        let (lines, button, on) = (State::new(30), State::new(true), State::new(true));
        let text = State::new(String::new());
        let sent = Rc::new(Cell::new(0));
        let its = (
            lines.clone(),
            button.clone(),
            on.clone(),
            text.clone(),
            sent.clone(),
        );
        let mut rig = Rig::new();
        rig.scene = Scene::new(move |_| {
            let (lines, button, on, text, sent) = its.clone();
            let mut views = vec![
                TextEditor::new(text.binding()).key(ASKS).autofocus(true),
                Password::new(SECRET, "Password").read_only(!on.get()),
            ];
            if lines.get() > 0 {
                let words = Paragraph::new("One line.\n".repeat(lines.get())).key(TALK);
                views.push(Scroll::new(words).padding(12).key(AREA))
            }
            if button.get() {
                let press = move || sent.set(sent.get() + 1);
                views.push(Button::new("Send", press).key(SEND).grow(0))
            }
            Column::new(views)
        });
        rig.show();
        rig.click(SECRET);
        rig.types("ab");
        match way {
            "text" => assert!(rig.click(TALK)),
            "button" => {
                rig.click(SEND);
                rig.click(TALK);
            }
            _ => rig.key(TAB),
        }
        let to = if way == "tab" { AREA } else { TALK };
        assert_eq!(rig.focus(), Some(to), "{way}");
        sent.set(0);
        on.set(can_type);
        match how {
            How::Larger => {
                rig.scene.update(300, 1500, 1).unwrap();
                rig.scene.picture_sent();
                rig.scene.picture_ended(true, rig.now)
            }
            How::Shorter => lines.set(1),
            How::Removed => lines.set(0),
            How::RemovedWithButton => {
                lines.set(0);
                button.set(false)
            }
        }
        if how != How::Larger {
            rig.show()
        }
        let said = format!("{way}, {how:?}, {can_type}");
        rig.later(120);
        rig.types("cd");
        rig.key(RETURN);
        rig.types("e");
        assert_eq!((text.get().as_str(), sent.get()), ("", 0), "{said}");
        let secret = rig.secret_text();
        if can_type {
            assert_eq!(secret, "abcde", "{said}");
            assert_eq!(rig.focus(), Some(SECRET), "{said}")
        } else {
            assert_eq!(secret, "ab", "{said}")
        }
    }
}
#[test]
fn what_the_app_asks_for_goes_before_the_password() {
    let mut rig = Rig::new();
    rig.click(SECRET);
    rig.types("ab");
    let area = rig.scene.id(AREA).unwrap();
    rig.scene.focus(area).unwrap();
    rig.talk.set(false);
    rig.wants.set(true);
    rig.show();
    rig.types("c");
    assert_eq!(rig.read(), texts("", "c", ""))
}
/// The app has asked for the focus, and then the field to which it went is gone. The person has not left the
/// password.
#[test]
fn if_the_field_of_the_app_goes_the_letters_go_to_the_password() {
    for on_text in [false, true] {
        let (wants, text) = (State::new(false), State::new(String::new()));
        let (other, read) = (wants.clone(), text.clone());
        let mut rig = Rig::new();
        rig.scene = Scene::new(move |_| {
            let field = |key| TextEditor::new(read.binding()).key(key).autofocus(true);
            let mut views = vec![
                Paragraph::new("A line.").key(TALK),
                field(ASKS),
                Password::new(SECRET, "Password"),
            ];
            if other.get() {
                views.push(field(OTHER))
            }
            Column::new(views)
        });
        rig.show();
        rig.click(SECRET);
        rig.types("ab");
        wants.set(true);
        rig.show();
        assert_eq!(rig.focus(), Some(OTHER));
        if on_text {
            rig.click(TALK);
        }
        wants.set(false);
        rig.show();
        rig.types("cd");
        assert_eq!(text.get(), "", "{on_text}");
        assert_eq!(rig.focus(), Some(SECRET), "{on_text}");
        assert_eq!(rig.secret_text(), "abcd", "{on_text}")
    }
}
#[test]
fn a_return_that_nobody_took_leaves_no_password() {
    let mut rig = Rig::new();
    rig.click(OTHER);
    rig.dialog.set(Asks::Secret);
    rig.show();
    rig.click(INNER);
    rig.types("ab");
    rig.key(RETURN);
    rig.dialog.set(Asks::Nothing);
    rig.show();
    rig.types("c");
    assert_eq!(rig.read(), texts("", "", ""))
}
/// A field, a password and any number of dialogs, each over the one before.
fn dialogs(rig: &mut Rig) -> State<Vec<(u64, bool)>> {
    let open = State::new(Vec::new());
    let (its, sent, text) = (open.clone(), rig.sent.clone(), rig.texts[2].clone());
    let there = rig.secret.clone();
    rig.scene = Scene::new(move |_| {
        let mut views = vec![TextEditor::new(State::new(String::new()).binding()).key(OTHER)];
        if there.get() {
            views.push(Password::new(SECRET, "Password"))
        }
        for (key, field) in its.get() {
            let sent = sent.clone();
            let mut inner = vec![Button::new("OK", move || sent.borrow_mut().push(key)).key(key)];
            if field {
                inner.push(TextEditor::new(text.binding()).key(INNER).autofocus(true))
            }
            views.push(Dialog::new(Column::new(inner)).key(DIALOG + key))
        }
        Column::new(views)
    });
    rig.show();
    open
}
/// The second one has not been on the screen for long, and after it nor has the first one.
#[test]
fn each_dialog_over_a_password_begins_the_time_anew() {
    let mut rig = Rig::new();
    let open = dialogs(&mut rig);
    rig.click(SECRET);
    rig.types("ab");
    for dialogs in [
        vec![(1, false)],
        vec![(1, false), (2, false)],
        vec![(1, false)],
    ] {
        open.set(dialogs);
        rig.show();
        rig.later(499);
        rig.key(RETURN);
        assert!(rig.sent.borrow().is_empty(), "{:?}", open.get());
        rig.later(499);
        // As long as nobody presses a key, nothing is over.
        rig.show()
    }
    rig.later(1);
    rig.key(RETURN);
    assert_eq!(rig.sent.take(), [1]);
    // They have left the password now.
    open.set(vec![(1, false), (2, false)]);
    rig.show();
    rig.key(RETURN);
    assert_eq!(rig.sent.take(), [2])
}
/// It is new there, however long the dialog was open.
#[test]
fn a_field_that_comes_into_an_open_dialog_gets_no_letters_for_a_password() {
    let mut rig = Rig::new();
    let open = dialogs(&mut rig);
    rig.click(SECRET);
    rig.types("ab");
    open.set(vec![(1, false)]);
    rig.show();
    rig.later(700);
    open.set(vec![(1, true)]);
    rig.types("c");
    rig.show();
    rig.later(499);
    rig.types("d");
    assert_eq!(rig.focus(), Some(INNER));
    assert_eq!(rig.read(), texts("", "", ""));
    rig.later(500);
    rig.types("e");
    assert_eq!(rig.read(), texts("", "", "e"))
}
/// They were in the password last, and have left it with a key for the first dialog.
#[test]
fn a_password_behind_a_dialog_is_not_the_one_they_type_for() {
    let mut rig = Rig::new();
    rig.click(SECRET);
    rig.types("ab");
    rig.dialog.set(Asks::Text);
    rig.show();
    rig.later(500);
    rig.types("c");
    rig.show();
    rig.dialog.set(Asks::Field);
    rig.show();
    rig.types("d");
    assert_eq!(rig.read(), texts("", "", "d"))
}
/// A click on a menu bar or a tool bar, and most with the second button, leave the focus where it is.
#[test]
fn a_click_that_moves_no_focus_leaves_no_password() {
    let (menus, tools, button) = (31, 32, 33);
    for (key, which, leaves) in [
        (menus, 1, false),
        (tools, 1, false),
        (menus, 2, false),
        (button, 2, false),
        (button, 1, true),
        (OTHER, 2, true),
        (ASKS, 2, true),
    ] {
        for gone_before in [false, true] {
            let mut rig = Rig::new();
            let (there, texts, sent) = (rig.secret.clone(), rig.texts.clone(), rig.sent.clone());
            rig.scene = Scene::new(move |_| {
                let sent = sent.clone();
                let field = |at: usize, key| {
                    let field = TextEditor::new(texts[at].binding()).key(key);
                    field.context_menu(Menu::standard_editing)
                };
                let mut views = vec![
                    MenuBar::new(MenuBar::item("Edit", Menu::standard_editing).key(menus)),
                    Button::command(Command::SelectAll).key(tools),
                    Button::new("Send", move || sent.borrow_mut().push(SEND))
                        .key(button)
                        .context_menu(Menu::standard_editing),
                    field(1, OTHER),
                    field(0, ASKS).autofocus(true),
                ];
                if there.get() {
                    views.push(Password::new(SECRET, "Password"))
                }
                Column::new(views)
            });
            rig.show();
            rig.click(SECRET);
            rig.types("ab");
            rig.secret.set(!gone_before);
            rig.show();
            assert!(rig.click_with(which, key));
            rig.show();
            rig.scene.dismiss();
            let to = [SECRET, ASKS][usize::from(gone_before)];
            let to = if leaves { key } else { to };
            assert_eq!(rig.focus(), Some(to), "{key}, {which}");
            rig.secret.set(false);
            rig.show();
            rig.sent.take();
            rig.types("c");
            rig.key(RETURN);
            let acts = !rig.sent.take().is_empty() || !rig.read().concat().is_empty();
            assert_eq!(acts, leaves, "{key}, {which}, {gone_before}")
        }
    }
}
/// Whoever goes to a row or a button types for that at once.
#[test]
fn a_click_or_tab_to_a_list_or_a_button_is_a_choice_too() {
    let row = State::new(vec![1]);
    let sent = Rc::new(Cell::new(0));
    let mut rig = Rig::new();
    let (picked, there, count) = (row.clone(), rig.secret.clone(), sent.clone());
    rig.scene = Scene::new(move |_| {
        let rows = (1..=20).map(|row| (row, format!("Row {row}"))).collect();
        let count = count.clone();
        let mut views = vec![
            FileTree::new(rows, picked.binding()).key(OTHER),
            Button::new("Send", move || count.set(count.get() + 1)).key(SEND),
        ];
        if there.get() {
            views.push(Password::new(SECRET, "Password"))
        }
        Column::new(views)
    });
    let gone = |rig: &mut Rig| {
        rig.secret.set(true);
        rig.show();
        rig.click(SECRET);
        rig.types("ab");
        rig.secret.set(false);
        rig.show();
        rig.later(100)
    };
    rig.show();
    gone(&mut rig);
    rig.key(DOWN);
    assert_eq!(row.get(), [1]);
    rig.click(OTHER);
    let from = row.get()[0];
    for step in 1..=3 {
        rig.later(100);
        rig.key(DOWN);
        assert_eq!(row.get(), [from + step])
    }
    gone(&mut rig);
    rig.click(SEND);
    rig.key(RETURN);
    assert_eq!(sent.replace(0), 2);
    gone(&mut rig);
    rig.key(RETURN);
    assert_eq!(sent.get(), 0);
    while rig.focus() != Some(SEND) {
        rig.key(TAB)
    }
    rig.key(RETURN);
    assert_eq!(sent.get(), 1)
}

/// Where the keys go.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum On {
    #[default]
    Field,
    /// On a text, from which letters go to the field.
    Text,
    /// On a button or a list, where letters do nothing.
    Other,
}
/// Why something else than the password has the keys.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Away {
    /// The app has moved the focus. The keys go there.
    Moved,
    /// The keys go nowhere.
    Dialog,
    Gone,
}
/// What the test thinks, by simple rules of its own, of where a key may go.
#[derive(Debug, Default)]
struct Person {
    /// The field for the letters: where they typed last or went to, or where the app moved them.
    field: Option<u64>,
    on: On,
    /// On the area, and not on the text in it.
    on_area: bool,
    /// The same three before the dialog that is open.
    before: Option<(Option<u64>, On, bool)>,
    /// The text went while a dialog was open. One that comes then is another one.
    text_went: bool,
    /// The password for which they type.
    hands: Option<u64>,
    /// The password that took their last key, a Return.
    sent: Option<u64>,
    away: Option<Away>,
    /// The first picture after that.
    since: Option<u64>,
    /// They pressed Shift after the pause.
    rested: bool,
    /// The last key.
    typed: u64,
}
impl Person {
    fn is_away(&mut self, why: Away) {
        self.away = Some(why);
        self.waits_anew()
    }
    fn waits_anew(&mut self) {
        (self.since, self.rested) = (None, false)
    }
    fn chooses(&mut self) {
        (self.away, self.hands, self.sent) = (None, None, None);
        self.waits_anew()
    }
    /// Who is in a password now, or on a text beside it, types for that.
    fn settle(&mut self, secret: Option<u64>) {
        if secret.is_none() || self.field != secret || self.on == On::Other {
            return;
        }
        if secret == Some(SECRET) {
            // Nobody can read there what they typed for another one.
            self.away = None
        }
        if self.sent != secret {
            self.hands = secret
        }
    }
    fn password_goes(&mut self) {
        let gone = |field: &mut Option<u64>| {
            if *field == Some(SECRET) {
                *field = Some(GONE)
            }
        };
        gone(&mut self.field);
        if let Some((field, ..)) = &mut self.before {
            gone(field)
        }
        if self.sent == Some(SECRET) {
            self.sent = None
        }
        if self.hands == Some(SECRET) {
            self.hands = None;
            self.is_away(Away::Gone)
        }
    }
    /// Whether they were on the text or on its bar, and that is gone.
    fn lost_the_text(&self, rig: &Rig) -> bool {
        let (_, on, on_area) = self.before.unwrap_or((self.field, self.on, self.on_area));
        let there = rig.talk.get() && !self.text_went;
        on == On::Text && !(there && (!on_area || rig.lines.get() > 1))
    }
    /// The dialog, or none, changes from this to that. `lost`: what had the keys before it is gone.
    fn dialog(&mut self, was: Asks, asks: Asks, lost: bool) {
        if was != Asks::Nothing {
            (self.field, self.on, self.on_area) = self.before.take().unwrap()
        }
        if was == Asks::Secret && self.hands == Some(INNER) {
            self.hands = None;
            self.is_away(Away::Gone)
        }
        let typed_for = self.hands.is_some() || self.away.is_some();
        if asks == Asks::Nothing {
            if self.field == Some(SECRET) && self.on != On::Other && !lost {
                // Back in the password.
                self.away = None
            } else if self.away == Some(Away::Dialog) {
                self.is_away(Away::Moved)
            } else if self.away.is_some() {
                self.waits_anew()
            }
            return;
        }
        if typed_for {
            // For a password in the dialog it is no longer the one that is gone.
            let gone = self.away == Some(Away::Gone) && asks != Asks::Secret;
            self.is_away(if gone { Away::Gone } else { Away::Dialog })
        }
        self.before = Some((self.field, self.on, self.on_area));
        match asks {
            Asks::Text => self.on = On::Text,
            Asks::Button | Asks::List => self.on = On::Other,
            _ => (self.field, self.on) = (Some(INNER), On::Field),
        }
    }
    /// Whether nobody has pressed a key for so long that the next one counts.
    fn has_rested(&self, now: u64) -> bool {
        let (quiet, shown) = match self.away {
            Some(Away::Moved) => (LOOK_NS, 0),
            Some(Away::Gone) => (GONE_FOR * MS, GONE_FOR * MS),
            _ => (LOOK_NS, LOOK_NS),
        };
        let shown = self.since.is_some_and(|since| now >= since + shown);
        self.rested || shown && now >= self.typed + quiet
    }
    fn shift(&mut self, now: u64) {
        self.rested = self.away.is_some() && self.has_rested(now);
        self.typed = now
    }
    /// Returns whether a key that is pressed now goes nowhere.
    fn presses(&mut self, now: u64) -> bool {
        if self.has_rested(now) {
            self.chooses()
        }
        (self.typed, self.sent) = (now, None);
        matches!(self.away, Some(Away::Dialog | Away::Gone))
    }
}
#[test]
fn every_letter_lands_where_the_person_typed_or_nowhere() {
    let (mut landed, mut hidden, mut fell, mut returned, mut moved) = (0, 0, 0, 0, 0);
    let (mut pressed, mut sent, chosen) = (0, 0, Cell::new(0));
    for seed in 1..=200 {
        let mut dice = Dice(seed * 7919);
        let mut rig = Rig::new();
        let mut person = Person {
            field: Some(ASKS),
            ..Default::default()
        };
        let mut story = Vec::new();
        let picture = |rig: &mut Rig, person: &mut Person| {
            rig.show();
            if person.away.is_some() && person.since.is_none() {
                person.since = Some(rig.now)
            }
        };
        for _ in 0..100 {
            let asks = rig.dialog.get();
            // The password in which somebody can be now.
            let secret = |rig: &Rig| match rig.dialog.get() {
                Asks::Nothing => rig.secret.get().then_some(SECRET),
                Asks::Secret => Some(INNER),
                _ => None,
            };
            let another = |dice: &mut Dice| {
                let all = [
                    Asks::Text,
                    Asks::Button,
                    Asks::List,
                    Asks::Field,
                    Asks::Secret,
                ];
                dice.one(
                    &all.iter()
                        .copied()
                        .filter(|its| *its != asks)
                        .collect::<Vec<_>>(),
                )
            };
            // The text or the bar can be gone on which they were. Then Kami chooses what has the keys: the
            // password for which they type, and else we see what it is.
            let without_text = |rig: &mut Rig, person: &mut Person| {
                let can_type = person.hands == Some(SECRET) && rig.secret.get();
                if rig.dialog.get() != Asks::Nothing {
                    return;
                }
                let lost = person.lost_the_text(rig);
                person.text_went = false;
                if !lost {
                    return;
                }
                picture(rig, person);
                let now = rig.focus();
                if can_type {
                    chosen.set(chosen.get() + 1);
                    assert_eq!(now, Some(SECRET), "seed {seed}: {person:?}");
                    (person.away, person.field) = (None, now);
                    person.on = On::Field
                } else {
                    (person.on, person.on_area) = match now {
                        Some(TALK | AREA) => (On::Text, now == Some(AREA)),
                        Some(SEND) => (On::Other, false),
                        _ => (On::Field, false),
                    };
                    if person.on == On::Field {
                        person.field = now
                    }
                    if now == Some(SECRET) {
                        // It had the keys before the text.
                        person.away = None
                    }
                }
            };
            match dice.below(20) {
                16 | 17 => {
                    story.push("Shift".into());
                    picture(&mut rig, &mut person);
                    rig.shift(1);
                    rig.shift(0);
                    person.shift(rig.now)
                }
                // As with a click beside the text, or with Tab.
                18 if asks == Asks::Nothing => {
                    let from = dice.one(&[TALK, SECRET, SECRET]);
                    story.push(format!("from {from} to the area"));
                    picture(&mut rig, &mut person);
                    if from == SECRET && rig.click(SECRET) {
                        person.chooses();
                        (person.field, person.on) = (Some(SECRET), On::Field);
                        person.settle(Some(SECRET))
                    }
                    let area = rig.scene.id(AREA);
                    if area.is_some_and(|id| rig.scene.focus(id).is_ok()) {
                        (person.on, person.on_area) = (On::Text, true);
                        person.settle(secret(&rig))
                    }
                }
                18 | 19 => {
                    let (talk, lines) = match rig.talk.get() && rig.lines.get() > 1 {
                        true => dice.one(&[(false, 60), (true, 1)]),
                        _ => (true, 60),
                    };
                    story.push(format!("text {talk}, {lines} lines"));
                    picture(&mut rig, &mut person);
                    rig.talk.set(talk);
                    rig.lines.set(lines);
                    person.text_went |= !talk && asks != Asks::Nothing;
                    without_text(&mut rig, &mut person);
                    person.settle(secret(&rig))
                }
                0 | 1 => {
                    let to = dice.one(&[TALK, TALK, ASKS, OTHER, SEND, SECRET, SECRET, INNER]);
                    story.push(format!("click {to}"));
                    // The person clicks on what they see.
                    picture(&mut rig, &mut person);
                    if !rig.click(to) {
                        continue;
                    }
                    person.on = match (to, asks) {
                        (TALK, _) | (INNER, Asks::Text) => On::Text,
                        (SEND, _) | (INNER, Asks::Button | Asks::List) => On::Other,
                        _ => On::Field,
                    };
                    person.on_area = false;
                    if person.on != On::Text {
                        person.chooses()
                    }
                    rig.sent.take();
                    if person.on == On::Field {
                        person.field = Some(to)
                    }
                    person.settle(secret(&rig))
                }
                // Each of these is for the picture before it. Else something could come and go at once,
                // and nobody knows of it.
                2 => {
                    let there = !rig.secret.get();
                    story.push(format!("password {there}"));
                    picture(&mut rig, &mut person);
                    rig.secret.set(there);
                    if !there {
                        person.password_goes()
                    }
                }
                3 | 4 => {
                    let to = match asks {
                        Asks::Nothing => another(&mut dice),
                        _ => Asks::Nothing,
                    };
                    let too = to == Asks::Nothing && rig.secret.get() && dice.below(3) == 0;
                    story.push(format!("dialog {to:?}, password goes too: {too}"));
                    picture(&mut rig, &mut person);
                    rig.dialog.set(to);
                    if too {
                        rig.secret.set(false);
                        person.password_goes()
                    }
                    let lost = person.lost_the_text(&rig);
                    person.dialog(asks, to, lost);
                    if to == Asks::Nothing {
                        without_text(&mut rig, &mut person)
                    }
                    person.settle(secret(&rig));
                    returned += u32::from(to == Asks::Nothing)
                }
                5 if asks != Asks::Nothing => {
                    let to = another(&mut dice);
                    story.push(format!("right after it dialog {to:?}"));
                    picture(&mut rig, &mut person);
                    rig.dialog.set(to);
                    person.dialog(asks, to, false);
                    person.settle(secret(&rig))
                }
                6 if asks == Asks::Nothing => {
                    let wants = !rig.wants.get();
                    story.push(format!("the app wants the other field: {wants}"));
                    picture(&mut rig, &mut person);
                    rig.wants.set(wants);
                    if wants {
                        (person.field, person.on) = (Some(OTHER), On::Field);
                        moved += u32::from(person.hands.is_some());
                        if person.hands.is_some() {
                            person.is_away(Away::Moved)
                        }
                        person.waits_anew()
                    }
                }
                5 | 6 => {
                    story.push("picture".into());
                    picture(&mut rig, &mut person)
                }
                7..10 => {
                    let ms = dice.one(&[100, 300, 499, 501, 1999, 2001]);
                    story.push(format!("picture, {ms} ms"));
                    picture(&mut rig, &mut person);
                    rig.later(ms)
                }
                10 | 11 => {
                    // It is for what is in the picture.
                    picture(&mut rig, &mut person);
                    let nowhere = person.presses(rig.now);
                    let on_inner = matches!(asks, Asks::Button);
                    let its = match (person.on, person.field) {
                        _ if nowhere => None,
                        (On::Field, Some(field)) if (field, asks) != (INNER, Asks::Secret) => {
                            Some(field)
                        }
                        (On::Other, _) if asks == Asks::Nothing => Some(SEND),
                        (On::Other, _) if on_inner => Some(INNER),
                        _ => None,
                    };
                    rig.key(RETURN);
                    let took = rig.sent.take();
                    story.push(format!("Return to {took:?}"));
                    let said = || format!("seed {seed}: {person:?} after {story:?}");
                    if its == Some(GONE) {
                        // The one that asks for the keys can have it.
                        assert!(took.is_empty() || took == [ASKS], "{}", said());
                        if !took.is_empty() {
                            fell += 1;
                            person.field = Some(ASKS)
                        }
                    } else {
                        assert_eq!(took, its.into_iter().collect::<Vec<_>>(), "{}", said());
                        pressed += u32::from(its.is_some())
                    }
                    if its == Some(SECRET) {
                        (person.hands, person.sent) = (None, its);
                        sent += 1
                    } else if !nowhere {
                        if (person.on, person.field) == (On::Text, Some(GONE))
                            && rig.focus() == Some(ASKS)
                        {
                            // Their field is gone, and this one asks for the keys.
                            person.field = Some(ASKS)
                        }
                        if person.on == On::Text && rig.focus() == person.field {
                            // From a text it goes back to the field, and does no more.
                            person.on = On::Field
                        }
                        person.settle(secret(&rig))
                    }
                }
                _ => {
                    let nowhere = person.presses(rig.now);
                    let before = rig.read();
                    rig.types("x");
                    let after = rig.read();
                    let its = (0..3).find(|at| before[*at] != after[*at]);
                    let its = its.map(|at| [ASKS, OTHER, INNER][at]);
                    let id = secret(&rig).and_then(|key| rig.scene.id(key));
                    let hidden_text = id.map(|id| rig.scene.take_secret(id).unwrap());
                    let to_secret = hidden_text.is_some_and(|text| text == "x");
                    story.push(format!("letter to {its:?}"));
                    let said = || format!("seed {seed}: {person:?} after {story:?}");
                    if nowhere {
                        assert_eq!(its, None, "for a password: {}", said());
                        assert!(!to_secret, "{}", said());
                        hidden += 1;
                        continue;
                    }
                    let field = person.field.unwrap();
                    let open = asks == Asks::Nothing || field == INNER;
                    if person.on == On::Other || !open {
                        assert_eq!(its, None, "{}", said())
                    } else if Some(field) == secret(&rig) {
                        assert_eq!(its, None, "for a password: {}", said());
                        assert!(to_secret, "{}", said());
                        (hidden, person.on) = (hidden + 1, On::Field);
                        person.settle(Some(field))
                    } else if field == GONE {
                        // They have looked up. The one that asks for the keys can have the letter.
                        assert!(matches!(its, None | Some(ASKS)), "{}", said());
                        if its.is_some() {
                            fell += 1;
                            (person.field, person.on) = (its, On::Field)
                        }
                    } else {
                        assert_eq!(its, Some(field), "{}", said());
                        (landed, person.on) = (landed + 1, On::Field)
                    }
                }
            }
        }
    }
    let all = [
        landed,
        hidden,
        fell,
        returned,
        moved,
        pressed,
        sent,
        chosen.get(),
    ];
    assert!(all.iter().all(|times| *times > 10), "{all:?}")
}
