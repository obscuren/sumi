//! Keys do the same however late the pictures are. Each case is typed slowly, with a picture after
//! each key, then without a picture until the end, and then all in one batch.
use super::*;
use crate::keys::{BACKSPACE, F, O, S, UP};

const MAIL: Id = 1;
const NAME: Id = 2;
const SECRET: Id = 3;
const PAGE: Id = 4;
const FILES: Id = 5;
const ASK: Id = 6;
const ANSWER: Id = 7;
const NEXT: Id = 8;
const CODE: Id = 9;
const DONE: Id = 10;
/// A letter here that looks like an accent.
const GRAVE: u16 = 0x35;

/// What the keys can change.
#[derive(Clone)]
struct Form {
    mail: State<bool>,
    texts: [State<String>; 3],
    files: State<Vec<Id>>,
    dialog: State<bool>,
    second: State<bool>,
    /// Where the app wants the focus: Ctrl+S in the name, Ctrl+O on the page, Ctrl+F in the password.
    wants: State<Id>,
    log: Log,
}
impl Form {
    fn new() -> Self {
        Self {
            mail: State::new(false),
            texts: [(); 3].map(|_| State::new(String::new())),
            files: State::new(vec![2]),
            dialog: State::new(false),
            second: State::new(false),
            wants: State::new(0),
            log: Log::default(),
        }
    }
    fn view(&self) -> View {
        let [name, answer, code] = &self.texts;
        let to = |state: &State<bool>, value| {
            let state = state.clone();
            move || state.set(value)
        };
        if self.second.get() {
            let code = TextEditor::new(code.binding()).key(CODE);
            return Column::new((Text::new("Code"), code.autofocus(true)));
        }
        let log = self.log.clone();
        let page = Drawing::new("Page", |_, _| {}).on_key(move |code, mods, repeat| {
            if matches!(code, TAB | MENU) || mods & mods::CTRL != 0 {
                return false;
            }
            log.borrow_mut().push(format!("{code} {mods} {repeat}"));
            true
        });
        let files = (1..=3).map(|i| (i, format!("File {i}"))).collect();
        let wants = |key| {
            let wants = self.wants.clone();
            move |_: Option<Id>| wants.set(key)
        };
        let mut all = vec![
            Checkbox::new("Mail", self.mail.binding()).key(MAIL),
            TextEditor::new(name.binding())
                .key(NAME)
                .autofocus(self.wants.get() == NAME),
            Password::new(SECRET, "Password").autofocus(self.wants.get() == SECRET),
            page.key(PAGE).autofocus(self.wants.get() == PAGE),
            FileTree::new(files, self.files.binding()).key(FILES),
            Button::new("Ask", to(&self.dialog, true)).key(ASK),
            Button::new("Next", to(&self.second, true)).key(NEXT),
        ];
        if self.dialog.get() {
            let field = TextEditor::new(answer.binding()).key(ANSWER);
            let done = Button::new("Done", to(&self.dialog, false)).key(DONE);
            all.push(Dialog::new((field, done)).key(20))
        }
        Column::new(all)
            .on_command(Command::Save, |_| true, wants(NAME))
            .on_command(Command::Open, |_| true, wants(PAGE))
            .on_command(Command::Find, |_| true, wants(SECRET))
            .context_menu(|m| {
                m.submenu("Edit", |m| m.command(Command::Open))
                    .submenu("Print", |m| m.command(Command::Open))
            })
    }
}
/// A window with that form and the focus on `key`.
fn rig(form: &Form, key: Id) -> Rig {
    let mut r = Rig::new();
    let view = form.clone();
    r.scene = Scene::new(move |_| view.view());
    r.focus(true);
    r.scene.focus(r.scene.id(key).unwrap()).unwrap();
    r.turns();
    r
}
fn tap(code: u16) -> Vec<LocalInput> {
    with(code, 0)
}
fn with(code: u16, mods: u16) -> Vec<LocalInput> {
    [1, 0].map(|value| held(code, mods, value)).into()
}
fn word(text: &str) -> Vec<LocalInput> {
    let code = |b: u8| if b == b' ' { SPACE } else { u16::from(b) - 93 };
    text.bytes().flat_map(|b| tap(code(b))).collect()
}
fn accent() -> Vec<LocalInput> {
    with(ACCENT, mods::ALT)
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Pace {
    Slow,
    NoPicture,
    OneBatch,
}
/// Everything that the keys left behind. Dots stand for what is empty.
fn typed(start: Id, events: &[LocalInput], pace: Pace) -> String {
    let form = Form::new();
    let mut r = rig(&form, start);
    r.late = pace != Pace::Slow;
    let size = if pace == Pace::OneBatch { MAX_BATCH } else { 1 };
    for batch in events.chunks(size) {
        r.input(batch.to_vec())
    }
    r.late = false;
    r.turns();
    let mut all: Vec<String> = form.texts.iter().map(State::get).collect();
    let secret = r.scene.id(SECRET);
    all.insert(
        1,
        secret.map_or(String::new(), |id| r.scene.take_secret(id).unwrap()),
    );
    if form.mail.get() {
        all.push("mail".into())
    }
    if form.files.get() != [2] {
        all.push(format!("files {:?}", form.files.get()))
    }
    all.extend(form.log.take());
    let or_dot = |s: String| if s.is_empty() { ".".into() } else { s };
    all.into_iter().map(or_dot).collect::<Vec<_>>().join("|")
}
const MAX_BATCH: usize = sumi_proto::screen::MAX_INPUTS;

/// The texts in the order name, password, answer in the dialog, code on the second page.
#[track_caller]
fn all_ways(start: Id, parts: &[Vec<LocalInput>], expected: &str) {
    let events = parts.concat();
    for pace in [Pace::Slow, Pace::NoPicture, Pace::OneBatch] {
        assert_eq!(typed(start, &events, pace), expected, "{pace:?}")
    }
}

#[test]
fn letters_right_after_tab_reach_the_field() {
    all_ways(MAIL, &[tap(TAB), word("tea x")], "tea x|.|.|.");
    // Backwards, and into a password.
    let back = with(TAB, mods::SHIFT);
    all_ways(PAGE, &[back, word("tea")], ".|tea|.|.");
    let two = [tap(TAB), word("ab"), tap(TAB), word("cd")];
    all_ways(MAIL, &two, "ab|cd|.|.");
}
#[test]
fn letters_right_after_a_click_reach_the_field() {
    let form = Form::new();
    let r = rig(&form, MAIL);
    for (key, expected) in [(NAME, "tea|.|.|."), (SECRET, ".|tea|.|.")] {
        let click = [1, 0].map(|down| event(BUTTON, 1, down, r.at(key)));
        all_ways(PAGE, &[click.into(), word("tea")], expected)
    }
}
#[test]
fn letters_reach_the_field_that_the_app_gave_the_focus() {
    let save = with(S, mods::CTRL);
    all_ways(MAIL, &[save.clone(), word("tea")], "tea|.|.|.");
    all_ways(FILES, &[save, word("tea")], "tea|.|.|.");
    // A page that comes in the place of another one.
    all_ways(NEXT, &[tap(RETURN), word("tea")], ".|.|.|tea");
}
#[test]
fn letters_go_to_a_dialog_that_opens_and_to_the_field_behind_one_that_closes() {
    let open = [tap(SPACE), word("tea")];
    all_ways(ASK, &open, ".|.|tea|.");
    // The shortcut takes the focus from the button to the name, and Shift+Tab goes on from there.
    let close = [open.concat(), tap(TAB), tap(SPACE)].concat();
    let back = vec![tap(TAB); 3].concat();
    all_ways(ASK, &[close, back, word("ab")], "ab|.|tea|.");
}
/// Nobody takes the text there, so it is a key.
#[test]
fn keys_right_after_a_field_are_no_text() {
    let back = || with(TAB, mods::SHIFT);
    for press in [SPACE, RETURN] {
        let keys = [word("ab"), back(), tap(press)];
        all_ways(NAME, &keys, "ab|.|.|.|mail");
    }
    let repeat = vec![held(4, 0, 1), held(4, 0, 2), held(4, 0, 0)];
    let shift = with(5, mods::SHIFT);
    let keys = [word("ab"), tap(TAB), tap(SPACE), repeat, shift, tap(UP)];
    let page = "44 0 false|4 0 false|4 0 true|5 1 false|82 0 false";
    all_ways(SECRET, &keys, &format!(".|ab|.|.|{page}"));
    // A list goes by the arrows and not by letters. The shortcut is none for the field.
    let keys = [tap(TAB), tap(TAB), word("x"), tap(UP)];
    all_ways(SECRET, &keys, ".|.|.|.|files [1]");
    let keys = [word("a"), with(S, mods::CTRL), word("b")];
    all_ways(NAME, &keys, "ab|.|.|.");
}
#[test]
fn letters_go_back_and_forth_with_the_focus() {
    let back = || with(TAB, mods::SHIFT);
    let keys = [
        word("ab"),
        tap(TAB),
        word("cd"),
        back(),
        back(),
        word(" x"),
        tap(TAB),
        tap(END),
        word("e f"),
    ];
    all_ways(NAME, &keys, "abe f|cd|.|.|mail");
}
/// An accent is for a letter in the same place, whatever takes the focus elsewhere.
#[test]
fn an_accent_does_not_come_along_to_another_element() {
    let save = || with(S, mods::CTRL);
    all_ways(NAME, &[accent(), word("e")], "é|.|.|.");
    all_ways(NAME, &[accent(), tap(TAB), word("e")], ".|e|.|.");
    all_ways(MAIL, &[accent(), tap(TAB), word("e")], "e|.|.|.");
    all_ways(MAIL, &[tap(TAB), accent(), word("e")], "é|.|.|.");
    // An arrow does not end it.
    let keys = [word("ab"), accent(), tap(LEFT), word("e")];
    all_ways(NAME, &keys, "aéb|.|.|.");
    // A shortcut does not end it in windowd. Here nobody took it, so the next key is whole.
    for (keys, expected) in [
        (word("ee"), "ee"),
        (word("x"), "x"),
        (word(" x"), " x"),
        ([word("a"), accent(), word("e")].concat(), "aé"),
    ] {
        all_ways(
            MAIL,
            &[accent(), save(), keys],
            &format!("{expected}|.|.|."),
        );
    }
    // Only that one.
    let keys = [accent(), save(), word("x"), tap(GRAVE)];
    all_ways(MAIL, &keys, "x`|.|.|.");
    // Between two fields too, and above all not into a password.
    let secret = || with(F, mods::CTRL);
    all_ways(NAME, &[accent(), secret(), word("e")], ".|e|.|.");
    all_ways(SECRET, &[accent(), save(), word("e")], "e|.|.|.");
    let keys = [word("a"), accent(), tap(TAB), word("b")];
    all_ways(NAME, &keys, "a|b|.|.");
    // Backspace takes back a letter there, and not only the accent.
    let keys = [
        word("ab"),
        tap(TAB),
        tap(TAB),
        accent(),
        save(),
        tap(BACKSPACE),
    ];
    all_ways(NAME, &keys, &format!("a|.|.|.|{ACCENT} 4 false"));
}
/// It ends with the focus of its element, with a key that ends it, and with the window's focus.
#[test]
fn an_accent_that_has_ended_changes_no_later_key() {
    let away = [O, S].map(|code| with(code, mods::CTRL)).concat();
    all_ways(NAME, &[accent(), away, word("e")], "e|.|.|.");
    all_ways(MAIL, &[accent(), tap(TAB), tap(GRAVE)], "`|.|.|.");
    let form = Form::new();
    let mut r = rig(&form, PAGE);
    r.input(accent());
    r.focus(true);
    r.input(with(S, mods::CTRL));
    r.input(tap(GRAVE));
    assert_eq!(form.texts[0].get(), "`");
}
/// No key is pressed while the focus is elsewhere.
#[test]
fn an_accent_ends_when_the_app_moves_the_focus() {
    for (to, back, expected) in [
        (PAGE, true, ["e", ""]),
        (SECRET, true, ["e", ""]),
        (SECRET, false, ["", "e"]),
        (NAME, false, ["é", ""]),
    ] {
        let form = Form::new();
        let mut r = rig(&form, NAME);
        r.input(accent());
        form.wants.set(to);
        r.turns();
        if back {
            form.wants.set(NAME);
            r.turns();
        }
        r.input(word("e"));
        let secret = r.scene.take_secret(r.scene.id(SECRET).unwrap()).unwrap();
        assert_eq!([form.texts[0].get(), secret], expected, "{to} {back}");
    }
    // Without a new window or a picture.
    let form = Form::new();
    let mut r = rig(&form, SECRET);
    r.input(accent());
    r.late = true;
    r.scene.focus(r.scene.id(NAME).unwrap()).unwrap();
    r.input(word("e"));
    assert_eq!(form.texts[0].get(), "e");
    // A dialog with a field of its own, and the field behind it again.
    for closes in [false, true] {
        let form = Form::new();
        let mut r = rig(&form, NAME);
        r.input(accent());
        form.dialog.set(true);
        r.turns();
        if closes {
            form.dialog.set(false);
            r.turns();
        }
        r.input(word("e"));
        assert_eq!(form.texts[usize::from(!closes)].get(), "e");
    }
}
/// A close question or a hidden window calls off what is under way. `windowd` keeps the accent then,
/// as the window keeps the focus.
#[test]
fn an_accent_that_was_called_off_does_not_come_back() {
    for start in [MAIL, NAME] {
        let form = Form::new();
        let mut r = rig(&form, start);
        r.input(accent());
        r.hide();
        r.input(with(S, mods::CTRL));
        r.input(word("e"));
        r.input(accent());
        r.input(word("e"));
        assert_eq!(form.texts[0].get(), "eé", "{start}");
    }
}
/// The next letter in a menu looks for a row, and has no accent from before. The other way round too.
#[test]
fn an_accent_ends_with_its_menu() {
    for (menu, expected) in [(true, "e"), (false, "é")] {
        let form = Form::new();
        let mut r = rig(&form, NAME);
        if menu {
            assert!(r.scene.keyboard_menu())
        }
        r.input(accent());
        // The window is made anew, and that closes the menu.
        form.mail.set(true);
        r.turns();
        assert!(r.scene.popup.is_none());
        r.input(word("e"));
        assert_eq!(form.texts[0].get(), expected);
    }
}
/// What came before a dialog that opened meanwhile does nothing, and so does its accent.
#[test]
fn an_accent_that_was_dropped_does_not_come_back() {
    let mut r = Rig::new();
    r.desktop(PASTE);
    r.input(accent());
    r.dialog.set(true);
    r.turns();
    r.say(Say::Yes);
    r.input(word("e"));
    assert_eq!(r.texts.each_ref().map(State::get), ["", "e"]);
}
/// Switching it off and on would lose a letter in between.
#[test]
fn the_text_mode_is_asked_for_once() {
    let form = Form::new();
    let mut r = rig(&form, MAIL);
    let events = [
        tap(TAB),
        accent(),
        tap(MENU),
        tap(ESCAPE),
        tap(TAB),
        tap(TAB),
    ];
    for e in events.concat() {
        r.input(vec![e]);
        assert!(r.screen.typing);
    }
    r.scene.focus(r.scene.id(NAME).unwrap()).unwrap();
    r.desktop(PASTE);
    r.say(Say::Yes);
    assert_eq!(form.texts[0].get(), "sumi");
    r.focus(true);
    assert!(r.screen.typing);
    assert_eq!(r.screen.asked, 1);
}
/// The focus goes about between two fields, a password and what takes no text, by keys and by the app.
#[test]
fn any_keys_do_the_same_at_any_pace() {
    let ctrl = |code| with(code, mods::CTRL);
    let all = [
        tap(TAB),
        with(TAB, mods::SHIFT),
        word("a"),
        word("e"),
        word("x"),
        with(8, mods::SHIFT),
        tap(SPACE),
        tap(GRAVE),
        accent(),
        accent(),
        accent(),
        tap(BACKSPACE),
        tap(LEFT),
        tap(END),
        tap(RETURN),
        tap(ESCAPE),
        tap(MENU),
        ctrl(S),
        ctrl(O),
        ctrl(F),
    ];
    let starts = [MAIL, NAME, SECRET, PAGE, FILES, ASK];
    let (mut accents, mut secrets, mut answers) = (0, 0, 0);
    for seed in 1..=300 {
        let mut dice = Dice((seed * 0x9E37_79B9) | 1);
        let start = dice.one(&starts);
        let keys: Vec<usize> = (0..24).map(|_| dice.below(all.len())).collect();
        let events: Vec<_> = keys.iter().flat_map(|i| all[*i].clone()).collect();
        let slow = typed(start, &events, Pace::Slow);
        for pace in [Pace::NoPicture, Pace::OneBatch] {
            let fast = typed(start, &events, pace);
            assert_eq!(fast, slow, "{seed} {pace:?}: from {start} {keys:?}")
        }
        let texts: Vec<_> = slow.split('|').collect();
        accents += usize::from(slow.contains('é'));
        secrets += usize::from(texts[1] != ".");
        answers += usize::from(texts[2] != ".");
    }
    let enough = accents > 15 && secrets > 60 && answers > 5;
    assert!(enough, "{accents} {secrets} {answers}");
}
