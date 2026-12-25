//! A person selects text of a paragraph and copies it, with the mouse alone and with the keys alone.
use super::{pointer_input::*, *};
use crate::keys::*;
use semantics::{Subject, Surface};
use std::cell::RefCell;
use sumi_gfx::text::{Face, layout, wrap};
use sumi_proto::window::{BUTTON, LocalInput, MOTION, SCROLL};

const TEXT: &str = "Two orders are not paid yet: 1042 from North Paper and 1043 from Studio Ink.\n\n\
                    Both were sent in December.";

/// One paragraph with the key 1 above a field with the key 3, and the state of the text.
fn window(text: &str) -> (Scene, State<Rc<str>>) {
    let text = State::new(Rc::from(text));
    let (shown, field) = (text.clone(), State::new("a field".to_owned()));
    let scene = Scene::new(move |_| {
        Column::new((
            Scroll::new(Paragraph::new(shown.get()).label("Answer").key(1)).key(2),
            TextEditor::new(field.binding()).key(3),
            Button::new("Go", || {}).key(4),
        ))
    });
    (scene, text)
}
fn shown(text: &str) -> (Scene, State<Rc<str>>) {
    let (mut scene, text) = window(text);
    show(&mut scene);
    (scene, text)
}
fn wide(text: &str) -> i32 {
    layout(text, Face::Ui, 13, 1).unwrap().width() as i32
}
/// A point just behind the start of the letter at this place of the text.
fn letter(scene: &Scene, key: u64, text: &str, at: usize) -> (i32, i32) {
    let id = scene.id(key).unwrap();
    let r = scene.tree.bounds(id).unwrap();
    let (x, y) = scene.tree.local_point(id, 0, 0).unwrap();
    let lines = wrap(text, Face::Ui, 13, 1, r.w).unwrap();
    let line = lines.iter().rposition(|line| line.start <= at).unwrap();
    let high = layout("M", Face::Ui, 13, 1).unwrap().height() as i32;
    let start = lines[line].start;
    let down = line as i32 * high + high / 2;
    (wide(&text[start..at]) + 1 - x, down - y)
}
fn button(down: i32, at: (i32, i32)) -> LocalInput {
    event(BUTTON, 1, down, at)
}
fn moved(at: (i32, i32)) -> LocalInput {
    event(MOTION, 0, 0, at)
}
/// From one letter up to another one, each step in a batch of its own.
fn drag(scene: &mut Scene, text: &str, from: usize, to: usize) {
    let (from, to) = (letter(scene, 1, text, from), letter(scene, 1, text, to));
    for e in [button(1, from), moved(to), button(0, to)] {
        receive(scene, vec![e]);
        show(scene)
    }
}
fn selected(scene: &Scene) -> &str {
    scene.selection(scene.id(1).unwrap()).unwrap_or_default()
}
/// What Super+C would give the desktop now.
fn copied(scene: &Scene) -> Option<String> {
    Some(Responder::new(scene, false, false)?.selection)
}
fn stops(scene: &mut Scene) -> Vec<Option<u64>> {
    let mut all: Vec<Option<u64>> = Vec::new();
    loop {
        scene.key(TAB, 0, false);
        let key = scene.focused_key();
        if scene.focused().is_none() || all.contains(&key) {
            return all;
        }
        all.push(key)
    }
}
fn subject(scene: &mut Scene) -> Subject {
    let window = Surface {
        session: 1,
        generation: 1,
        window: 1,
    };
    scene.describe(window).unwrap().subject
}

#[test]
fn a_drag_selects_across_lines() {
    let (mut scene, _) = shown(TEXT);
    let place = |what: &str| TEXT.find(what).unwrap();
    let (from, to) = (place("orders"), place("were"));
    assert!(letter(&scene, 1, TEXT, from).1 < letter(&scene, 1, TEXT, to).1);
    drag(&mut scene, TEXT, from, to);
    assert_eq!(selected(&scene), &TEXT[from..to]);
    assert_eq!(scene.focused(), scene.id(1));
    // Upwards it is the same.
    drag(&mut scene, TEXT, to, from);
    assert_eq!(selected(&scene), &TEXT[from..to]);
    // A click selects nothing.
    drag(&mut scene, TEXT, to, to);
    assert_eq!(selected(&scene), "");
}
#[test]
fn keys_alone_select_and_copy() {
    let line = |n| format!("Order {n} is paid.\n");
    let text: String = (1..=40).map(line).collect();
    let (mut scene, _) = shown(&text);
    // It is longer than its area, so Tab stops at it.
    scene.focus(scene.id(2).unwrap()).unwrap();
    scene.key(TAB, 0, false);
    assert_eq!(scene.focused(), scene.id(1));
    scene.key(DOWN, SHIFT, false);
    scene.key(DOWN, SHIFT, false);
    assert_eq!(selected(&scene), line(1) + &line(2));
    for _ in 0..5 {
        scene.key(RIGHT, SHIFT, false)
    }
    assert_eq!(selected(&scene), line(1) + &line(2) + "Order");
    scene.key(LEFT, SHIFT, false);
    scene.key(UP, SHIFT, false);
    assert_eq!(selected(&scene), line(1) + "Orde");
    scene.key(END, SHIFT, false);
    assert_eq!(selected(&scene), (line(1) + &line(2)).trim_end());
    scene.key(HOME, SHIFT, false);
    assert_eq!(selected(&scene), line(1));
    assert_eq!(copied(&scene).as_deref(), Some(&*line(1)));
    for mods in [CTRL, SUPER] {
        scene.key(LEFT, 0, false);
        assert_eq!(selected(&scene), "");
        scene.key(A, mods, false);
        assert_eq!(selected(&scene), text);
    }
    assert_eq!(copied(&scene), Some(text));
}
#[test]
fn copy_gives_the_text_without_our_line_breaks() {
    let words =
        "A sentence that is much longer than the window, so that it goes on below. ".repeat(3);
    let text = format!("{words}\r\nAnd\ta \u{202e}second one.");
    let (mut scene, _) = shown(&text);
    scene.focus(scene.id(1).unwrap()).unwrap();
    scene.key(A, SUPER, false);
    // As it is, also with what shows as a sign.
    assert_eq!(copied(&scene).as_deref(), Some(&*text));
    scene.key(C, CTRL, false);
    let field = scene.id(3).unwrap();
    scene.focus(field).unwrap();
    assert_eq!(scene.clipboard, text);
    // From within one line to within another one.
    let (from, to) = (text.find("much").unwrap(), text.rfind("goes").unwrap());
    drag(
        &mut scene,
        &text.replace(['\t', '\u{202e}'], "\u{fffd}"),
        from,
        to,
    );
    assert_eq!(copied(&scene).as_deref(), Some(&text[from..to]));
}
#[test]
fn a_selection_stays_while_the_text_grows() {
    let (mut scene, text) = shown(TEXT);
    let from = TEXT.find("Both").unwrap();
    let mut whole = TEXT.to_owned();
    let mut more = |piece: &str| {
        whole.push_str(piece);
        text.set(whole.as_str().into())
    };
    let (start, end) = (
        letter(&scene, 1, TEXT, from),
        letter(&scene, 1, TEXT, TEXT.len()),
    );
    // Also while the button is held, and in the round in which more comes.
    receive(&mut scene, vec![button(1, start)]);
    more(" More");
    receive(&mut scene, vec![moved(end)]);
    show(&mut scene);
    assert_eq!(selected(&scene), &TEXT[from..]);
    more(" comes.\nAnd more.");
    show(&mut scene);
    receive(&mut scene, vec![button(0, end)]);
    assert_eq!(selected(&scene), &TEXT[from..]);
    assert_eq!(copied(&scene).as_deref(), Some(&TEXT[from..]));
}
#[test]
fn a_selection_in_replaced_text_is_gone() {
    for held in [false, true] {
        let (mut scene, text) = shown(TEXT);
        let at = |scene: &Scene, at| letter(scene, 1, TEXT, at);
        let (from, to) = (at(&scene, 4), at(&scene, 40));
        receive(&mut scene, vec![button(1, from), moved(to)]);
        assert_eq!(selected(&scene), &TEXT[4..40]);
        if !held {
            receive(&mut scene, vec![button(0, to)]);
        }
        text.set("Another text that is about as long as the one before it, and says less.".into());
        show(&mut scene);
        assert_eq!(selected(&scene), "");
        // What is left of the drag is for nothing.
        let far = at(&scene, 10);
        receive(&mut scene, vec![moved(far), button(0, far)]);
        assert_eq!((selected(&scene), copied(&scene)), ("", None));
        assert_eq!(subject(&mut scene), Subject::Nothing)
    }
}
#[test]
fn the_selection_is_described() {
    let (mut scene, _) = shown(TEXT);
    assert_eq!(subject(&mut scene), Subject::Nothing);
    drag(&mut scene, TEXT, 4, 40);
    let Subject::Text { text, total, .. } = subject(&mut scene) else {
        panic!("no text")
    };
    assert_eq!((&*text, total), (&TEXT[4..40], 36));
    // Who goes to a button still means this, but not who goes to a field.
    scene.focus(scene.id(4).unwrap()).unwrap();
    assert!(matches!(
        subject(&mut scene),
        Subject::Text { total: 36, .. }
    ));
    scene.focus(scene.id(3).unwrap()).unwrap();
    assert_eq!(subject(&mut scene), Subject::Nothing);
    scene.key(A, CTRL, false);
    assert!(matches!(
        subject(&mut scene),
        Subject::Text { total: 7, .. }
    ));
}
/// Who marked a text means it, also when it is scrolled away, as in a field.
#[test]
fn a_selection_out_of_view_is_still_told() {
    let text = "Order 1042 is not paid.\n".repeat(40);
    let (mut scene, _) = shown(&text.replacen("1042", "1001", 1));
    scene.focus(scene.id(1).unwrap()).unwrap();
    for _ in 0..10 {
        scene.key(RIGHT, SHIFT, false)
    }
    scene.wheel(5, 5, 100).unwrap();
    show(&mut scene);
    let window = Surface {
        session: 1,
        generation: 1,
        window: 1,
    };
    let told = scene.describe(window).unwrap();
    let of_text = told.nodes.iter().find(|n| n.label == "Answer").unwrap();
    assert!(!of_text.value.as_ref().unwrap().contains("1001"));
    assert!(matches!(told.subject, Subject::Text { text, .. } if text == "Order 1001"));
}
#[test]
fn a_form_gets_no_more_tab_stops() {
    let field = State::new(String::new());
    let mut scene = Scene::new(move |_| {
        let mut all = vec![Paragraph::new(TEXT).key(1)];
        for key in 10..30 {
            all.push(Text::new("Name"));
            all.push(Paragraph::new("What stands on the letter.").key(100 + key));
            all.push(TextEditor::new(field.binding()).key(key));
        }
        Scroll::new(all).key(2)
    });
    show(&mut scene);
    let fields = (10..30).map(Some);
    let right: Vec<_> = [Some(2)].into_iter().chain(fields).collect();
    assert_eq!(stops(&mut scene), right);
    // Also if a text at the edge is cut off, or somebody has clicked it.
    scene.focus(scene.id(2).unwrap()).unwrap();
    scene.key(HOME, 0, false);
    scene.wheel(20, 20, 1).unwrap();
    show(&mut scene);
    let at = scene.tree.bounds(scene.id(1).unwrap()).unwrap();
    for down in [1, 0] {
        receive(&mut scene, vec![button(down, (at.x + 3, at.y + 3))]);
    }
    assert_eq!(scene.focused(), scene.id(1));
    assert_eq!(stops(&mut scene)[0], Some(10));
    scene.focus(scene.id(29).unwrap()).unwrap();
    assert_eq!(stops(&mut scene), right);
}

/// Within half a second and at the same place a second click is for a word.
#[test]
fn a_double_click_is_two_soon_after_each_other() {
    const SOON: u64 = 500_000_000;
    let at = TEXT.find("North").unwrap() + 2;
    for (wait, by, word) in [
        (SOON, 0, true),
        (SOON, 4, true),
        (SOON + 1, 0, false),
        (1, 5, false),
    ] {
        let (mut scene, _) = shown(TEXT);
        let (x, y) = letter(&scene, 1, TEXT, at);
        let mut click = |time_ns, x| {
            for down in [1, 0] {
                let e = LocalInput {
                    time_ns,
                    ..button(down, (x, y))
                };
                receive(&mut scene, vec![e]);
                show(&mut scene)
            }
            selected(&scene).to_owned()
        };
        assert_eq!(click(7, x), "");
        let right = if word { "North" } else { "" };
        assert_eq!(click(7 + wait, x + by), right, "{wait} {by}");
        // A third one is a first one.
        if word {
            assert_eq!(click(8 + wait, x + by), "")
        }
    }
    // The start and the end of two drags are none.
    let (mut scene, _) = shown(TEXT);
    drag(&mut scene, TEXT, at, at + 9);
    drag(&mut scene, TEXT, at, at);
    assert_eq!(selected(&scene), "");
    // With Shift a click goes on from the last one.
    let to = letter(&scene, 1, TEXT, at + 5);
    let e = LocalInput {
        mods: SHIFT,
        time_ns: 1 << 40,
        ..button(1, to)
    };
    receive(&mut scene, vec![e, button(0, to)]);
    assert_eq!(selected(&scene), &TEXT[at..at + 5]);
}
/// Input can have to wait, and the text can be another one when its turn comes.
#[test]
fn a_press_that_waited_is_for_what_was_on_the_screen() {
    for (new, right) in [
        (TEXT.to_owned() + " More.", &TEXT[4..20]),
        // The same line stands lower.
        ("New.\n".to_owned() + TEXT, ""),
        (TEXT.replace("orders", "ORDERS"), ""),
        (String::new(), ""),
    ] {
        let (mut scene, text) = shown(TEXT);
        let (from, to) = (letter(&scene, 1, TEXT, 4), letter(&scene, 1, TEXT, 20));
        let events = vec![button(1, from), moved(to), button(0, to)];
        let look = scene.look_at(&events);
        text.set(new.as_str().into());
        show(&mut scene);
        scene.dispatch_seen(events, vec![], look).unwrap();
        assert_eq!(selected(&scene), right, "{new:?}");
        show(&mut scene);
    }
}
#[test]
fn a_menu_copies_what_is_selected() {
    let (mut scene, _) = shown(TEXT);
    let menu = |scene: &mut Scene, at| {
        for down in [1, 0] {
            receive(scene, vec![event(BUTTON, 2, down, at)]);
        }
        let rows = scene.menu_rows().into_iter();
        rows.map(|row| (row.label, row.enabled)).collect::<Vec<_>>()
    };
    let rows = |copy| vec![("Copy".to_owned(), copy), ("Select All".to_owned(), true)];
    drag(&mut scene, TEXT, 4, 20);
    let (inside, outside) = (letter(&scene, 1, TEXT, 10), letter(&scene, 1, TEXT, 30));
    assert_eq!(menu(&mut scene, inside), rows(true));
    scene.menu_key(MenuKey::Enter).unwrap();
    assert_eq!(scene.clipboard, &TEXT[4..20]);
    assert_eq!(menu(&mut scene, outside), rows(false));
    assert_eq!(selected(&scene), "");
    // The first that can be chosen is Select All.
    scene.menu_key(MenuKey::Enter).unwrap();
    assert_eq!(selected(&scene), TEXT);
    // By the keys alone.
    scene.key(MENU, 0, false);
    assert_eq!(scene.menu_rows().len(), 2);
    scene.key(ESCAPE, 0, false);
    assert_eq!(selected(&scene), TEXT);
}
/// The second button is pressed right after a drag. On a slow computer its events can come together, or
/// before the picture with the selection is painted or on the screen. The menu opens all the same.
#[test]
fn the_menu_of_a_text_opens_at_any_pace() {
    let paint = |scene: &mut Scene| {
        scene.update(300, 200, 1).unwrap();
        let mut pixels = vec![0; 300 * 200];
        let format = sumi_gfx::Format::Opaque;
        let mut canvas = Canvas::new(&mut pixels, 300, 200, 300, 1, format).unwrap();
        scene.paint(&mut canvas, true).unwrap();
        scene.picture_sent();
    };
    // Between two events: nothing, the end of a batch, and a picture that is on its way to the screen.
    const PACES: usize = 3;
    for paces in 0..PACES.pow(5) {
        let (mut scene, _) = window(TEXT);
        paint(&mut scene);
        scene.picture_ended(true, 0);
        let at = |scene: &Scene, place| letter(scene, 1, TEXT, place);
        let (from, to, on) = (at(&scene, 4), at(&scene, 20), at(&scene, 10));
        let events = [
            button(1, from),
            moved(to),
            button(0, to),
            moved(on),
            event(BUTTON, 2, 1, on),
            event(BUTTON, 2, 0, on),
        ];
        let mut batch = Vec::new();
        for (i, e) in events.into_iter().enumerate() {
            batch.push(e);
            let pace = paces / PACES.pow(i as u32) % PACES;
            if i < 5 && pace == 0 {
                continue;
            }
            receive(&mut scene, std::mem::take(&mut batch));
            if i < 5 && pace > 1 {
                paint(&mut scene)
            }
        }
        let rows = scene.menu_rows().into_iter();
        let rows: Vec<_> = rows.map(|row| (row.label, row.enabled)).collect();
        assert_eq!(
            rows,
            [("Copy".into(), true), ("Select All".into(), true)],
            "{paces}"
        );
        assert_eq!(selected(&scene), &TEXT[4..20], "{paces}");
    }
}
/// What an app does with presses and keys goes on as if nobody could select in a text.
#[test]
fn the_handlers_of_the_app_go_first() {
    let log = Rc::new(RefCell::new(Vec::<String>::new()));
    let say = {
        let log = log.clone();
        move |what: &str| log.borrow_mut().push(what.into())
    };
    let field = State::new(String::new());
    let mut scene = Scene::new(move |_| {
        let (point, key, text, all) = (say.clone(), say.clone(), say.clone(), say.clone());
        let line = || Paragraph::new("A line of a list.");
        let mut rows = vec![
            Paragraph::new("Press me")
                .key(1)
                .on_point(move |_, _| point("point")),
            Paragraph::new("Read me").key(2),
        ];
        rows.extend((0..30).map(|_| line()));
        let area = Scroll::new(rows)
            .key(3)
            .on_key(move |code, _, _| {
                key(&format!("key {code}"));
                code == DOWN
            })
            .on_text(move |t| text(&format!("text {t}")))
            .context_menu(|m| m.command(Command::Find));
        let field = TextEditor::new(field.binding()).key(4).autofocus(true);
        Column::new((area, field)).on_command(Command::SelectAll, |_| true, move |_| all("all"))
    });
    show(&mut scene);
    let said = |log: &RefCell<Vec<String>>| std::mem::take(&mut *log.borrow_mut()).join(", ");
    let click = |scene: &mut Scene, key, code| {
        let r = scene.tree.bounds(scene.id(key).unwrap()).unwrap();
        for down in [1, 0] {
            receive(scene, vec![event(BUTTON, code, down, (r.x + 4, r.y + 4))]);
        }
    };
    // The app has the presses here, so the area gets the focus as before.
    click(&mut scene, 1, 1);
    assert_eq!(
        (said(&log).as_str(), scene.focused()),
        ("point", scene.id(3))
    );
    click(&mut scene, 2, 1);
    assert_eq!(scene.focused(), scene.id(2));
    scene.key(DOWN, SHIFT, false);
    assert_eq!(
        scene.selection(scene.id(2).unwrap()),
        None,
        "the app took the key"
    );
    scene.key(PAGE_DOWN, 0, false);
    scene.key(A, CTRL, false);
    assert!(scene.insert_text("x"));
    assert_eq!(said(&log), "key 81, key 78, key 4, all, text x");
    // The app has a menu here, and by the mouse there was none on a text.
    click(&mut scene, 2, 2);
    assert!(scene.menu_rows().is_empty());
    scene.key(MENU, 0, false);
    assert_eq!(scene.menu_rows()[0].label, "Find");
    scene.dismiss();
    // A selection is the text's own all the same.
    scene.key(DOWN, 0, false);
    scene.key(RIGHT, SHIFT, false);
    assert_eq!(copied(&scene).as_deref(), Some("R"));
}
/// As in every window, the arrows scroll the area of a text that was clicked.
#[test]
fn keys_still_scroll_after_a_click_on_a_text() {
    let text: String = (1..=80).map(|n| format!("Order {n} is paid.\n")).collect();
    let (mut scene, _) = shown(&text);
    let place = |scene: &Scene| {
        scene
            .tree
            .local_point(scene.id(1).unwrap(), 0, 0)
            .unwrap()
            .1
    };
    drag(&mut scene, &text, 3, 3);
    let mut before = place(&scene);
    for (code, down) in [
        (DOWN, true),
        (PAGE_DOWN, true),
        (UP, false),
        (END, true),
        (HOME, false),
    ] {
        scene.key(code, 0, false);
        show(&mut scene);
        let now = place(&scene);
        assert_eq!(now.cmp(&before).is_gt(), down, "{code}");
        assert_ne!(now, before);
        before = now
    }
    assert_eq!(selected(&scene), "");
    // With nothing selected in view, Shift begins at the first line in view.
    scene.key(PAGE_DOWN, 0, false);
    show(&mut scene);
    scene.key(DOWN, SHIFT, false);
    let first = selected(&scene).to_owned();
    assert!(
        first.starts_with("Order ") && first.lines().count() == 1,
        "{first}"
    );
    assert!(!first.contains("Order 1 "))
}
#[test]
fn another_size_ends_a_drag_and_keeps_what_is_selected() {
    let (mut scene, _) = shown(TEXT);
    let (from, to) = (letter(&scene, 1, TEXT, 4), letter(&scene, 1, TEXT, 20));
    receive(&mut scene, vec![button(1, from), moved(to)]);
    show_at(&mut scene, 260);
    assert_eq!(scene.tree.marking(), None);
    receive(&mut scene, vec![moved(from), button(0, from)]);
    assert_eq!(selected(&scene), &TEXT[4..20]);
    // As when the window loses the pointer.
    receive(&mut scene, vec![button(1, to), moved(from)]);
    scene.cancel();
    receive(&mut scene, vec![moved((1, 1))]);
    assert_eq!(selected(&scene), &TEXT[4..20]);
}
/// Whether a text can be parted here. This knows only the letters of the test below.
fn parts(text: &str, at: usize) -> bool {
    let (before, behind) = text.split_at(at);
    let joined = before.ends_with('\u{200d}') && behind.starts_with(['\u{1f469}', '\u{1f52c}']);
    let alone = before.is_empty() || before.ends_with(['\n', '\r', '\u{1}', '\u{202e}']);
    let mark = behind.starts_with(['\u{301}', '\u{200d}']) && !alone;
    // Only a woman or a microscope is joined, so this can be stricter than a letter is.
    let picture = before.trim_end_matches(['\u{200d}', '\u{301}']);
    let picture = picture.ends_with(['\u{1f469}', '\u{1f52c}']);
    !(mark || joined && picture || before.ends_with('\r') && behind.starts_with('\n'))
}
/// Anything in any order. Each step is one that a person, an app or the desktop can make.
#[test]
fn whatever_happens_no_letter_is_cut() {
    let mut dice = Dice(0x5e1e_c7ed_2025);
    let pieces = [
        " word",
        "\n",
        "\r\n",
        "\r",
        "e\u{301}",
        "\u{301}",
        "\u{200d}",
        "\u{1f469}",
        "\u{1f52c}",
        "\u{1f1f3}",
        "\u{1f1f1}",
        "墨",
        "\u{202e}",
        "مرحبا ",
        "https://sumi.example/a/b ",
        "\u{1}",
    ];
    // Something was selected, held, grown under a drag, out of the window, and gone.
    let mut met = [0; 5];
    for round in 0..40 {
        let (mut scene, text) = shown(TEXT);
        let mut size = (300, 200, 1);
        let mut old = String::new();
        for _ in 0..120 {
            let point = |dice: &mut Dice| {
                let side = |dice: &mut Dice, all: usize| match dice.below(8) {
                    0 => dice.one(&[i32::MIN, -200, -1, all as i32, all as i32 + 90, i32::MAX]),
                    _ => dice.below(all) as i32,
                };
                (side(dice, 300), side(dice, 200))
            };
            let at = point(&mut dice);
            let code = dice.one(&[LEFT, RIGHT, UP, DOWN, HOME, END, PAGE_UP, PAGE_DOWN, TAB]);
            let mods = dice.one(&[0, SHIFT, SHIFT, SHIFT]);
            let held = scene.tree.marking().is_some();
            let had = !selected(&scene).is_empty();
            let mut grown = false;
            match dice.below(16) {
                0..=2 => {
                    let time_ns = 1 + dice.below(3) as u64 * 400_000_000;
                    let e = LocalInput {
                        mods,
                        time_ns,
                        ..button(1, at)
                    };
                    receive(&mut scene, vec![e]);
                }
                3..=6 => drop(receive(
                    &mut scene,
                    vec![moved(at), moved(point(&mut dice))],
                )),
                7 => drop(receive(&mut scene, vec![button(0, at)])),
                8 => drop(receive(
                    &mut scene,
                    vec![event(MOTION, SCROLL, dice.one(&[-1, 1]), at)],
                )),
                9..=11 => scene.key(code, mods, false),
                12 | 13 => {
                    let piece = dice.one(&pieces);
                    text.set((text.get().to_string() + piece).into());
                    grown = true
                }
                14 if dice.below(4) == 0 => {
                    text.set(dice.one(&["", "e", TEXT, "Two orders\u{301}"]).into())
                }
                14 => scene.key(A, dice.one(&[SUPER, CTRL]), false),
                _ => {
                    size = dice.one(&[(300, 200, 1), (120, 90, 1), (301, 300, 2), (1, 1, 1)]);
                }
            }
            if dice.below(3) > 0 {
                scene.update(size.0, size.1, size.2).unwrap();
                let (w, h) = (size.0 * u32::from(size.2), size.1 * u32::from(size.2));
                let mut pixels = vec![0; (w * h) as usize];
                let format = sumi_gfx::Format::Opaque;
                let mut c = Canvas::new(&mut pixels, w, h, w as usize, size.2, format).unwrap();
                scene.paint(&mut c, true).unwrap();
                if dice.below(3) > 0 {
                    scene.tree.picture_sent();
                    scene.tree.picture_ended(dice.below(4) > 0)
                }
            }
            let now = scene
                .tree
                .selection(scene.id(1).unwrap_or(0))
                .map(str::to_owned);
            let whole = text.get();
            if !scene.dirty.get()
                && let Some(part) = &now
            {
                let mut found = whole.match_indices(part.as_str());
                assert!(
                    found.any(|(at, _)| parts(&whole, at) && parts(&whole, at + part.len())),
                    "{round} {part:?}"
                );
            }
            let now = now.unwrap_or_default();
            met[0] += u32::from(!now.is_empty());
            met[1] += u32::from(held);
            met[2] += u32::from(held && grown && now == old && had);
            met[3] += u32::from(held && (at.0 < 0 || at.1 < 0 || at.1 >= 200) && now != old);
            met[4] += u32::from(had && now.is_empty());
            old = now
        }
    }
    assert!(met.iter().all(|&times| times > 20), "{met:?}");
}
/// Two texts one above the other, without a key, and a field.
fn two(names: State<&'static str>) -> Scene {
    let field = State::new("a field".to_owned());
    let mut scene = Scene::new(move |_| {
        Column::new((
            Paragraph::new("North Paper").label(names.get()),
            Paragraph::new("Studio Ink").label("Second").key(2),
            TextEditor::new(field.binding()).key(3),
        ))
    });
    show(&mut scene);
    scene
}
#[test]
fn a_press_ends_a_drag_that_lost_its_release() {
    let mut scene = two(State::new("First"));
    let (first, second) = (scene.tree.hit(2, 2).unwrap(), scene.id(2).unwrap());
    let there = scene.tree.bounds(second).unwrap();
    let there = (there.x + 2, there.y + 2);
    receive(
        &mut scene,
        vec![button(1, (0, 2)), moved((wide("North"), 2))],
    );
    assert_eq!(scene.selection(first), Some("North"));
    receive(&mut scene, vec![button(1, there)]);
    assert_eq!(scene.selection(first), Some("North"));
    assert_eq!(scene.tree.marking(), Some(second));
}
/// Without a key the label says which text it is.
#[test]
fn a_drag_ends_when_its_text_is_another_one() {
    let name = State::new("First");
    let mut scene = two(name.clone());
    let first = scene.tree.hit(2, 2).unwrap();
    receive(
        &mut scene,
        vec![button(1, (0, 2)), moved((wide("North"), 2))],
    );
    name.set("Other");
    show(&mut scene);
    receive(&mut scene, vec![moved((290, 2))]);
    assert_eq!(
        (scene.tree.marking(), scene.tree.hit(2, 2)),
        (None, Some(first))
    );
    assert_ne!(scene.selection(first), Some("North Paper"));
}
/// The text of the first click can be gone, and another one be in its place.
#[test]
fn a_double_click_is_in_one_text() {
    for (same, right) in [(true, Some("Studio")), (false, None)] {
        let mut scene = two(State::new("First"));
        let second = scene.id(2).unwrap();
        let place = scene.tree.bounds(second).unwrap();
        let at = (4, place.y + 2);
        let before = if same { second } else { second + 1 };
        scene.pressed_text = Some((before, at, 5));
        let e = LocalInput {
            time_ns: 6,
            ..button(1, at)
        };
        receive(&mut scene, vec![e, button(0, at)]);
        assert_eq!(scene.selection(second), right);
    }
}
/// What is selected in a field stays "this" after a click that selects nothing.
#[test]
fn a_click_on_a_text_is_not_about_it() {
    let mut scene = two(State::new("First"));
    scene.focus(scene.id(3).unwrap()).unwrap();
    scene.key(A, CTRL, false);
    receive(&mut scene, vec![button(1, (2, 2)), button(0, (2, 2))]);
    assert_eq!(scene.focused(), scene.tree.hit(2, 2));
    assert!(matches!(subject(&mut scene), Subject::Text { text, .. } if text == "a field"));
}
/// An app that prepares a menu itself has none here if it gives none, as before.
#[test]
fn an_app_that_takes_the_second_button_gets_no_menu() {
    let mut scene = Scene::new(|_| Paragraph::new(TEXT).key(1).on_context_point(|_, _| {}));
    show(&mut scene);
    for down in [1, 0] {
        receive(&mut scene, vec![event(BUTTON, 2, down, (4, 4))]);
    }
    assert!(scene.menu_rows().is_empty());
}
/// A text can fill the window. That nothing was copied has to be said all the same.
#[test]
fn the_strip_goes_over_a_text_with_the_focus() {
    let text = "Order 1042 is not paid. ".repeat(3_000);
    let mut scene = Scene::new(move |_| Scroll::new(Paragraph::new(&*text).key(1)));
    show(&mut scene);
    scene.focus(scene.id(1).unwrap()).unwrap();
    scene.copy_lost(u64::MAX);
    assert!(scene.lay_strip().is_some());
}
/// "Delete all" had the focus long ago. Return must not press it when the text goes.
#[test]
fn return_presses_nothing_from_before_the_last_thing() {
    type Way = fn(&mut Scene, (i32, i32));
    let ways: [(&str, Way); 4] = [
        ("a click", |scene, at| {
            receive(scene, vec![button(1, at), button(0, at)]);
        }),
        ("the second button", |scene, at| {
            let menu = [1, 0].map(|down| event(BUTTON, 2, down, at));
            receive(scene, menu.to_vec());
            scene.key(ESCAPE, 0, false);
        }),
        ("the app", |scene, _| {
            scene.focus(scene.id(1).unwrap()).unwrap()
        }),
        ("Tab", |scene, _| scene.key(TAB, 0, false)),
    ];
    for (way, to_text) in ways {
        let (there, deleted) = (State::new(true), Rc::new(Cell::new(0)));
        let (shown, count) = (there.clone(), deleted.clone());
        let field = State::new(String::new());
        let mut scene = Scene::new(move |_| {
            let count = count.clone();
            let mut all = vec![
                Button::new("Delete all", move || count.set(count.get() + 1)).key(4),
                TextEditor::new(field.binding()).key(3),
            ];
            // So long that Tab stops at it.
            if shown.get() {
                all.push(Paragraph::new("Order 1042\n".repeat(40)).key(1))
            }
            Column::new(all)
        });
        show(&mut scene);
        let at = scene.tree.bounds(scene.id(1).unwrap()).unwrap();
        let at = (at.x + 2, at.y + 2);
        scene.focus(scene.id(4).unwrap()).unwrap();
        receive(&mut scene, vec![button(1, at), button(0, at)]);
        scene.focus(scene.id(3).unwrap()).unwrap();
        show(&mut scene);
        to_text(&mut scene, at);
        assert_eq!(scene.focused_key(), Some(1), "{way}");
        there.set(false);
        show(&mut scene);
        scene.key(RETURN, 0, false);
        assert_eq!(deleted.get(), 0, "{way}");
        assert_eq!(scene.focused_key(), Some(3), "{way}");
    }
}
/// The area around a long text loses its bar with the text, so nothing in it takes the keys.
#[test]
fn the_field_has_the_keys_again_when_a_long_text_goes() {
    let long = "Order 1042 is not paid.\n".repeat(40);
    for goes in ["the letters", "the text", "the area"] {
        // The area can have more than the text, and show all of it only in a higher window.
        for (rows, high, expected) in [(0, 200, 3), (30, 200, 2), (30, 900, 3)] {
            let expected = if goes == "the area" { 3 } else { expected };
            let (text, area) = (State::new(Some(Rc::<str>::from(&*long))), State::new(true));
            let there = area.clone();
            let (shown, typed) = (text.clone(), State::new(String::new()));
            let written = typed.clone();
            let mut scene = Scene::new(move |_| {
                let mut all: Vec<_> = (0..rows).map(|n| Text::new(format!("Line {n}"))).collect();
                if let Some(text) = shown.get() {
                    all.insert(0, Paragraph::new(text).key(1))
                }
                let mut window = vec![TextEditor::new(written.binding()).key(3)];
                if there.get() {
                    window.insert(0, Scroll::new(Column::new(all).grow(0)).key(2).grow(1))
                }
                Column::new(window)
            });
            show(&mut scene);
            scene.focus(scene.id(3).unwrap()).unwrap();
            receive(&mut scene, vec![button(1, (20, 20)), button(0, (20, 20))]);
            assert_eq!(scene.focused_key(), Some(1));
            match goes {
                "the letters" => text.set(Some("".into())),
                "the text" => text.set(None),
                _ => area.set(false),
            }
            show(&mut scene);
            let what = format!("{goes} {rows} {high}");
            // The other size comes in a picture of its own, for which the app makes no new window.
            show_at(&mut scene, high);
            assert_eq!(scene.focused_key(), Some(expected), "{what}");
            // From the area a letter goes there too.
            scene.commit_text("a");
            assert_eq!(typed.get(), "a", "{what}");
            assert_eq!(scene.focused_key(), Some(3), "{what}");
        }
    }
}
/// A dialog takes the focus from the text. Behind it the text can go.
#[test]
fn a_dialog_gives_the_keys_back_to_the_field_if_the_text_is_gone() {
    // Whether the text goes behind the dialog, after it, or not at all.
    for (goes, expected) in [("behind", 3), ("after", 3), ("never", 1)] {
        let (there, asks) = (State::new(true), State::new(false));
        let (shown, open) = (there.clone(), asks.clone());
        let field = State::new(String::new());
        let mut scene = Scene::new(move |_| {
            let mut all = vec![TextEditor::new(field.binding()).key(3)];
            if shown.get() {
                all.push(Paragraph::new(TEXT).key(1))
            }
            if open.get() {
                all.push(Dialog::new(Button::new("OK", || {}).key(5)).key(6))
            }
            Column::new(all)
        });
        show(&mut scene);
        scene.focus(scene.id(3).unwrap()).unwrap();
        let at = scene.tree.bounds(scene.id(1).unwrap()).unwrap();
        receive(&mut scene, vec![button(1, (at.x + 2, at.y + 2))]);
        receive(&mut scene, vec![button(0, (at.x + 2, at.y + 2))]);
        assert_eq!(scene.focused_key(), Some(1));
        asks.set(true);
        show(&mut scene);
        assert_eq!(scene.focused_key(), Some(5), "{goes}");
        there.set(goes != "behind");
        show(&mut scene);
        assert_eq!(scene.focused_key(), Some(5), "{goes}");
        asks.set(false);
        show(&mut scene);
        there.set(goes == "never");
        show(&mut scene);
        assert_eq!(scene.focused_key(), Some(expected), "{goes}");
    }
}
/// The field that has the keys again is also the last one with a selection.
#[test]
fn this_is_what_the_field_has_when_a_selected_text_goes() {
    let long = "Order 1042 is not paid.\n".repeat(40);
    let (mut scene, text) = shown(&long);
    scene.focus(scene.id(3).unwrap()).unwrap();
    scene.key(A, CTRL, false);
    drag(&mut scene, &long, 0, 5);
    assert!(matches!(subject(&mut scene), Subject::Text { text, .. } if text == "Order"));
    text.set("".into());
    show(&mut scene);
    assert_eq!(scene.focused_key(), Some(3));
    assert!(matches!(subject(&mut scene), Subject::Text { text, .. } if text == "a field"));
}
/// Code and an item of a list, as an answer has them.
fn rich() -> Rich {
    let text = "Run ls -l now:\nto see all files\n  and how large\n\tthey are\n";
    let part = |words: &str, style| {
        let start = text.find(words).unwrap();
        (start..start + words.len(), style)
    };
    let spans = [
        part("ls -l", Style::Code),
        part("to see all files", Style::Item),
        part("and how large", Style::Item),
        part("\tthey are", Style::Block),
    ];
    Rich {
        text: text.into(),
        spans: spans.into(),
    }
}
/// The signs of the list are no letters of the text. Neither a copy nor a reader gets them.
#[test]
fn a_rich_text_is_copied_and_told_as_a_plain_one() {
    for large in [false, true] {
        let text = rich();
        let given = text.clone();
        let mut scene = Scene::new(move |_| {
            let text = Paragraph::rich(given.clone()).label("Answer").key(1);
            Scroll::new(if large { text.large() } else { text })
        });
        show(&mut scene);
        let drawn = scene.tree.drawn();
        assert_eq!(drawn.iter().filter(|text| *text == "- ").count(), 2);
        let id = scene.id(1).unwrap();
        let r = scene.tree.bounds(id).unwrap();
        let end = (r.x + r.w as i32 - 1, r.y + r.h as i32 - 1);
        // By the pointer alone, from the first letter to the last.
        for e in [button(1, (r.x, r.y)), moved(end), button(0, end)] {
            receive(&mut scene, vec![e]);
            show(&mut scene)
        }
        assert_eq!(copied(&scene).as_deref(), Some(text.text.trim_end()));
        // And by the keys alone.
        scene.key(LEFT, 0, false);
        scene.key(A, SUPER, false);
        assert_eq!(copied(&scene).as_deref(), Some(&*text.text));
        let window = Surface {
            session: 1,
            generation: 1,
            window: 1,
        };
        let described = scene.describe(window).unwrap();
        let told = |n: &&semantics::Node| n.label == "Answer";
        let n = described.nodes.iter().find(told).unwrap();
        assert_eq!(n.value.as_deref(), Some(&*text.text));
        // It is higher in larger letters, and only `large` makes it so.
        let line = r.h / 4;
        assert_eq!(line, if large { 28 } else { line.min(20) });
    }
}
