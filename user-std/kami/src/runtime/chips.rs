//! Labels in a field, and typing that comes back to a field from a text. The keys come in both ways: to
//! the scene, as a test gives them, and in batches, as the desktop does.
use super::{pointer_input::*, *};
use crate::{keys::*, menu::MenuKey};
use semantics::{Node, Role, Surface, text};
use std::cell::RefCell;
use sumi::clipboard::Content;
use sumi_proto::window::{BUTTON, COMMIT_TEXT, KEY, LocalInput, PREEDIT};

const TALK: u64 = 1;
const AREA: u64 = 2;
const FIELD: u64 = 3;
const SEND: u64 = 4;
const OTHER: u64 = 5;
/// The first label.
const FIRST: u64 = 10;
const ANSWER: &str = "Two orders are not paid yet.\nBoth were sent in December.";

struct Rig {
    scene: Scene,
    labels: State<Vec<u64>>,
    text: State<String>,
    /// What was removed, pressed and sent.
    log: Rc<RefCell<Vec<String>>>,
    /// Whether the keys come in batches.
    batches: bool,
    size: (u32, u32),
}
impl Rig {
    fn new(labels: u64) -> Self {
        Self::with(labels, |field| field)
    }
    /// A text above a field with so many labels. Return in the field sends.
    fn with(labels: u64, more: impl Fn(View) -> View + 'static) -> Self {
        let labels = State::new((FIRST..FIRST + labels).collect::<Vec<_>>());
        let (text, log) = (State::new(String::new()), Rc::<RefCell<Vec<_>>>::default());
        let (all, typed, says) = (labels.clone(), text.clone(), log.clone());
        let scene = Scene::new(move |_| {
            let say = |what: String| {
                let log = says.clone();
                move || log.borrow_mut().push(what.clone())
            };
            let chip = |key: u64| {
                let (all, removed) = (all.clone(), say(format!("remove {key}")));
                Chip {
                    key,
                    label: format!("Order {}", 1032 + key),
                    remove: Some(Rc::new(move || {
                        removed();
                        all.update(|all| all.retain(|its| *its != key))
                    })),
                    press: Some(Rc::new(say(format!("press {key}")))),
                }
            };
            let (keys, keyed) = (all.get(), say("send".into()));
            let send = Button::new("Send", say("send".into())).key(SEND);
            let field = TextEditor::new(typed.binding())
                .label("To send")
                .key(FIELD)
                .autofocus(true)
                .on_key(move |code, _, repeat| {
                    if code == RETURN && !repeat {
                        keyed()
                    }
                    code == RETURN
                })
                .chips(keys.iter().map(|key| chip(*key)).collect());
            Column::new((
                Scroll::new(Paragraph::new(ANSWER).key(TALK)).key(AREA),
                more(field),
                send.only_with_in_view(keys),
            ))
        });
        let mut rig = Self {
            scene,
            labels,
            text,
            log,
            batches: false,
            size: (400, 300),
        };
        rig.show();
        rig
    }
    fn show(&mut self) -> Vec<String> {
        let (w, h) = self.size;
        self.scene.update(w, h, 1).unwrap();
        let mut pixels = vec![0; (w * h) as usize];
        let mut c = Canvas::new(&mut pixels, w, h, w as usize, 1, Format::Opaque).unwrap();
        self.scene.paint(&mut c, true).unwrap();
        self.scene.tree.drawn()
    }
    /// A key as the keyboard gives it: 1 for a press, 2 for a repeat.
    fn value(&mut self, code: u16, mods: u16, value: i32) {
        if self.batches {
            let key = LocalInput {
                mods,
                position: None,
                ..event(KEY, code, value, (0, 0))
            };
            // Space comes with its text, as every letter does.
            let edits = (code == SPACE).then(|| edit(COMMIT_TEXT, " "));
            let edits = edits.into_iter().collect();
            self.scene.dispatch_input(vec![key], edits).unwrap()
        } else if code == SPACE && !self.on_label() {
            self.scene.commit_text(" ")
        } else {
            self.scene.key(code, mods, value == 2)
        }
        self.show();
    }
    fn on_label(&self) -> bool {
        self.focus().is_some_and(|key| key >= FIRST)
    }
    fn key(&mut self, code: u16) {
        self.value(code, 0, 1)
    }
    fn types(&mut self, words: &str) {
        for letter in words.chars() {
            if self.batches {
                let key = event(KEY, A, 1, (0, 0));
                let edits = vec![edit(COMMIT_TEXT, &letter.to_string())];
                self.scene.dispatch_input(vec![key], edits).unwrap()
            } else {
                self.scene.commit_text(&letter.to_string())
            }
        }
        self.show();
    }
    fn click(&mut self, (x, y): (i32, i32)) {
        for down in [1, 0] {
            receive(&mut self.scene, vec![event(BUTTON, 1, down, (x, y))]);
            self.show();
        }
    }
    fn middle(&self, id: Id) -> (i32, i32) {
        let r = self.scene.tree.bounds(id).unwrap();
        assert!(r.w > 0);
        (r.x + r.w as i32 / 2, r.y + r.h as i32 / 2)
    }
    /// On the label itself.
    fn label(&self, key: u64) -> (i32, i32) {
        let r = self.scene.tree.bounds(self.scene.id(key).unwrap()).unwrap();
        assert!(r.w > 0);
        (r.x + 5, r.y + 5)
    }
    fn cross(&self, key: u64) -> (i32, i32) {
        let chip = self.scene.id(key).unwrap();
        self.middle(self.scene.tree.cross_of(chip).unwrap())
    }
    fn focus(&self) -> Option<u64> {
        self.scene.focused_key()
    }
    fn said(&self) -> Vec<String> {
        self.log.take()
    }
    fn nodes(&mut self) -> Vec<Node> {
        self.scene.describe(SURFACE).unwrap().nodes
    }
}
const SURFACE: Surface = Surface {
    session: 1,
    generation: 1,
    window: 1,
};
pub(super) fn edit(kind: u8, text: &str) -> sumi_proto::window::Edit {
    sumi_proto::window::Edit {
        kind,
        index: 0,
        text: text.into(),
    }
}
fn both(labels: u64, check: impl Fn(Rig)) {
    for batches in [false, true] {
        check(Rig {
            batches,
            ..Rig::new(labels)
        })
    }
}

#[test]
fn a_label_goes_by_mouse_and_by_key() {
    both(3, |mut rig| {
        rig.click(rig.cross(FIRST + 1));
        assert_eq!(rig.labels.get(), [FIRST, FIRST + 2]);
        assert_eq!(rig.focus(), Some(FIELD), "the next letter is for the text");
        // By the mouse the label itself is another thing.
        rig.click(rig.label(FIRST));
        assert_eq!(rig.focus(), Some(FIRST));
        assert_eq!(rig.said(), ["remove 11", "press 10"]);
        rig.key(RIGHT);
        assert_eq!(rig.focus(), Some(FIRST + 2));
        rig.key(DELETE);
        assert_eq!((rig.labels.get(), rig.focus()), (vec![FIRST], Some(FIELD)));
        rig.key(LEFT);
        assert_eq!(rig.focus(), Some(FIRST));
        for code in [RETURN, SPACE] {
            rig.key(code);
            // Only for the label, though Return sends in the field.
            assert_eq!(
                (rig.said().pop(), rig.focus()),
                (Some("press 10".into()), Some(FIRST))
            );
        }
        rig.value(DELETE, SHIFT, 1);
        rig.value(DELETE, 0, 2);
        assert_eq!(rig.labels.get(), [FIRST], "a held one removes nothing");
        rig.key(RIGHT);
        assert_eq!(rig.focus(), Some(FIELD));
        assert_eq!(rig.text.get(), "");
        rig.key(RETURN);
        assert_eq!(rig.said(), ["send"]);
    })
}
#[test]
fn backspace_marks_before_it_removes() {
    both(2, |mut rig| {
        rig.types("ab");
        rig.key(BACKSPACE);
        rig.key(BACKSPACE);
        assert_eq!((rig.text.get(), rig.focus()), (String::new(), Some(FIELD)));
        for left in [vec![FIRST], vec![]] {
            rig.key(BACKSPACE);
            assert_eq!(rig.focus(), Some(FIRST + left.len() as u64));
            assert_eq!(rig.labels.get().len(), left.len() + 1);
            rig.key(BACKSPACE);
            assert_eq!((rig.labels.get(), rig.focus()), (left, Some(FIELD)))
        }
        rig.key(BACKSPACE);
        assert_eq!(rig.focus(), Some(FIELD));
        // A letter while one is marked goes into the text, and the label stays.
        rig.labels.set(vec![FIRST]);
        rig.show();
        rig.key(BACKSPACE);
        rig.types("c");
        assert_eq!((rig.text.get(), rig.focus()), ("c".into(), Some(FIELD)));
        assert_eq!(rig.labels.get(), [FIRST]);
        // Something selected at the start goes first.
        rig.value(HOME, SHIFT, 1);
        rig.key(BACKSPACE);
        assert_eq!((rig.text.get(), rig.focus()), (String::new(), Some(FIELD)))
    })
}
#[test]
fn a_held_backspace_does_not_eat_labels() {
    both(2, |mut rig| {
        rig.types("abc");
        rig.key(BACKSPACE);
        for _ in 0..20 {
            rig.value(BACKSPACE, 0, 2)
        }
        assert_eq!((rig.text.get(), rig.focus()), (String::new(), Some(FIELD)));
        rig.key(BACKSPACE);
        for _ in 0..20 {
            rig.value(BACKSPACE, 0, 2)
        }
        assert_eq!(rig.focus(), Some(FIRST + 1));
        assert_eq!(rig.labels.get().len(), 2);
    })
}
/// As a question that takes along what the labels say: who sends has to see all of them.
#[test]
fn a_label_out_of_view_stops_the_question() {
    let sends = |rig: &mut Rig| {
        rig.scene.focus(rig.scene.id(SEND).unwrap()).unwrap();
        rig.show();
        rig.key(RETURN);
        rig.said() == ["send"]
    };
    assert!(sends(&mut Rig::new(3)));
    // More than have room in three lines.
    let mut rig = Rig::new(20);
    assert!(!sends(&mut rig));
    rig.labels.update(|all| all.truncate(3));
    rig.show();
    assert!(sends(&mut rig));
    // The last line of labels is only half in view.
    let mut rig = Rig::with(8, Scroll::new);
    rig.size = (400, 300);
    let mut seen = [0; 2];
    for high in (80..300).step_by(3) {
        rig.size.1 = high;
        rig.show();
        let whole = (FIRST..FIRST + 8).all(|key| {
            let id = rig.scene.id(key).unwrap();
            let r = rig.scene.tree.bounds(id).unwrap();
            r.h == 26
        });
        if whole != sends(&mut rig) {
            panic!("{high}: {whole}")
        }
        seen[usize::from(whole)] += 1
    }
    assert!(seen[0] > 5 && seen[1] > 5, "{seen:?}");
}
#[test]
fn labels_are_described() {
    let mut rig = Rig::new(2);
    rig.types("Paid?");
    let said = text("Shop", "Order", &rig.scene.describe(SURFACE).unwrap()).contents;
    let field = said.find("  field").unwrap();
    assert_eq!(
        &said[field..],
        "  field \"To send\": \"Paid?\", focused\n    \
         button \"Order 1042\"\n      button \"Remove Order 1042\"\n    \
         button \"Order 1043\"\n      button \"Remove Order 1043\"\n  \
         button \"Send\"\n",
    );
    // A reader can press what it finds there.
    let named = |rig: &mut Rig, label: &str| {
        let mut nodes = rig.nodes().into_iter();
        nodes.find(|n| n.role == Role::Button && n.label == label)
    };
    let node = named(&mut rig, "Order 1042").unwrap();
    rig.scene.click(&node, 0).unwrap();
    let node = named(&mut rig, "Remove Order 1042").unwrap();
    rig.scene.click(&node, 0).unwrap();
    assert_eq!(rig.said(), ["press 10", "remove 10"]);
    // All of them are told, also those out of view, and all of a name that is cut.
    let mut rig = Rig::new(20);
    let told = |rig: &mut Rig| {
        let labels = rig.nodes().into_iter();
        labels.filter(|n| n.label.starts_with("Order")).count()
    };
    assert_eq!(told(&mut rig), 20);
}
#[test]
fn a_label_can_be_without_an_action() {
    let text = State::new(String::new());
    let mut scene = Scene::new(move |_| {
        let chip = Chip {
            key: 5,
            label: "Always".into(),
            remove: None,
            press: None,
        };
        TextEditor::new(text.binding())
            .chips(vec![chip])
            .autofocus(true)
    });
    scene.update(300, 200, 1).unwrap();
    let nodes = scene.describe(SURFACE).unwrap().nodes;
    let buttons: Vec<_> = nodes.iter().filter(|n| n.role == Role::Button).collect();
    assert_eq!(buttons.len(), 1);
    assert_eq!(buttons[0].actions, semantics::FOCUS);
    for code in [BACKSPACE, BACKSPACE, DELETE, RETURN, SPACE] {
        scene.key(code, 0, false);
        scene.update(300, 200, 1).unwrap();
        assert_eq!(scene.focused(), scene.id(5));
    }
}
/// Where the app has its own use for Return and Escape in the field.
#[test]
fn other_keys_of_a_label_are_for_its_field() {
    let escaped = Rc::new(Cell::new(0));
    let count = escaped.clone();
    let mut rig = Rig::with(2, move |field| {
        let count = count.clone();
        field.on_key(move |code, _, _| {
            count.set(count.get() + u32::from(code == ESCAPE));
            code == ESCAPE
        })
    });
    rig.key(LEFT);
    rig.key(ESCAPE);
    assert_eq!((escaped.get(), rig.focus()), (1, Some(FIRST + 1)));
    // Its commands are for the text.
    rig.text.set("ab".into());
    rig.show();
    rig.key(HOME);
    rig.value(LEFT, 0, 1);
    rig.scene.invoke(Command::SelectAll).unwrap();
    let field = rig.scene.id(FIELD).unwrap();
    assert_eq!(rig.scene.selection(field), Some("ab"));
}
/// The app or its window has taken the label away, and the keys were on it.
#[test]
fn the_field_hears_that_the_keys_came_from_a_label() {
    let came = Rc::new(RefCell::new(Vec::new()));
    let log = came.clone();
    let mut rig = Rig::with(3, move |field| {
        let log = log.clone();
        field.on_unasked_focus(move |how| log.borrow_mut().push(how.from))
    });
    came.take();
    rig.key(LEFT);
    rig.labels.update(|all| all.retain(|key| *key != FIRST + 2));
    rig.show();
    assert_eq!(
        (came.take(), rig.focus()),
        (vec![Some(FIRST + 2)], Some(FIELD))
    );
    // Who takes it away has gone back to the text by that.
    rig.key(BACKSPACE);
    rig.key(BACKSPACE);
    rig.click(rig.cross(FIRST));
    assert_eq!((came.take(), rig.focus()), (vec![], Some(FIELD)));
    assert!(rig.labels.get().is_empty());
}

fn on_the_text(rig: &mut Rig) {
    let at = rig.middle(rig.scene.id(TALK).unwrap());
    rig.click(at);
    rig.key(LEFT);
    rig.key(LEFT);
    rig.value(RIGHT, SHIFT, 1);
    assert_eq!(rig.focus(), Some(TALK));
    assert!(rig.scene.selection(rig.scene.id(TALK).unwrap()).is_some());
}
#[test]
fn a_letter_after_a_selection_goes_to_the_field() {
    both(1, |mut rig| {
        rig.types("a");
        on_the_text(&mut rig);
        rig.types("bc");
        assert_eq!((rig.text.get(), rig.focus()), ("abc".into(), Some(FIELD)));
        // What is selected can still be copied.
        let talk = rig.scene.id(TALK).unwrap();
        assert!(rig.scene.selection(talk).is_some());
        // Space is a letter too, and so is one with an accent.
        on_the_text(&mut rig);
        rig.key(SPACE);
        assert_eq!((rig.text.get(), rig.focus()), ("abc ".into(), Some(FIELD)));
        if rig.batches {
            on_the_text(&mut rig);
            for (kind, text) in [(PREEDIT, "´"), (COMMIT_TEXT, "é")] {
                let key = event(KEY, A, 1, (0, 0));
                let edits = vec![edit(kind, text)];
                rig.scene.dispatch_input(vec![key], edits).unwrap();
                rig.show();
                assert_eq!(rig.focus(), Some(FIELD));
            }
            assert_eq!(rig.text.get(), "abc é");
        }
        // Also from the area beside the text.
        rig.scene.focus(rig.scene.id(TALK).unwrap()).unwrap();
        rig.types("d");
        assert_eq!(rig.focus(), Some(FIELD));
        // The keys that have a use there stay there.
        for (code, mods) in [
            (A, SUPER),
            (DOWN, 0),
            (LEFT, 0),
            (PAGE_DOWN, 0),
            (END, SHIFT),
        ] {
            on_the_text(&mut rig);
            rig.value(code, mods, 1);
            assert_eq!(rig.focus(), Some(TALK), "{code} {mods}");
        }
    })
}
#[test]
fn a_paste_after_a_selection_goes_to_the_field() {
    let mut rig = Rig::new(1);
    rig.types("a");
    on_the_text(&mut rig);
    let copy = Responder::new(&rig.scene, false, false).unwrap();
    assert_eq!(copy.selection.chars().count(), 1);
    assert!(Responder::new(&rig.scene, false, true).is_none());
    let paste = Responder::new(&rig.scene, true, false).unwrap();
    assert!(paste.insert(&mut rig.scene, Content::Text("bc")));
    assert_eq!((rig.text.get(), rig.focus()), ("abc".into(), Some(FIELD)));
    // And from a label.
    rig.value(HOME, 0, 1);
    rig.key(LEFT);
    assert_eq!(rig.focus(), Some(FIRST));
    let paste = Responder::new(&rig.scene, true, false).unwrap();
    assert!(paste.insert(&mut rig.scene, Content::Text("x")));
    assert_eq!((rig.text.get(), rig.focus()), ("xabc".into(), Some(FIELD)));
    // The command does the same.
    rig.scene.edit(Edit::SelectAll).unwrap();
    rig.scene.invoke(Command::Copy).unwrap();
    on_the_text(&mut rig);
    rig.scene.invoke(Command::Paste).unwrap();
    assert_eq!((rig.text.get(), rig.focus()), ("xabc".into(), Some(FIELD)));
}
#[test]
fn enter_after_a_selection_goes_to_the_field_and_asks_nothing() {
    both(1, |mut rig| {
        rig.types("a");
        on_the_text(&mut rig);
        // Held, it was for something before.
        rig.value(RETURN, 0, 2);
        assert_eq!(rig.focus(), Some(TALK));
        rig.key(RETURN);
        assert_eq!((rig.focus(), rig.said()), (Some(FIELD), vec![]));
        rig.value(RETURN, 0, 2);
        assert_eq!(rig.said(), [""; 0]);
        rig.key(RETURN);
        assert_eq!(rig.said(), ["send"]);
        assert_eq!(rig.text.get(), "a");
    })
}
/// A text that has no field to go to, or one that nobody can type in, keeps the keys.
#[test]
fn without_a_field_the_keys_stay_with_the_text() {
    for field in [None, Some(true), Some(false)] {
        let text = State::new(String::new());
        let typed = text.clone();
        let mut scene = Scene::new(move |_| {
            let mut all = vec![Paragraph::new(ANSWER).key(TALK)];
            if let Some(readonly) = field {
                let editor = TextEditor::new(typed.binding()).key(FIELD);
                all.push(editor.autofocus(readonly).read_only(readonly));
            }
            Column::new(all)
        });
        scene.update(300, 200, 1).unwrap();
        scene.focus(scene.id(TALK).unwrap()).unwrap();
        scene.commit_text("a");
        scene.key(RETURN, 0, false);
        scene.update(300, 200, 1).unwrap();
        assert_eq!(scene.focused_key(), Some(TALK), "{field:?}");
        assert_eq!(text.get(), "");
        assert_eq!(TextOwner::of(&scene), TextOwner::Nobody);
        assert!(Responder::new(&scene, true, false).is_none());
    }
}
/// Of two fields it is the one that had the keys last.
#[test]
fn typing_goes_back_to_the_field_from_before() {
    let texts = [(); 2].map(|()| State::new(String::new()));
    let typed = texts.clone();
    let mut scene = Scene::new(move |_| {
        Column::new((
            Paragraph::new(ANSWER).key(TALK),
            TextEditor::new(typed[0].binding())
                .key(FIELD)
                .autofocus(true),
            TextEditor::new(typed[1].binding()).key(OTHER),
            Button::new("Go", || {}).key(SEND),
        ))
    });
    let mut from = |key: u64| {
        scene.update(300, 200, 1).unwrap();
        for key in [key, TALK] {
            let r = scene.tree.bounds(scene.id(key).unwrap()).unwrap();
            for down in [true, false] {
                scene.pointer(r.x + 5, r.y + 5, false, down).unwrap();
            }
        }
        scene.commit_text("a");
        scene.focused_key()
    };
    assert_eq!(from(OTHER), Some(OTHER));
    assert_eq!(from(FIELD), Some(FIELD));
    assert_eq!(from(OTHER), Some(OTHER));
    // Also with something else in between.
    assert_eq!(from(SEND), Some(OTHER));
    assert_eq!(texts.map(|text| text.get()), ["a", "aaa"]);
}
/// A text that takes keys or letters itself is not left.
#[test]
fn a_text_with_a_use_for_letters_keeps_them() {
    let (heard, text) = (State::new(String::new()), State::new(String::new()));
    let (says, typed) = (heard.clone(), text.clone());
    let mut scene = Scene::new(move |_| {
        let says = says.clone();
        let talk = Paragraph::new(ANSWER).key(TALK);
        Column::new((
            talk.on_text(move |its| says.update(|all| all.push_str(its))),
            TextEditor::new(typed.binding()).autofocus(true),
        ))
    });
    scene.update(300, 200, 1).unwrap();
    scene.focus(scene.id(TALK).unwrap()).unwrap();
    scene.commit_text("a");
    assert_eq!((heard.get(), text.get()), ("a".into(), String::new()));
    assert_eq!(scene.focused_key(), Some(TALK));
}
/// Such as a letter for the next answer.
#[test]
fn a_letter_that_the_app_uses_does_not_go_to_the_field() {
    let (used, text) = (State::new(0), State::new(String::new()));
    let (uses, typed) = (used.clone(), text.clone());
    let mut scene = Scene::new(move |_| {
        let uses = uses.clone();
        let lines = Paragraph::new("One line.\n".repeat(60)).key(TALK);
        let area = Scroll::new(lines).on_key(move |code, _, _| {
            uses.update(|used| *used += u32::from(code == N));
            code == N
        });
        Column::new((area, TextEditor::new(typed.binding()).autofocus(true)))
    });
    scene.update(300, 200, 1).unwrap();
    scene.focus(scene.id(TALK).unwrap()).unwrap();
    for (code, letter) in [(N, "n"), (A, "a"), (N, "n")] {
        let key = event(KEY, code, 1, (0, 0));
        let edits = vec![edit(COMMIT_TEXT, letter)];
        scene.dispatch_input(vec![key], edits).unwrap();
        scene.update(300, 200, 1).unwrap();
    }
    // The first one was for the text. After the second one the field has the keys.
    assert_eq!((used.get(), text.get()), (1, "an".into()));
}
/// The window that a label is for closes while the button is down on it.
#[test]
fn a_release_is_for_the_label_that_was_pressed() {
    for on_cross in [false, true] {
        let mut rig = Rig::new(3);
        let at = match on_cross {
            true => rig.cross(FIRST),
            false => rig.label(FIRST),
        };
        receive(&mut rig.scene, vec![event(BUTTON, 1, 1, at)]);
        rig.labels.update(|all| all.retain(|key| *key != FIRST));
        rig.show();
        // The next label is under the pointer by now.
        receive(&mut rig.scene, vec![event(BUTTON, 1, 0, at)]);
        rig.show();
        assert_eq!(rig.said(), [""; 0]);
        assert_eq!(rig.labels.get(), [FIRST + 1, FIRST + 2]);
    }
}

/// A label shows whether it is whole in view, and says nothing of the field that it is in.
#[test]
fn no_key_on_a_label_goes_around_what_the_field_waits_for() {
    for (labels, seen) in [(20, false), (2, true)] {
        both(labels, |rig| {
            let heard = Rc::new(RefCell::new(Vec::new()));
            let log = heard.clone();
            let mut rig = Rig {
                batches: rig.batches,
                ..Rig::with(labels, move |field| {
                    let log = log.clone();
                    let keys = FIRST..FIRST + labels;
                    let field = field.on_key(move |code, _, _| {
                        log.borrow_mut().push(code);
                        code == RETURN
                    });
                    field.only_with_in_view(keys)
                })
            };
            for code in [RETURN, SPACE] {
                for mods in 0..16 {
                    for value in [1, 2] {
                        let last = rig.scene.id(FIRST + labels - 1).unwrap();
                        rig.scene.focus(last).unwrap();
                        rig.show();
                        rig.value(code, mods, value);
                    }
                }
            }
            assert_eq!(heard.take(), [0; 0]);
            // In the field itself it is asked.
            rig.scene.focus(rig.scene.id(FIELD).unwrap()).unwrap();
            rig.show();
            rig.key(RETURN);
            assert_eq!(!heard.take().is_empty(), seen);
        })
    }
}
/// The same for the area around a text, whose handler gets the keys of the text.
#[test]
fn an_area_hears_no_key_before_what_it_waits_for_is_seen() {
    for seen in [false, true] {
        let heard = Rc::new(RefCell::new(Vec::new()));
        let (log, text) = (heard.clone(), State::new(String::new()));
        let typed = text.clone();
        let mut scene = Scene::new(move |_| {
            let log = log.clone();
            let area = Scroll::new(Paragraph::new("One line.\n".repeat(60)).key(TALK));
            let area = area.on_key(move |code, _, _| {
                log.borrow_mut().push(code);
                true
            });
            let field = TextEditor::new(typed.binding()).key(FIELD).autofocus(true);
            // Nothing has the key of `OTHER`.
            let waits = if seen { FIELD } else { OTHER };
            Column::new((area.only_with_in_view([waits]), field))
        });
        show(&mut scene);
        for (code, edits) in [(RETURN, vec![]), (SPACE, vec![edit(COMMIT_TEXT, " ")])] {
            scene.focus(scene.id(TALK).unwrap()).unwrap();
            show(&mut scene);
            let key = event(KEY, code, 1, (0, 0));
            scene.dispatch_input(vec![key], edits).unwrap();
        }
        let right = if seen { vec![RETURN, SPACE] } else { vec![] };
        assert_eq!(heard.take(), right);
        assert_eq!(text.get(), if seen { "" } else { " " });
    }
}
/// Letters that are meant for a password must never be read in another field.
#[test]
fn what_follows_a_password_is_never_shown_elsewhere() {
    const SECRET: u64 = 6;
    let both = |what| [(what, false), (what, true)];
    for (what, batches) in ["there", "read-only", "gone"].into_iter().flat_map(both) {
        for from in [TALK, AREA] {
            let (state, text) = (State::new("there"), State::new(String::new()));
            let (now, typed) = (state.clone(), text.clone());
            let scene = Scene::new(move |_| {
                let lines = Paragraph::new("One line.\n".repeat(60)).key(TALK);
                let mut all = vec![
                    Scroll::new(lines).key(AREA),
                    TextEditor::new(typed.binding()).key(FIELD).autofocus(true),
                ];
                if now.get() != "gone" {
                    let secret = Password::new(SECRET, "Password");
                    all.push(secret.read_only(now.get() == "read-only"))
                }
                Column::new(all)
            });
            let mut rig = Rig {
                scene,
                batches,
                ..Rig::new(0)
            };
            rig.show();
            let secret = rig.scene.id(SECRET).unwrap();
            rig.click(rig.middle(secret));
            rig.types("ab");
            rig.scene.focus(rig.scene.id(from).unwrap()).unwrap();
            state.set(what);
            rig.show();
            // A paste could be the password too. It comes nowhere, and the focus stays.
            assert!(Responder::new(&rig.scene, true, false).is_none());
            rig.scene.clipboard = "ef".into();
            assert!(rig.scene.invoke(Command::Paste).is_err());
            assert_eq!(rig.focus(), Some(from));
            rig.types("cd");
            rig.key(SPACE);
            rig.key(RETURN);
            assert_eq!(text.get(), "", "{what}");
            if what == "there" {
                assert_eq!(rig.focus(), Some(SECRET));
                assert!(Responder::new(&rig.scene, true, false).is_none());
                assert_eq!(rig.scene.take_secret(secret).unwrap(), "abcd ")
            } else {
                assert_eq!(rig.focus(), Some(from), "{what}");
                // A field that the person goes to has the letters again.
                rig.click(rig.middle(rig.scene.id(FIELD).unwrap()));
                rig.scene.focus(rig.scene.id(from).unwrap()).unwrap();
                rig.types("g");
                assert_eq!(text.get(), "g")
            }
        }
    }
}
/// A field from before that is read-only or behind a dialog does not send the letters on to another
/// one. If it is gone, the one that asks for the keys has them.
#[test]
fn letters_for_a_field_do_not_go_to_another_one() {
    for (what, right) in [("read-only", ""), ("dialog", ""), ("gone", "a")] {
        for from in [TALK, AREA] {
            let state = State::new("");
            let texts = [(); 2].map(|()| State::new(String::new()));
            let (now, typed) = (state.clone(), texts.clone());
            let mut scene = Scene::new(move |_| {
                let now = now.get();
                let talk = |key| Paragraph::new("One line.\n".repeat(60)).key(key);
                let first = TextEditor::new(typed[0].binding()).key(FIELD);
                let mut all = vec![
                    Scroll::new(talk(TALK)).key(AREA),
                    first.autofocus(now != "dialog"),
                ];
                if now != "gone" {
                    let other = TextEditor::new(typed[1].binding()).key(OTHER);
                    all.push(other.read_only(now == "read-only"))
                }
                if now == "dialog" {
                    all.push(Dialog::new(Paragraph::new("Sure?").key(SEND)).key(9))
                }
                Column::new(all)
            });
            show(&mut scene);
            for key in [OTHER, from] {
                scene.focus(scene.id(key).unwrap()).unwrap()
            }
            state.set(what);
            show(&mut scene);
            if what == "dialog" {
                scene.focus(scene.id(SEND).unwrap()).unwrap()
            }
            let had = scene.focused();
            assert_eq!(scene.field_to_type().is_none(), right.is_empty(), "{what}");
            scene.commit_text("a");
            assert_eq!(texts[0].get(), right, "{what}");
            assert_eq!(texts[1].get(), "", "{what}");
            assert_eq!(scene.focused() == had, right.is_empty(), "{what}");
        }
    }
}
#[test]
fn the_menu_of_a_label_is_that_of_its_field() {
    let mut rig = Rig::with(2, |field| field.context_menu(Menu::standard_editing));
    rig.key(LEFT);
    assert_eq!(rig.focus(), Some(FIRST + 1));
    rig.key(MENU);
    assert!(rig.scene.menu_rows().iter().any(|row| row.label == "Paste"));
    assert_eq!(rig.focus(), Some(FIELD));
}
/// From the last label the keys go to the start of the text, wherever its caret was.
#[test]
fn right_of_the_labels_is_the_start_of_the_text() {
    both(2, |mut rig| {
        rig.types("ab");
        rig.click(rig.label(FIRST + 1));
        assert_eq!(rig.focus(), Some(FIRST + 1));
        rig.key(RIGHT);
        rig.types("x");
        assert_eq!(rig.text.get(), "xab");
    })
}
/// Whoever types sees where, though the labels had been scrolled.
#[test]
fn a_key_brings_what_it_is_for_into_view() {
    both(20, |mut rig| {
        let whole = |rig: &Rig, key| rig.scene.tree.saw_whole(rig.scene.id(key).unwrap());
        let to_first = |rig: &mut Rig| {
            let at = rig.middle(rig.scene.id(FIELD).unwrap());
            rig.scene.wheel(at.0, at.1, -100).unwrap();
            rig.show();
            assert!(whole(rig, FIRST) && !whole(rig, FIRST + 19));
        };
        to_first(&mut rig);
        rig.key(LEFT);
        assert_eq!(rig.focus(), Some(FIRST + 19));
        assert!(whole(&rig, FIRST + 19));
        // The text is in the last line, behind that label.
        to_first(&mut rig);
        rig.scene.focus(rig.scene.id(TALK).unwrap()).unwrap();
        // Return only goes there, and changes no text that would bring itself into view.
        rig.key(RETURN);
        assert_eq!(rig.focus(), Some(FIELD));
        assert!(whole(&rig, FIRST + 19))
    })
}
/// The field is another one than in the picture. So who types on may not know what Return does there.
#[test]
fn a_field_that_nobody_has_seen_hears_that_the_keys_came() {
    let (version, came) = (State::new(1), Rc::new(RefCell::new(Vec::new())));
    let (now, log) = (version.clone(), came.clone());
    let mut rig = Rig::with(1, move |field| {
        let log = log.clone();
        let field = field.only_as_shown(now.get());
        field.on_unasked_focus(move |how| log.borrow_mut().push(how.from))
    });
    came.take();
    for (new, right) in [(false, vec![]), (true, vec![Some(TALK)])] {
        on_the_text(&mut rig);
        came.take();
        if new {
            version.set(2)
        }
        rig.scene.commit_text("a");
        assert_eq!(rig.focus(), Some(FIELD));
        assert_eq!(came.take(), right);
        rig.show();
    }
}
#[test]
fn an_area_that_takes_rich_data_keeps_a_paste() {
    let (got, text) = (State::new(0), State::new(String::new()));
    let (gets, typed) = (got.clone(), text.clone());
    let mut scene = Scene::new(move |_| {
        let gets = gets.clone();
        let lines = Paragraph::new("One line.\n".repeat(60)).key(TALK);
        let area = Scroll::new(lines).on_rich_paste(move |data| {
            gets.set(data.len());
            true
        });
        Column::new((area, TextEditor::new(typed.binding()).autofocus(true)))
    });
    show(&mut scene);
    scene.focus(scene.id(TALK).unwrap()).unwrap();
    let paste = Responder::new(&scene, true, false).unwrap();
    assert!(paste.insert(&mut scene, Content::Rich(b"abc")));
    assert_eq!((got.get(), text.get()), (3, String::new()));
    assert_eq!(scene.focused_key(), Some(TALK));
}
/// No letter of its name is there to read.
#[test]
fn a_label_without_a_letter_stops_the_question() {
    let mut seen = [0; 2];
    for wide in 20..140 {
        let mut rig = Rig::new(1);
        rig.size.0 = wide;
        let drawn = rig.show();
        let named = drawn.iter().any(|text| text.starts_with('O'));
        rig.scene.focus(rig.scene.id(SEND).unwrap()).unwrap();
        rig.show();
        rig.key(RETURN);
        assert_eq!(rig.said() == ["send"], named, "{wide}: {drawn:?}");
        seen[usize::from(named)] += 1
    }
    assert!(seen[0] > 5 && seen[1] > 5, "{seen:?}");
}

/// Both ways to paste. What comes back is the text of the field, or `None` if it was refused.
fn pasted(text: &str, joins: bool) -> Option<String> {
    let both = [false, true].map(|desktop| {
        let mut rig = Rig::with(0, move |field| {
            if joins {
                field.paste_as_one_line()
            } else {
                field
            }
        });
        rig.types("ab");
        rig.key(LEFT);
        let took = if desktop {
            let paste = Responder::new(&rig.scene, true, false).unwrap();
            paste.insert(&mut rig.scene, Content::Text(text))
        } else {
            rig.scene.clipboard = text.into();
            rig.scene.invoke(Command::Paste).is_ok()
        };
        rig.show();
        assert!(took || rig.text.get() == "ab", "a part of it came");
        took.then(|| rig.text.get())
    });
    assert_eq!(both[0], both[1], "{text:?}");
    both.into_iter().next().unwrap()
}
#[test]
fn a_paste_of_several_lines_can_become_one() {
    for (text, right) in [
        ("one", "one"),
        ("one\ntwo", "one two"),
        ("one\r\ntwo\rthree", "one two three"),
        ("one  \n\n \r\n\t two", "one two"),
        ("one  two", "one  two"),
        ("\none", " one"),
        ("one\r\n", "one "),
        ("\n", " "),
        (" \r\n\n ", " "),
        ("one\u{2028}two\u{2029}three", "one two three"),
        ("one\u{85}two\u{b}three\u{c}four", "one two three four"),
        ("fn a() {\n    b();\n}", "fn a() { b(); }"),
    ] {
        assert_eq!(pasted(text, true), Some(format!("a{right}b")), "{text:?}");
        // Without it a field refuses what it could not show, as ever.
        let odd = text.chars().any(char::is_control);
        let plain = (!odd).then(|| format!("a{text}b"));
        assert_eq!(pasted(text, false), plain, "{text:?}");
    }
    // Another odd character is still refused, and so is what is too long as one line.
    assert_eq!(pasted("one\n\u{1b}two", true), None);
    assert_eq!(pasted("one\ttwo\nthree", true), None);
    let long = "x".repeat(4092) + "\n";
    assert_eq!(pasted(&(long.clone() + "yy"), true), None);
    assert_eq!(pasted(&(long + "y"), true).unwrap().len(), 4096);
    // What counts is the one line.
    let many = "x\n".to_owned() + &" ".repeat(9000) + "y";
    assert_eq!(pasted(&many, true), Some("ax yb".into()));
}
/// It is for a paste. Typing and what the app gives stay as they are.
#[test]
fn only_a_paste_becomes_one_line() {
    let mut rig = Rig::with(0, |field| field.paste_as_one_line());
    rig.scene.commit_text("a\nb");
    assert_eq!(rig.text.get(), "");
    rig.text.set("a\nb".into());
    rig.show();
    rig.types("c");
    assert_eq!(rig.text.get(), "a\nbc");
    // The handler of an app gets the one line too.
    let got = State::new(String::new());
    let gets = got.clone();
    let rig = &mut Rig::with(0, move |field| {
        let gets = gets.clone();
        let field = field.on_text(move |text| gets.set(text.into()));
        field.paste_as_one_line()
    });
    let paste = Responder::new(&rig.scene, true, false).unwrap();
    assert!(paste.insert(&mut rig.scene, Content::Text("one\ntwo")));
    assert_eq!(got.get(), "one two");
}
/// The next label is under the pointer then, and its `×` too if both are as wide.
#[test]
fn a_double_click_on_a_cross_takes_one_label() {
    for picture in [false, true] {
        let mut rig = Rig::new(5);
        let at = rig.cross(FIRST);
        let mut click = |ms: u64| {
            for down in [1, 0] {
                let e = LocalInput {
                    time_ns: ms * 1_000_000,
                    ..event(BUTTON, 1, down, at)
                };
                receive(&mut rig.scene, vec![e]);
                if picture {
                    rig.show();
                }
            }
            rig.show();
            rig.labels.get().len()
        };
        assert_eq!([click(1000), click(1150)], [4, 4], "{picture}");
        // Whoever goes on clicking, or waits, takes the next one.
        assert_eq!([click(1300), click(2000)], [3, 2], "{picture}")
    }
}
/// If the next label is wider, the pointer is on its name and not on its `×`. It must not open that.
#[test]
fn a_double_click_on_a_cross_does_not_press_the_next_label() {
    for twice in [true, false] {
        let labels = State::new(vec![
            (FIRST, "Ink"),
            (FIRST + 1, "Paper for the large press"),
        ]);
        let pressed = Rc::new(std::cell::Cell::new(0));
        let (its, count) = (labels.clone(), pressed.clone());
        let mut scene = Scene::new(move |_| {
            let chip = |(key, label): (u64, &str)| {
                let (its, count) = (its.clone(), count.clone());
                Chip {
                    key,
                    label: label.into(),
                    remove: Some(Rc::new(move || {
                        its.update(|all| all.retain(|(other, _)| *other != key))
                    })),
                    press: Some(Rc::new(move || count.set(count.get() + 1))),
                }
            };
            let field = TextEditor::new(State::new(String::new()).binding()).key(FIELD);
            Column::new(field.chips(its.get().into_iter().map(chip).collect()))
        });
        show(&mut scene);
        let cross = scene.tree.cross_of(scene.id(FIRST).unwrap()).unwrap();
        let r = scene.tree.bounds(cross).unwrap();
        let at = (r.x + r.w as i32 / 2, r.y + r.h as i32 / 2);
        let mut click = |ms: u64| {
            for down in [1, 0] {
                let e = LocalInput {
                    time_ns: ms * 1_000_000,
                    ..event(BUTTON, 1, down, at)
                };
                receive(&mut scene, vec![e]);
            }
            show(&mut scene);
            (labels.get().len(), pressed.get())
        };
        assert_eq!(click(1000), (1, 0));
        if twice {
            assert_eq!(click(1150), (1, 0))
        }
        // From now on each press is one for the label, also two quick ones.
        assert_eq!([click(2000), click(2150)], [(1, 1), (1, 2)])
    }
}
#[test]
fn end_on_a_label_goes_to_the_end_of_the_text() {
    both(3, |mut rig| {
        rig.types("ab");
        rig.key(HOME);
        rig.key(LEFT);
        assert!(rig.on_label());
        rig.key(END);
        assert_eq!(rig.focus(), Some(FIELD));
        rig.types("c");
        assert_eq!(rig.text.get(), "abc")
    })
}
/// The menu does what Super+V does there.
#[test]
fn a_paste_from_the_menu_bar_goes_to_the_field_too() {
    for on in [FIELD, FIRST, TALK] {
        let text = State::new(String::from("ab"));
        let its = text.clone();
        let mut scene = Scene::new(move |_| {
            let chip = Chip {
                key: FIRST,
                label: "Order".into(),
                remove: None,
                press: None,
            };
            Column::new((
                MenuBar::new(MenuBar::item("Edit", Menu::standard_editing)),
                Paragraph::new(ANSWER).key(TALK),
                TextEditor::new(its.binding())
                    .key(FIELD)
                    .chips(vec![chip])
                    .autofocus(true),
            ))
        });
        show(&mut scene);
        scene.clipboard = "c".into();
        scene.focus(scene.id(on).unwrap()).unwrap();
        show(&mut scene);
        for down in [1, 0] {
            receive(&mut scene, vec![event(BUTTON, 1, down, (12, 10))]);
        }
        let rows = scene.menu_rows();
        let paste = rows.iter().position(|row| row.label == "Paste").unwrap();
        assert!(rows[paste].enabled, "{on}");
        for _ in 0..rows.iter().take(paste).filter(|row| row.enabled).count() {
            scene.menu_key(MenuKey::Down).unwrap()
        }
        scene.menu_key(MenuKey::Enter).unwrap();
        assert_eq!(text.get(), "abc", "{on}");
        assert_eq!(scene.focused_key(), Some(FIELD))
    }
}
