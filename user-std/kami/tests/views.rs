use kami::{Environment, prelude::*};
use std::{cell::RefCell, rc::Rc};

#[test]
fn keyed_updates_preserve_the_editor_and_coalesce_changes() -> kami::Result<()> {
    let flipped = State::new(false);
    let name = State::new(String::from("Notes"));
    let show = flipped.clone();
    let value = name.clone();
    let mut scene = Scene::new(move |_| {
        let editor = TextEditor::new(value.binding()).key(21);
        let title = Text::new(value.get()).key(22);
        if show.get() {
            Column::new((title, editor))
        } else {
            Column::new((editor, title))
        }
    });
    assert!(scene.update(360, 200, 1)?);
    let id = scene.id(21).unwrap();
    scene.focus(id)?;
    scene.edit(Edit::SelectAll)?;
    scene.edit(Edit::Insert("Changed"))?;
    assert_eq!(name.get(), "Changed");
    scene.edit(Edit::SelectAll)?;
    flipped.set(true);
    assert!(scene.update(360, 200, 1)?);
    assert_eq!(scene.id(21), Some(id));
    assert_eq!(scene.focused(), Some(id));
    assert_eq!(scene.selection(id), Some("Changed"));
    assert!(!scene.update(360, 200, 1)?);
    Ok(())
}
#[test]
fn semantic_roles_clipped_paint_and_worker_lifetime() -> kami::Result<()> {
    use kami::{Canvas, Color, Rect, semantics::*};
    let draws = State::new(0);
    let n = draws.clone();
    let mut s = Scene::new(move |_| {
        let n = n.clone();
        Column::new((
            Text::new("Title"),
            Drawing::new("Chart", move |_, canvas| {
                n.set(n.get() + 1);
                canvas.fill(Rect::new(0, 0, 300, 200), Color::rgba(19, 39, 69, 255))
            }),
        ))
    });
    s.update(300, 200, 1)?;
    let mut pubsub = Publisher::new(Surface {
        session: 1,
        generation: 2,
        window: 3,
    });
    let snapshot = pubsub.publish(s.tree()).unwrap();
    assert!(
        snapshot
            .nodes
            .iter()
            .any(|n| n.role == Role::Canvas && n.label == "Chart")
    );
    assert!(snapshot.nodes.iter().any(|n| n.role == Role::Text));
    let mut pixels = vec![0; 60000];
    let mut canvas = Canvas::new(&mut pixels, 300, 200, 300, 1, sumi_gfx::Format::Opaque).unwrap();
    s.paint(&mut canvas, true)?;
    assert_eq!(draws.get(), 1);
    assert_ne!(pixels[0], pixels[150 * 300 + 100]);
    assert!(!s.update(300, 200, 1)?);
    let stale = s.work();
    s.change_document();
    assert!(!s.complete(stale, || panic!()));
    let ticket = s.work();
    let worker = std::thread::spawn(move || ticket);
    s.close();
    assert!(!s.complete(worker.join().unwrap(), || panic!()));
    Ok(())
}
#[test]
fn rebinding_same_key_drops_focus_and_old_subscription() -> kami::Result<()> {
    let a = State::new("A".to_owned());
    let b = State::new("B".to_owned());
    let choice = State::new(false);
    let (flip, first) = (choice.clone(), a.clone());
    let mut s = Scene::new(move |_| {
        TextEditor::new(if flip.get() {
            b.binding()
        } else {
            first.binding()
        })
        .key(9)
    });
    s.update(200, 100, 1)?;
    let id = s.id(9).unwrap();
    s.focus(id)?;
    choice.set(true);
    s.update(200, 100, 1)?;
    assert_ne!(s.id(9), Some(id));
    assert_eq!(s.focused(), None);
    a.set("detached".into());
    assert!(!s.update(200, 100, 1)?);
    Ok(())
}

#[test]
fn interactive_drawing_takes_focus_and_receives_local_input_outside_menus() -> kami::Result<()> {
    use sumi_proto::screen::mods;
    let points = State::new(vec![]);
    let keys = State::new(vec![]);
    let text = State::new(String::new());
    let (p, k, t) = (points.clone(), keys.clone(), text.clone());
    let mut scene = Scene::new(move |_| {
        let (p, k, t) = (p.clone(), k.clone(), t.clone());
        Column::new((
            Text::new(t.get()),
            Drawing::new("Passive", |_, _| {}).key(1),
            Drawing::new("Editor", |_, _| {})
                .key(2)
                .context_menu(|m| m.command(Command::Save))
                .on_point(move |x, y| {
                    let mut all = p.get();
                    all.push((x, y));
                    p.set(all)
                })
                .on_key(move |code, mods, repeat| {
                    let mut all = k.get();
                    all.push((code, mods, repeat));
                    k.set(all);
                    code != 0x2b
                })
                .on_text(move |s| t.set(t.get() + s)),
            Button::new("Other", || {}).key(3),
        ))
        .padding(8)
    });
    scene.update(500, 350, 1)?;
    let id = scene.id(2).unwrap();
    assert_eq!(scene.focused(), Some(id));
    assert!(scene.focus(scene.id(1).unwrap()).is_err());
    scene.commit_text("ßあ");
    scene.update(500, 350, 1)?;
    assert_eq!(scene.focused(), Some(id));
    scene.key(4, mods::CTRL, true);
    assert_eq!(keys.get(), vec![(4, mods::CTRL, true)]);
    scene.key(0x2b, 0, false);
    assert_eq!(scene.focused(), scene.id(3));
    scene.commit_text("ignored");
    let r = scene.tree().bounds(id).unwrap();
    for down in [true, false] {
        scene.pointer(r.x + 5, r.y + 4, false, down)?;
    }
    assert_eq!(points.get(), vec![(5, 4)]);
    assert_eq!(scene.focused(), Some(id));
    assert!(scene.keyboard_menu());
    scene.key(0x51, 0, false);
    scene.commit_text("blocked");
    scene.key(0x29, 0, false);
    assert_eq!(keys.get().len(), 2);
    assert_eq!(text.get(), "ßあ");
    scene.close();
    scene.commit_text("closed");
    assert_eq!(text.get(), "ßあ");
    Ok(())
}

#[test]
fn autofocus_restores_the_editor_without_stealing_focus_during_updates() -> kami::Result<()> {
    let shown = State::new(true);
    let query = State::new(String::new());
    let (active, field) = (shown.clone(), query.clone());
    let mut scene = Scene::new(move |_| {
        let mut controls = vec![
            Drawing::new("Editor", |_, _| {})
                .on_key(|_, _, _| true)
                .autofocus(true)
                .key(10),
        ];
        if active.get() {
            controls.push(TextEditor::new(field.binding()).key(11));
        }
        Column::new(controls)
    });
    scene.update(400, 200, 1)?;
    scene.focus(scene.id(11).unwrap())?;
    query.set("find".to_owned());
    scene.update(400, 200, 1)?;
    assert_eq!(scene.focused(), scene.id(11));
    shown.set(false);
    scene.update(400, 200, 1)?;
    assert_eq!(scene.focused(), scene.id(10));
    Ok(())
}

/// An area with less than fits takes no focus, so it loses it when the window grows.
#[test]
fn what_is_typed_has_a_place_to_go_when_an_area_stops_scrolling() -> kami::Result<()> {
    let typed = State::new(String::new());
    let text = typed.clone();
    let mut scene = Scene::new(move |_| {
        let lines: Vec<_> = (0..10).map(|n| Text::new(format!("Line {n}"))).collect();
        Column::new((
            Scroll::new(Column::new(lines).grow(0)).key(1),
            TextEditor::new(text.binding()).key(2).autofocus(true),
        ))
    });
    scene.update(300, 100, 1)?;
    scene.focus(scene.id(1).unwrap())?;
    scene.key(kami::keys::DOWN, 0, false);
    assert_eq!(scene.focused(), scene.id(1));
    assert_eq!(typed.get(), "");
    // Nothing but the size is new, so the app makes no new window.
    scene.update(300, 600, 1)?;
    assert_eq!(scene.focused(), scene.id(2));
    scene.commit_text("b");
    assert_eq!(typed.get(), "b");
    // The person has left the field, so it does not take the focus back.
    scene.update(300, 100, 1)?;
    scene.focus(scene.id(1).unwrap())?;
    scene.update(300, 110, 1)?;
    assert_eq!(scene.focused(), scene.id(1));
    Ok(())
}
#[test]
fn a_key_in_the_window_is_the_same_element_in_another_row() -> kami::Result<()> {
    let (narrow, text, count) = (
        State::new(false),
        State::new(String::from("Notes")),
        State::new(0),
    );
    let (rows, field, clicks) = (narrow.clone(), text.clone(), count.clone());
    let other = State::new(String::new());
    let mut scene = Scene::new(move |_| {
        let clicks = clicks.clone();
        let editor = TextEditor::new(field.binding()).key_in_window(1);
        let button = Button::new("Read", move || clicks.set(clicks.get() + 1)).key_in_window(2);
        // A key of the usual kind is another one, also with the same number.
        let first = TextEditor::new(other.binding()).key(2);
        if rows.get() {
            let (editor, button) = (Row::new(editor), Row::new(button));
            Column::new((first.autofocus(true), editor.key(10), button.key(11)))
        } else {
            Column::new((first.autofocus(true), Row::new((editor, button)).key(12)))
        }
    });
    scene.update(300, 200, 1)?;
    let field = scene.id(1).unwrap();
    scene.focus(field)?;
    scene.edit(Edit::SelectAll)?;
    for now in [true, false, true] {
        narrow.set(now);
        scene.update(300, 200, 1)?;
        assert_eq!((scene.id(1), scene.focused()), (Some(field), Some(field)));
        assert_eq!(scene.selection(field), Some("Notes"));
    }
    // And Return is for the button that has the focus.
    scene.key(kami::keys::TAB, 0, false);
    narrow.set(false);
    scene.key(kami::keys::RETURN, 0, false);
    assert_eq!(count.get(), 1);
    Ok(())
}
/// Else Return would be for something that nobody sees.
#[test]
fn what_has_the_focus_stays_in_view_in_another_size() -> kami::Result<()> {
    let again = State::new(0);
    let made = again.clone();
    let mut scene = Scene::new(move |_| {
        made.get();
        let lines: Vec<_> = (0..20).map(|n| Text::new(format!("Line {n}"))).collect();
        let button = Button::new("Read", || {}).key(2);
        Scroll::new((Column::new(lines).grow(0), button)).key(1)
    });
    let seen = |scene: &Scene| scene.tree().bounds(scene.id(2).unwrap()).unwrap().h > 0;
    scene.update(300, 900, 1)?;
    scene.focus(scene.id(2).unwrap())?;
    for (high, new) in [(200, false), (100, true)] {
        if new {
            again.set(1);
        }
        scene.update(300, high, 1)?;
        assert!(seen(&scene), "{high}");
    }
    // The person has scrolled away from it.
    scene.wheel(20, 20, -40)?;
    scene.update(300, 100, 1)?;
    assert!(!seen(&scene));
    scene.update(300, 120, 1)?;
    assert!(!seen(&scene));
    Ok(())
}
/// The same if only the letters are larger, or if it gets into an area.
#[test]
fn what_has_the_focus_stays_in_view_at_another_place() -> kami::Result<()> {
    let inside = State::new(false);
    let moved = inside.clone();
    let mut scene = Scene::new(move |_| {
        let lines = || {
            (0..8)
                .map(|n| Text::new(format!("Line {n}")))
                .collect::<Vec<_>>()
        };
        let button = Button::new("Read", || {}).key_in_window(2);
        if moved.get() {
            Scroll::new((Column::new(lines()).grow(0), button)).key(1)
        } else {
            let area = Scroll::new(Column::new(lines()).grow(0)).key(3);
            Column::new((area, button)).key(4)
        }
    });
    let seen = |scene: &Scene| scene.tree().bounds(scene.id(2).unwrap()).unwrap().h > 0;
    scene.update(300, 100, 1)?;
    scene.focus(scene.id(2).unwrap())?;
    inside.set(true);
    scene.update(300, 100, 1)?;
    assert!(seen(&scene) && scene.focused() == scene.id(2));
    // All has room, and then the letters are larger.
    scene.update(300, 200, 1)?;
    scene.environment(Rc::new(letters(40)));
    scene.update(300, 200, 1)?;
    assert!(seen(&scene));
    Ok(())
}
fn letters(size: u8) -> Environment {
    let env = Rc::<RefCell<Option<Environment>>>::default();
    let its = env.clone();
    let mut any = Scene::new(move |env| {
        its.replace(Some(env.clone()));
        Text::new("")
    });
    any.update(100, 100, 1).unwrap();
    let mut env = env.take().unwrap();
    env.theme.ui_size = size;
    env
}
/// What has the focus in the next two tests, by its number.
const ALL: [&str; 3] = ["a button", "a list with a chosen row", "a list"];
/// The view of an area is `high`, and this is in it below a few lines and above many.
fn in_an_area(what: usize, high: u32, end: bool) -> kami::Result<(Scene, State<u64>)> {
    let more = State::new(if end { 1 } else { 40 });
    let (lines, row) = (more.clone(), State::new(vec![]));
    let mut scene = Scene::new(move |_| {
        let above: Vec<_> = (0..3).map(|n| Text::new(format!("Line {n}"))).collect();
        let below = (0..lines.get()).map(|n| Text::new(format!("Line {n}")));
        let its = match what {
            0 => Button::new("Read", || {}),
            _ => FileTree::new(
                (1..=60).map(|n| (n, format!("Row {n}"))).collect(),
                row.binding(),
            ),
        };
        Scroll::new((
            Column::new(above).grow(0),
            its.key(2),
            Column::new(below.collect::<Vec<_>>()).grow(0),
            Text::new("The end").key(3),
        ))
        .follow_end(end)
        .key(1)
    });
    scene.update(300, high, 1)?;
    scene.focus(scene.id(2).unwrap())?;
    if what == 1 {
        scene.key(kami::keys::DOWN, 0, false);
    }
    scene.update(300, high, 1)?;
    Ok((scene, more))
}
/// How far down the element is in the window, also if that is out of view, and how much of it is in
/// view.
fn place(scene: &Scene, key: kami::Id) -> (i32, u32) {
    let id = scene.id(key).unwrap();
    let (_, y) = scene.tree().local_point(id, 0, 0).unwrap();
    (-y, scene.tree().bounds(id).unwrap().h)
}
/// The person has scrolled up, so of what has the focus all, some or nothing is in view. The window
/// gets a little lower.
#[test]
fn a_new_size_only_moves_what_the_person_had_in_view() -> kami::Result<()> {
    // Where it is while the area is at its start, and how high the part is that has to be seen.
    let (top, button) = place(&in_an_area(0, 400, false)?.0, 2);
    for (what, name) in ALL.iter().enumerate() {
        // A row is as high as a button.
        let part = [button, button, u32::MAX][what];
        let (mut stayed, mut moved) = (0, 0);
        for high in 40..140 {
            for (rebuilds, pictures) in [(false, true), (true, true), (false, false)] {
                let (mut scene, more) = in_an_area(what, high, false)?;
                scene.wheel(20, 20, -200)?;
                let what = format!("{name}, {high}, {rebuilds}, {pictures}");
                if pictures {
                    scene.update(300, high, 1)?;
                }
                if rebuilds {
                    more.set(41);
                }
                scene.update(300, high - 1, 1)?;
                let (y, _) = place(&scene, 2);
                if (top as u32).saturating_add(part) <= high {
                    moved += usize::from(y != top);
                    assert!(
                        y == top || y + part as i32 == high as i32 - 1,
                        "{what}: {y}"
                    );
                } else {
                    stayed += 1;
                    assert_eq!(y, top, "{what}");
                }
            }
        }
        assert!(
            stayed > 60 && (*name == "a list" || moved == 3),
            "{name}: {stayed} {moved}"
        );
    }
    Ok(())
}
/// The same for the letters. And a list that fills the view stays as it is.
#[test]
fn new_letters_only_move_what_the_person_had_in_view() -> kami::Result<()> {
    for (what, name) in ALL.iter().enumerate() {
        for when in ["a picture before", "before", "after"] {
            let (mut scene, _) = in_an_area(what, 60, false)?;
            if when != "after" {
                scene.wheel(20, 20, -200)?;
            }
            if when == "a picture before" {
                scene.update(300, 60, 1)?;
            }
            scene.environment(Rc::new(letters(14)));
            if when == "after" {
                scene.wheel(20, 20, -200)?;
            }
            scene.update(300, 60, 1)?;
            let at = place(&scene, 2);
            assert!(at.0 > 55, "{name}, {when}: {at:?}");
        }
    }
    // A little, so it is still in view with the letters that the person saw.
    let (mut scene, _) = in_an_area(0, 60, false)?;
    let button = place(&scene, 2);
    assert_eq!(button.0 + button.1 as i32, 60);
    scene.wheel(20, 20, 1)?;
    scene.environment(Rc::new(letters(20)));
    scene.update(300, 60, 1)?;
    let at = place(&scene, 2);
    assert!(at.1 > button.1 && at.0 + at.1 as i32 == 60, "{at:?}");
    let (mut scene, _) = in_an_area(2, 60, false)?;
    scene.wheel(20, 20, 20)?;
    scene.update(300, 60, 1)?;
    let before = place(&scene, 2);
    assert!(before.0 <= 0 && before.1 == 60, "{before:?}");
    scene.update(300, 50, 1)?;
    assert_eq!(place(&scene, 2).0, before.0);
    // The lines above it get higher, and it still fills the view.
    scene.environment(Rc::new(letters(20)));
    scene.update(300, 50, 1)?;
    let after = place(&scene, 2);
    assert!(after.0 <= 0 && after.1 == 50, "{after:?}");
    Ok(())
}
/// The person reads along, and what has the focus is above. New lines are what they wait for.
#[test]
fn an_area_that_follows_its_end_stays_there_in_another_size() -> kami::Result<()> {
    for high in 60..130 {
        for env in [None, Some(letters(15))] {
            let (mut scene, more) = in_an_area(0, high, true)?;
            scene.wheel(20, 20, 200)?;
            scene.update(300, high, 1)?;
            match env {
                Some(env) => scene.environment(Rc::new(env)),
                None => drop(scene.update(300, high - 1, 1)?),
            }
            for lines in 2..5 {
                scene.update(300, high - 1, 1)?;
                let (y, seen) = place(&scene, 3);
                assert!(
                    seen > 10 && y + seen as i32 == high as i32 - 1,
                    "{high}: {y}, {seen}"
                );
                more.set(lines);
            }
        }
    }
    Ok(())
}
/// The person has left the end of an area that follows it, or is at the end of one that does not.
#[test]
fn other_areas_keep_what_has_the_focus_in_view() -> kami::Result<()> {
    let (top, button) = place(&in_an_area(0, 400, false)?.0, 2);
    let high = top as u32 + button;
    let (mut scene, _) = in_an_area(0, high, true)?;
    scene.wheel(20, 20, -200)?;
    scene.update(300, high, 1)?;
    assert_eq!(place(&scene, 2), (top, button));
    scene.update(300, high - 9, 1)?;
    assert_eq!(place(&scene, 2), (top - 9, button));

    let (mut scene, more) = in_an_area(0, 90, false)?;
    more.set(1);
    scene.update(300, 90, 1)?;
    scene.wheel(20, 20, 200)?;
    scene.update(300, 90, 1)?;
    let (y, seen) = place(&scene, 3);
    assert_eq!((y + seen as i32, place(&scene, 2).1), (90, button));
    scene.update(300, 40, 1)?;
    assert_eq!(place(&scene, 2), (40 - button as i32, button));

    // It is at its end before and after, as lines from above are below now.
    let below = State::new(1);
    let count = below.clone();
    let mut scene = Scene::new(move |_| {
        let line = |n| Text::new(format!("Line {n}"));
        let lines = |all: std::ops::Range<u64>| Column::new(all.map(line).collect::<Vec<_>>());
        let n = count.get();
        Scroll::new((
            lines(0..20 - n).grow(0),
            Button::new("Read", || {}).key(2),
            lines(0..n).grow(0),
        ))
    });
    scene.update(300, 90, 1)?;
    scene.focus(scene.id(2).unwrap())?;
    scene.wheel(20, 20, 200)?;
    scene.update(300, 90, 1)?;
    assert_eq!(place(&scene, 2).1, button);
    below.set(15);
    scene.update(299, 90, 1)?;
    assert_eq!(place(&scene, 2), (0, button));
    Ok(())
}
#[test]
fn a_key_in_the_window_is_there_once() {
    let mut scene = Scene::new(|_| {
        let row = |_| Row::new(Text::new("a").key_in_window(1));
        Column::new([row(0), row(1)].into_iter().collect::<Vec<_>>())
    });
    assert!(scene.update(300, 200, 1).is_err());
}
/// A field that wants the focus counts how often that came by itself. Beside it are an area, two
/// buttons, and a dialog.
struct Unasked {
    scene: Scene,
    count: State<u32>,
    /// How the last one came.
    how: State<Option<kami::Unasked>>,
    stop: State<bool>,
    dialog: State<bool>,
    version: State<u64>,
}
const SEND: u64 = 1;
const STOP: u64 = 2;
const AREA: u64 = 3;
const LAST: u64 = 4;
impl Unasked {
    fn new(versions: bool) -> Self {
        let (count, version) = (State::new(0), State::new(1));
        let how = State::new(None);
        let came = how.clone();
        let (stop, dialog) = (State::new(true), State::new(false));
        let (n, runs, open, now) = (count.clone(), stop.clone(), dialog.clone(), version.clone());
        let (text, last) = (State::new(String::new()), State::new(false));
        let scene = Scene::new(move |_| {
            let (n, came) = (n.clone(), came.clone());
            let field = TextEditor::new(text.binding()).key(SEND).autofocus(true);
            let mut field = field.on_unasked_focus(move |how| {
                n.update(|n| *n += 1);
                came.set(Some(how))
            });
            if versions {
                field = field.only_as_shown(now.get());
            }
            let lines: Vec<_> = (0..9).map(|n| Text::new(format!("Line {n}"))).collect();
            let mut all = vec![field, Scroll::new(Column::new(lines).grow(0)).key(AREA)];
            if runs.get() {
                let runs = runs.clone();
                all.push(Button::new("Stop", move || runs.set(false)).key(STOP));
                // It changes something, and nothing goes away by that.
                let name = if last.get() { "Last, clicked" } else { "Last" };
                let clicked = last.clone();
                all.push(Button::new(name, move || clicked.set(true)).key(LAST));
            }
            if open.get() {
                all.push(Dialog::new(Button::new("OK", || {})).key(9));
            }
            Column::new(all)
        });
        let mut its = Unasked {
            scene,
            count,
            how,
            stop,
            dialog,
            version,
        };
        its.show(150);
        its.count.set(0);
        its.show(150);
        its
    }
    /// The next picture.
    fn show(&mut self, high: u32) {
        let mut pixels = vec![0; 300 * high as usize];
        let format = kami::Format::Opaque;
        let mut c = kami::Canvas::new(&mut pixels, 300, high, 300, 1, format).unwrap();
        self.scene.update(300, high, 1).unwrap();
        self.scene.paint(&mut c, true).unwrap();
    }
    fn focus(&mut self, key: u64) {
        self.scene.focus(self.scene.id(key).unwrap()).unwrap()
    }
    fn count(&self) -> u32 {
        assert_eq!(self.scene.focused(), self.scene.id(SEND));
        self.count.get()
    }
}
#[test]
fn an_element_hears_of_a_focus_that_the_person_did_not_give_it() {
    use kami::keys::{ESCAPE, MENU, RETURN, SHIFT, TAB};
    type Way = fn(&mut Unasked);
    let ways: [(&str, Way, u32); 11] = [
        (
            "a button takes itself away",
            |s| {
                s.focus(STOP);
                s.scene.key(RETURN, 0, false);
            },
            1,
        ),
        (
            "the app takes a button away",
            |s| {
                s.focus(STOP);
                s.stop.set(false);
            },
            1,
        ),
        (
            "an area shows all it has",
            |s| {
                s.focus(AREA);
                s.show(600);
            },
            1,
        ),
        (
            "a dialog closes",
            |s| {
                s.dialog.set(true);
                s.show(150);
                s.dialog.set(false);
            },
            1,
        ),
        (
            "the window closes a menu",
            |s| {
                s.scene.key(MENU, 0, false);
                s.stop.set(false);
            },
            1,
        ),
        (
            "another size closes a menu",
            |s| {
                s.scene.key(MENU, 0, false);
                s.show(140);
            },
            1,
        ),
        (
            "the desktop takes the keys while a menu is open",
            |s| {
                s.scene.key(MENU, 0, false);
                s.scene.cancel();
                // Without a menu nothing changes.
                s.scene.cancel();
            },
            1,
        ),
        (
            "a letter for a menu of an old window",
            |s| {
                s.scene.key(MENU, 0, false);
                s.stop.set(false);
                assert!(s.scene.menu_key(kami::MenuKey::Type('c')).is_err());
            },
            1,
        ),
        (
            "the person closes a menu",
            |s| {
                s.scene.key(MENU, 0, false);
                s.scene.key(ESCAPE, 0, false);
            },
            0,
        ),
        (
            "Tab",
            |s| {
                s.focus(LAST);
                s.scene.key(TAB, 0, false);
            },
            0,
        ),
        (
            "a click, and the window changes",
            |s| {
                s.focus(LAST);
                let r = s.scene.tree().bounds(s.scene.id(SEND).unwrap()).unwrap();
                for down in [true, false] {
                    s.scene.pointer(r.x + 5, r.y + 5, false, down).unwrap();
                }
                s.stop.set(false);
            },
            0,
        ),
    ];
    for (what, way, count) in ways {
        for versions in [false, true] {
            let mut its = Unasked::new(versions);
            way(&mut its);
            // Before the next key, and only once.
            its.scene.key(SHIFT, 0, false);
            assert_eq!(its.count(), count, "{what}");
            its.show(600);
            its.show(600);
            assert_eq!(its.count(), count, "{what}");
        }
    }
}
/// The person sees the last button, and Tab goes on from there. But the field has changed, and the
/// picture does not show that yet.
#[test]
fn a_tab_to_what_nobody_has_seen_yet_is_unasked() {
    for (versions, picture, count) in [(true, false, 1), (true, true, 0), (false, false, 0)] {
        let mut its = Unasked::new(versions);
        its.focus(LAST);
        its.version.set(2);
        if picture {
            its.show(150)
        }
        its.scene.key(kami::keys::TAB, 0, false);
        assert_eq!(its.count(), count, "{versions} {picture}");
    }
}
/// The same for a click. A person who clicks the field by a picture that shows it as it is means it.
#[test]
fn a_click_on_what_nobody_has_seen_yet_is_unasked() {
    for (before, count) in [(LAST, 1), (SEND, 1)] {
        for (versions, picture) in [(true, false), (true, true), (false, false)] {
            let mut its = Unasked::new(versions);
            its.focus(before);
            its.version.set(2);
            if picture {
                its.show(150)
            }
            its.scene.update(300, 150, 1).unwrap();
            let r = its.scene.tree().bounds(its.scene.id(SEND).unwrap());
            let (x, y) = r.map(|r| (r.x + 5, r.y + 5)).unwrap();
            for down in [true, false] {
                its.scene.pointer(x, y, false, down).unwrap();
            }
            let count = if versions && !picture { count } else { 0 };
            assert_eq!(its.count(), count, "{before} {versions} {picture}");
        }
    }
}
/// The app hears what had the keys, and whether it went by a click on itself. Such a click tells
/// nothing about what goes away later.
#[test]
fn a_click_is_for_what_goes_by_it_and_for_nothing_later() {
    use kami::keys::{MENU, RETURN, SHIFT, TAB};
    type Way = fn(&mut Unasked);
    let press = |s: &mut Unasked, key| {
        let r = s.scene.tree().bounds(s.scene.id(key).unwrap()).unwrap();
        for down in [true, false] {
            s.scene.pointer(r.x + 5, r.y + 5, false, down).unwrap();
        }
    };
    let by_click: Way = |_| ();
    let ways: [(&str, bool, Way, (u64, bool)); 7] = [
        ("a click on Stop", true, by_click, (STOP, true)),
        (
            "Return on Stop",
            false,
            |s| {
                s.focus(STOP);
                s.scene.key(RETURN, 0, false)
            },
            (STOP, false),
        ),
        (
            "a press on Stop, but the keys were elsewhere at its end",
            false,
            |s| {
                let r = s.scene.tree().bounds(s.scene.id(STOP).unwrap()).unwrap();
                s.scene.pointer(r.x + 5, r.y + 5, false, true).unwrap();
                s.scene.key(TAB, SHIFT, false);
                assert_eq!(s.scene.focused(), s.scene.id(AREA));
                s.scene.pointer(r.x + 5, r.y + 5, false, false).unwrap();
                // So it is no click.
                assert!(s.stop.get());
            },
            (AREA, false),
        ),
        (
            "a click on Last, and it goes later",
            false,
            |s| {
                let r = s.scene.tree().bounds(s.scene.id(LAST).unwrap()).unwrap();
                for down in [true, false] {
                    s.scene.pointer(r.x + 5, r.y + 5, false, down).unwrap();
                }
                s.show(150);
                s.stop.set(false);
            },
            (LAST, false),
        ),
        (
            "a click on Last that does nothing more, and the app takes it away",
            false,
            |s| {
                let r = s.scene.tree().bounds(s.scene.id(LAST).unwrap()).unwrap();
                for down in [true, false, true, false] {
                    s.scene.pointer(r.x + 5, r.y + 5, false, down).unwrap();
                }
                s.stop.set(false);
            },
            (LAST, false),
        ),
        (
            "the menu",
            false,
            |s| {
                s.scene.key(MENU, 0, false);
                s.scene.cancel()
            },
            (SEND, false),
        ),
        (
            "Tab by an old picture",
            false,
            |s| {
                s.focus(LAST);
                s.version.set(2);
                s.scene.key(TAB, 0, false)
            },
            (LAST, false),
        ),
    ];
    for (what, clicks, way, (from, clicked)) in ways {
        let mut its = Unasked::new(true);
        if clicks {
            press(&mut its, STOP)
        }
        way(&mut its);
        its.show(600);
        let how = its.how.get().map(|how| (how.from, how.clicked));
        assert_eq!(how, Some((Some(from), clicked)), "{what}");
    }
}
/// The view shows what the handler has said. Fast input gives the same result as slow input, so the
/// next key is for that window too.
#[test]
fn what_the_handler_changes_is_there_for_the_next_key() {
    use kami::keys::{RETURN, TAB};
    for pictures in [false, true] {
        for versions in [false, true] {
            let (stop, first) = (State::new(true), State::new(false));
            let sent = State::new(Vec::new());
            let (runs, asks, log) = (stop.clone(), first.clone(), sent.clone());
            let mut scene = Scene::new(move |_| {
                let (runs, asks, log, now) = (runs.clone(), asks.clone(), log.clone(), asks.get());
                let send = Button::new(if now { "Again" } else { "Send" }, move || {
                    log.update(|log| log.push(now))
                });
                let mut send = send.key(1).autofocus(true);
                send = send.on_unasked_focus(move |_| asks.set(true));
                if versions {
                    send = send.only_as_shown(now.into())
                }
                let mut all = vec![send];
                if runs.get() {
                    all.push(Button::new("Stop", move || runs.set(false)).key(2))
                }
                Column::new(all)
            });
            let show = |scene: &mut Scene| {
                let mut pixels = vec![0; 300 * 200];
                let format = kami::Format::Opaque;
                let mut c = kami::Canvas::new(&mut pixels, 300, 200, 300, 1, format).unwrap();
                scene.update(300, 200, 1).unwrap();
                scene.paint(&mut c, true).unwrap();
            };
            show(&mut scene);
            first.set(false);
            show(&mut scene);
            for code in [TAB, RETURN, RETURN] {
                scene.key(code, 0, false);
                if pictures {
                    show(&mut scene)
                }
            }
            // By an old picture nothing is pressed. Otherwise it is the button of now.
            let expected = if versions && !pictures {
                vec![]
            } else {
                vec![true]
            };
            assert_eq!(sent.get(), expected, "{pictures} {versions}");
        }
    }
}
/// A handler that sets something each time, and a view that gives the keys to another one by that.
#[test]
fn a_handler_that_always_changes_the_window_does_not_hold_it_up() {
    for moves in [false, true] {
        let count = State::new(0_u64);
        let n = count.clone();
        let mut scene = Scene::new(move |_| {
            let its = n.clone();
            let key = if moves { n.get() } else { n.get().min(1) };
            let button = Button::new("Send", || {}).key(10 + key).autofocus(true);
            button.on_unasked_focus(move |_| its.update(|n| *n += 1))
        });
        for _ in 0..3 {
            let before = count.get();
            scene.update(300, 200, 1).unwrap();
            assert!(count.get() - before <= 8, "{moves}");
        }
        assert!(moves || count.get() == 2);
    }
}
/// The last of the two names counts, whichever it is.
#[test]
fn a_key_is_for_the_window_only_if_it_was_the_last_one_given() -> kami::Result<()> {
    type Way = fn(View) -> View;
    let ways: [(Way, bool); 3] = [
        (|v| v.key_in_window(1).key(5), false),
        (|v| v.key(1).key_in_window(5), true),
        (|v| v.key_in_window(1).key(2).key_in_window(5), true),
    ];
    for (way, stays) in ways {
        let moved = State::new(false);
        let its = moved.clone();
        let mut scene = Scene::new(move |_| {
            let button = way(Button::new("Read", || {}));
            Row::new(button).key(10 + u64::from(its.get()))
        });
        scene.update(300, 200, 1)?;
        let before = scene.id(5);
        moved.set(true);
        scene.update(300, 200, 1)?;
        assert_eq!(scene.id(5) == before, stays);
        // Two rows can have the same one, but only if it is not for the window.
        let mut two = Scene::new(move |_| {
            let row = |_| Row::new(way(Text::new("a")));
            Column::new([row(0), row(1)].into_iter().collect::<Vec<_>>())
        });
        assert_eq!(two.update(300, 200, 1).is_err(), stays);
    }
    Ok(())
}
/// It is the same element there, with the focus. But nobody has seen the dialog when they pressed.
#[test]
fn a_click_from_before_a_dialog_does_not_end_in_it() -> kami::Result<()> {
    let (open, count) = (State::new(false), State::new(0));
    let (its, all) = (open.clone(), count.clone());
    let mut scene = Scene::new(move |_| {
        let all = all.clone();
        let button = Button::new("Delete", move || all.update(|n| *n += 1)).key_in_window(1);
        if its.get() {
            let texts = Column::new((Text::new("Really?"), Text::new("It is gone then.")));
            Column::new((Text::new("Order"), Dialog::new((texts, button)).key(2)))
        } else {
            Column::new((Text::new("Order"), button))
        }
    });
    let middle = |scene: &Scene| {
        let r = scene.tree().bounds(scene.id(1).unwrap()).unwrap();
        (r.x + r.w as i32 / 2, r.y + r.h as i32 / 2)
    };
    for picture in [false, true] {
        open.set(false);
        scene.update(300, 200, 1)?;
        let before = (middle(&scene), scene.id(1));
        let (x, y) = before.0;
        scene.pointer(x, y, false, true)?;
        open.set(true);
        if picture {
            scene.update(300, 200, 1)?;
            assert_ne!(middle(&scene), before.0);
        }
        let (x, y) = middle(&scene);
        scene.pointer(x, y, false, false)?;
        assert_eq!(count.get(), 0, "{picture}");
        assert_eq!((scene.id(1), scene.focused()), (before.1, before.1));
    }
    scene.key(kami::keys::RETURN, 0, false);
    assert_eq!(count.get(), 1);
    Ok(())
}
#[test]
fn one_key_measures_only_the_changed_text() -> kami::Result<()> {
    use kami::Canvas;
    let text = State::new(String::new());
    let mut scene = Scene::new(move |_| {
        let mut rows = vec![Text::new(text.get())];
        for i in 0..2_500 {
            rows.push(Text::new(format!("Label {i}")));
            rows.push(Button::new(format!("Button {i}"), || {}));
        }
        Column::new((
            TextEditor::new(text.binding()).autofocus(true),
            Scroll::new(rows),
        ))
    });
    let mut pixels = vec![0; 360 * 200];
    let mut show = |scene: &mut Scene| -> kami::Result<_> {
        scene.update(360, 200, 1)?;
        let mut c = Canvas::new(&mut pixels, 360, 200, 360, 1, sumi_gfx::Format::Opaque).unwrap();
        scene.paint(&mut c, true)?;
        Ok(scene.take_work())
    };
    assert!(show(&mut scene)?.measured >= 5_000);
    for typed in ["a", "ab", "abc"] {
        scene.edit(Edit::Insert(&typed[typed.len() - 1..]))?;
        let work = show(&mut scene)?;
        // Once in the font of the label and once in that of the field.
        assert!((1..=2).contains(&work.measured), "{work:?}");
        assert!((1..=8).contains(&work.arranged), "{work:?}");
        let drawn = scene.tree().drawn();
        assert_eq!(drawn.iter().filter(|t| *t == typed).count(), 2);
    }
    Ok(())
}

/// Draws the scene, and returns the texts that were drawn and the work it took.
fn show(scene: &mut Scene, scale: u8) -> kami::Result<(Vec<String>, sumi_ui::Work)> {
    show_at(scene, (360, 200), scale)
}
fn show_at(
    scene: &mut Scene,
    (w, h): (u32, u32),
    scale: u8,
) -> kami::Result<(Vec<String>, sumi_ui::Work)> {
    scene.update(w, h, scale)?;
    let (w, h) = (w * u32::from(scale), h * u32::from(scale));
    let mut pixels = vec![0; (w * h) as usize];
    let format = sumi_gfx::Format::Opaque;
    let mut c = kami::Canvas::new(&mut pixels, w, h, w as usize, scale, format).unwrap();
    scene.paint(&mut c, true)?;
    Ok((scene.tree().drawn(), scene.take_work()))
}
/// 5,000 labels and buttons that scroll, below a field. The first label repeats what is typed.
#[test]
fn five_thousand_elements_open_scroll_and_take_typing() -> kami::Result<()> {
    let text = State::new(String::new());
    let mut scene = Scene::new(move |_| {
        let mut rows = vec![Text::new(text.get())];
        for i in 0..2_500 {
            rows.push(Text::new(format!("Label {i}")));
            rows.push(Button::new(format!("Button {i}"), || {}));
        }
        Column::new((
            TextEditor::new(text.binding()).key(1).autofocus(true),
            Scroll::new(rows).key(2),
        ))
    });
    let (drawn, work) = show(&mut scene, 1)?;
    assert!(drawn.contains(&"Label 0".to_owned()) && !drawn.contains(&"Label 2499".to_owned()));
    assert!(work.measured > 5_000 && work.arranged > 5_000, "{work:?}");
    scene.wheel(100, 100, i32::MAX)?;
    let (drawn, work) = show(&mut scene, 1)?;
    assert!(drawn.contains(&"Button 2499".to_owned()) && !drawn.contains(&"Label 0".to_owned()));
    assert_eq!(work.measured, 0);
    // The rows stay where they are while the field is typed in.
    for typed in ["a", "ab"] {
        scene.edit(Edit::Insert(&typed[typed.len() - 1..]))?;
        let (drawn, work) = show(&mut scene, 1)?;
        assert!(drawn.contains(&typed.to_owned()));
        assert!(drawn.contains(&"Button 2499".to_owned()));
        assert!(work.measured <= 2 && work.arranged <= 8, "{work:?}");
    }
    Ok(())
}
/// As in a window of the assistant: a question that is typed, and an answer that comes in pieces.
#[test]
fn an_answer_that_grows_costs_only_its_end() -> kami::Result<()> {
    for between in ["", "\n"] {
        let line = |n| format!("Sentence {n} of this answer is longer than the window. {between}");
        let answer = State::new((0..2_000).map(line).collect::<String>());
        let (shown, question) = (answer.clone(), State::new(String::new()));
        let mut scene = Scene::new(move |_| {
            Column::new((
                Scroll::new(Paragraph::new(shown.get()).key(1)).key(2),
                TextEditor::new(question.binding()).autofocus(true),
            ))
        });
        let (first, work) = show(&mut scene, 1)?;
        assert!(work.measured > 2_000, "{work:?}");
        scene.edit(Edit::Insert("a"))?;
        let (drawn, work) = show(&mut scene, 1)?;
        assert_eq!(drawn[..5], first[..5]);
        assert!(work.measured <= 2, "{work:?}");
        // The person stays where they read.
        scene.wheel(100, 50, 21)?;
        let (drawn, work) = show(&mut scene, 1)?;
        assert_ne!(drawn[..5], first[..5]);
        assert_eq!(work.measured, 0);
        let high = |scene: &Scene| {
            let end = scene.id(1).unwrap();
            scene.tree().local_point(end, 0, 0).unwrap().1
        };
        let place = high(&scene);
        for piece in ["And", " more", " of", " it.", "\n", "The end"] {
            answer.update(|text| text.push_str(piece));
            let (now, work) = show(&mut scene, 1)?;
            assert_eq!((&now[..5], high(&scene)), (&drawn[..5], place));
            assert!((1..=5).contains(&work.measured), "{work:?}");
        }
        // The wheel would show it line by line.
        scene.focus(scene.id(2).unwrap())?;
        scene.key(kami::keys::END, 0, false);
        let (drawn, _) = show(&mut scene, 1)?;
        assert!(drawn.contains(&"The end".to_owned()), "{drawn:?}");
    }
    Ok(())
}
/// The same with the end in view all the time. It costs no more, and typing beside it moves nothing.
#[test]
fn an_answer_is_read_while_it_grows() -> kami::Result<()> {
    let line = |n| format!("Sentence {n} of this answer.\n");
    let answer = State::new((0..2_000).map(line).collect::<String>());
    let (shown, question) = (answer.clone(), State::new(String::new()));
    let follows = State::new(true);
    let wish = follows.clone();
    let mut scene = Scene::new(move |_| {
        let area = Scroll::new(Paragraph::new(shown.get()));
        Column::new((
            area.follow_end(wish.get()).key(2),
            TextEditor::new(question.binding()).autofocus(true),
        ))
    });
    let last = |drawn: &[String]| -> usize {
        let numbers = drawn.iter().filter_map(|line| line.split(' ').nth(1));
        numbers.filter_map(|n| n.parse().ok()).max().unwrap()
    };
    let (drawn, _) = show(&mut scene, 1)?;
    assert_eq!(last(&drawn), 1_999);
    let more = |n| answer.update(|text| text.push_str(&line(n)));
    for n in 2_000..2_020 {
        more(n);
        scene.edit(Edit::Insert("a"))?;
        let (drawn, work) = show(&mut scene, 1)?;
        assert_eq!(last(&drawn), n);
        assert!(work.measured <= 6, "{work:?}");
    }
    // The person reads what is above, also in the round in which more comes.
    scene.wheel(100, 50, -2)?;
    more(2_020);
    let (above, _) = show(&mut scene, 1)?;
    assert!(last(&above) < 2_019);
    more(2_021);
    let (drawn, _) = show(&mut scene, 1)?;
    assert_eq!(last(&drawn), last(&above));
    // Back at the end, and then the app does not want it any more.
    scene.wheel(100, 50, 9)?;
    more(2_022);
    assert_eq!(last(&show(&mut scene, 1)?.0), 2_022);
    follows.set(false);
    more(2_023);
    assert_eq!(last(&show(&mut scene, 1)?.0), 2_022);
    Ok(())
}
/// The person sets the line of a split, not the name of a file.
#[test]
fn a_long_row_takes_no_room_from_what_is_beside_its_list() {
    let names = ["a".to_owned(), "a long name ".repeat(40)];
    for (alone, split) in [(true, true), (false, true), (true, false), (false, false)] {
        let [short, long] = names.each_ref().map(|name| {
            let (name, share) = (name.clone(), State::new(300));
            let mut scene = Scene::new(move |_| {
                let list = FileTree::new(vec![(1, name.clone())], State::new(vec![]).binding());
                let list = list.key(1);
                let first = if alone {
                    list
                } else {
                    Column::new((Text::new("Files"), list))
                };
                let second = Drawing::new("Text", |_, _| {}).key(2);
                if split {
                    Split::at((first, second), share.binding()).key(9)
                } else {
                    Row::new((first, second)).key(9)
                }
            });
            show(&mut scene, 1).unwrap();
            let id = |scene: &Scene, key| scene.id(key).unwrap();
            let bounds = |scene: &Scene| [1, 2].map(|k| scene.tree().bounds(id(scene, k)).unwrap());
            let before = bounds(&scene);
            if split {
                // The line goes to the left too.
                scene.focus(id(&scene, 9)).unwrap();
                scene.key(0x50, 0, false);
                show(&mut scene, 1).unwrap();
                assert!(bounds(&scene)[0].w < before[0].w, "{alone}");
            }
            before
        });
        assert_eq!(long[1].x + long[1].w as i32, short[1].x + short[1].w as i32);
        assert!(long[1].w >= 100, "{alone} {split} {long:?}");
        if split {
            assert_eq!(long, short, "{alone}")
        }
    }
    // One that does not grow has no other way to say how wide it is.
    let mut scene = Scene::new(move |_| {
        let list = FileTree::new(vec![(1, names[1].clone())], State::new(vec![]).binding());
        Row::new((list.grow(0).key(1), Drawing::new("Text", |_, _| {})))
    });
    show(&mut scene, 1).unwrap();
    // To the edge of the window, which cuts it off.
    assert_eq!(scene.tree().bounds(scene.id(1).unwrap()).unwrap().w, 360);
}

/// A file can have any name, and the name of a customer can come from anywhere.
#[test]
fn a_text_from_outside_never_ends_the_app() -> kami::Result<()> {
    let long = "漢字 and é ".repeat(1_000);
    let cut = format!("{}…", &long[..long.floor_char_boundary(1_021)]);
    let marks = "a\u{202e}b\u{2066}c\u{200f}d\u{61c}e\u{2028}f\u{85}g\0h\u{7f}";
    let names = [
        ("two\nlines\r\n", "two\u{fffd}lines\u{fffd}\u{fffd}"),
        (
            marks,
            "a\u{fffd}b\u{fffd}c\u{fffd}d\u{fffd}e\u{fffd}f\u{fffd}g\u{fffd}h\u{fffd}",
        ),
        (&long, &cut),
        ("\n", "\u{fffd}"),
        ("", ""),
        // Neither of these is odd.
        ("👩‍🔬 e\u{301} شهر", "👩‍🔬 e\u{301} شهر"),
    ];
    let full = |len| "x".repeat(len);
    let ends = [
        (full(1_024), full(1_024)),
        (full(1_025), full(1_021) + "…"),
        ("\n".repeat(1_024), "\u{fffd}".repeat(340) + "…"),
    ];
    let names = names.map(|(name, shown)| (name.to_owned(), shown.to_owned()));
    for (name, shown) in names.into_iter().chain(ends) {
        let picked = State::new(vec![]);
        let pressed = State::new(false);
        let (selection, press, text) = (picked.clone(), pressed.clone(), name.clone());
        let mut scene = Scene::new(move |_| {
            let (press, name) = (press.clone(), || text.clone());
            let all: Vec<View> = vec![
                Button::new(name(), move || press.set(true)).key(1),
                FileTree::new(vec![(8, name()), (9, "b".into())], selection.binding())
                    .label(name())
                    .key(2),
                Text::new(name()),
                Text::status(name(), Status::Ok),
                Checkbox::new(name(), State::new(false).binding()),
                Radio::new(name(), 1, State::new(1).binding()),
                Tab::new(3, name(), State::new(3).binding()),
                Progress::new(1).label(name()),
                Password::new(4, name()),
                TextEditor::new(State::new("a".into()).binding()).label(name()),
                Drawing::new(name(), |_, _| {}),
                Row::new(Button::menu(name(), |m| {
                    m.submenu(name(), |m| m.command(Command::Open))
                }))
                .label(name()),
            ];
            Column::new(all)
        });
        for scale in [1, 2] {
            for size in [(16_000, 700), (20, 20)] {
                show_at(&mut scene, size, scale)?;
            }
        }
        let (drawn, _) = show_at(&mut scene, (360, 700), 1)?;
        // The button, the row, two texts, two choices, the tab and the button of the menu.
        let all = drawn.iter().filter(|text| **text == shown).count();
        assert_eq!(all, 8, "{name:?}: {drawn:?}");
        // The elements work as with any other name.
        for key in [1, 2] {
            let r = scene.tree().bounds(scene.id(key).unwrap()).unwrap();
            for down in [true, false] {
                scene.pointer(r.x + 5, r.y + 5, false, down)?
            }
            scene.update(360, 700, 1)?;
        }
        assert_eq!((pressed.get(), picked.get()), (true, vec![8]));
        let window = kami::semantics::Surface {
            session: 1,
            generation: 1,
            window: 1,
        };
        let told = scene.describe(window)?;
        assert_eq!(told.check(), Ok(()));
        let labels = told.nodes.iter().filter(|n| n.label == shown).count();
        assert!(labels >= 10, "{name:?}: {labels}");
    }
    Ok(())
}
/// The name of a file in a menu, such as one that was open lately.
#[test]
fn a_menu_shows_a_text_from_outside() -> kami::Result<()> {
    let mut scene = Scene::new(|_| {
        Button::new("Open", || {}).key(1).context_menu(|m| {
            ["a\nb", &"é".repeat(10_000), "\u{202e}c", " "]
                .into_iter()
                .fold(m, |m, name| m.submenu(name, |m| m.command(Command::Open)))
        })
    });
    show(&mut scene, 1)?;
    scene.focus(scene.id(1).unwrap())?;
    assert!(scene.keyboard_menu());
    show(&mut scene, 1)?;
    let labels: Vec<_> = scene.menu_rows().into_iter().map(|row| row.label).collect();
    let cut = "é".repeat(510) + "…";
    assert_eq!(labels, ["a\u{fffd}b", &cut, "\u{fffd}c"]);
    Ok(())
}

const PAGE_UP: u16 = 0x4b;
const PAGE_DOWN: u16 = 0x4e;
const HOME: u16 = 0x4a;
const END: u16 = 0x4d;
const LEFT: u16 = 0x50;
const RIGHT: u16 = 0x4f;
const UP: u16 = 0x52;
const DOWN: u16 = 0x51;
const TAB: u16 = 0x2b;

/// Where the top of an element is, also when it is out of sight.
fn top(scene: &Scene, key: u64) -> i32 {
    let id = scene.id(key).unwrap();
    -scene.tree().local_point(id, 0, 0).unwrap().1
}
#[test]
fn keys_scroll_a_focused_area() -> kami::Result<()> {
    let rows = |_: &_| {
        let rows = (1..=50).map(|i| Text::new(format!("Row {i}")).key(i));
        Column::new((
            Scroll::new(rows.collect::<Vec<_>>()).key(100),
            TextEditor::new(State::new(String::new()).binding()).key(101),
        ))
    };
    let mut scene = Scene::new(rows);
    show(&mut scene, 1)?;
    scene.key(TAB, 0, false);
    assert_eq!(scene.focused(), scene.id(100));
    let mut seen = Vec::new();
    let mut tops = Vec::new();
    for code in [PAGE_DOWN, PAGE_DOWN, PAGE_UP, DOWN, UP, END, HOME] {
        scene.key(code, 0, false);
        seen.extend(show(&mut scene, 1)?.0);
        tops.push(top(&scene, 1));
    }
    let page = tops[0];
    assert!(page < -100, "{tops:?}");
    assert_eq!((tops[1], tops[2]), (2 * page, page));
    assert!((page - 40..page).contains(&tops[3]), "{tops:?}");
    assert_eq!((tops[4], tops[6]), (page, 0));
    assert!(tops[5] < 5 * page, "{tops:?}");
    assert!(seen.contains(&"Row 50".to_owned()));
    // Every row comes by, page by page.
    let mut seen = show(&mut scene, 1)?.0;
    for _ in 0..20 {
        scene.key(PAGE_DOWN, 0, true);
        seen.extend(show(&mut scene, 1)?.0);
    }
    assert!((1..=50).all(|i| seen.contains(&format!("Row {i}"))));
    Ok(())
}
#[test]
fn page_keys_work_from_a_button_and_leave_text_keys_to_a_field() -> kami::Result<()> {
    let text = State::new("abc".to_owned());
    let mut scene = Scene::new(move |_| {
        let mut rows = vec![
            Button::new("Go", || {}).key(1),
            TextEditor::new(text.binding()).key(2),
        ];
        rows.extend((3..=50).map(|i| Text::new(format!("Row {i}"))));
        Scroll::new(rows).key(100)
    });
    show(&mut scene, 1)?;
    scene.focus(scene.id(1).unwrap())?;
    for (code, moves) in [(PAGE_DOWN, true), (HOME, true), (DOWN, true), (UP, true)] {
        let before = top(&scene, 1);
        scene.key(code, 0, false);
        show(&mut scene, 1)?;
        assert_eq!(top(&scene, 1) != before, moves, "{code:#x}");
    }
    let field = scene.id(2).unwrap();
    scene.focus(field)?;
    for code in [HOME, END, UP, DOWN] {
        scene.key(code, 0, false);
        show(&mut scene, 1)?;
        assert_eq!(top(&scene, 1), 0, "{code:#x}");
    }
    scene.key(PAGE_DOWN, 0, false);
    show(&mut scene, 1)?;
    assert!(top(&scene, 1) < 0);
    assert_eq!(scene.focused(), Some(field));
    // The caret is at the end. Typing brings the field back.
    assert_eq!(scene.tree().bounds(field).unwrap().h, 0);
    scene.edit(Edit::Insert("d"))?;
    show(&mut scene, 1)?;
    assert_eq!(top(&scene, 2), 0);
    assert_eq!(scene.tree().value(field), Some("abcd"));
    Ok(())
}
#[test]
fn autofocus_and_tab_scroll_into_view() -> kami::Result<()> {
    let first = State::new(true);
    let when = first.clone();
    let mut scene = Scene::new(move |_| {
        let row = |i| {
            Button::new(format!("Row {i}"), || {})
                .key(i)
                .autofocus(when.get() && i == 40)
        };
        Scroll::new((1..=50).map(row).collect::<Vec<_>>()).key(100)
    });
    show(&mut scene, 1)?;
    assert_eq!(scene.focused(), scene.id(40));
    let whole = |scene: &Scene, key| {
        let r = scene.tree().bounds(scene.id(key).unwrap()).unwrap();
        r.h > 20
    };
    assert!(whole(&scene, 40) && !whole(&scene, 1));
    // Several keys may come before the next picture.
    for _ in 0..10 {
        scene.key(TAB, 0, false);
    }
    show(&mut scene, 1)?;
    assert_eq!(scene.focused(), scene.id(50));
    assert!(whole(&scene, 50));
    // A rebuild leaves the view where the person moved it.
    scene.wheel(20, 100, -5)?;
    show(&mut scene, 1)?;
    let before = top(&scene, 1);
    first.set(false);
    show(&mut scene, 1)?;
    assert_eq!(top(&scene, 1), before);
    // An area may ask for the focus too, also when there is nothing to scroll yet.
    for rows in [2, 50] {
        let mut scene = Scene::new(move |_| {
            let rows = (0..rows).map(|i| Text::new(format!("Row {i}")));
            Scroll::new(rows.collect::<Vec<_>>())
                .key(100)
                .autofocus(true)
        });
        show(&mut scene, 1)?;
        assert_eq!(scene.focused(), scene.id(100).filter(|_| rows == 50));
    }
    // One that cannot have it does not pull the view back at each rebuild.
    let title = State::new("a".to_owned());
    let label = title.clone();
    let mut scene = Scene::new(move |_| {
        let small = Scroll::new((Text::new(label.get()),)).autofocus(true);
        let rows = (0..50).map(|i| Text::new(format!("Row {i}")).key(10 + i));
        Scroll::new([small].into_iter().chain(rows).collect::<Vec<_>>())
    });
    show(&mut scene, 1)?;
    scene.wheel(20, 100, 9)?;
    show(&mut scene, 1)?;
    let before = top(&scene, 10);
    title.set("b".into());
    show(&mut scene, 1)?;
    assert_eq!((top(&scene, 10), scene.focused()), (before, None));
    Ok(())
}

/// Two parts of a split, with something to remember in the first.
fn parts(title: String, text: &State<String>) -> (View, View) {
    (
        Column::new((Text::new(title), TextEditor::new(text.binding()).key(5))).key(1),
        Drawing::new("Details", |_, _| {}).key(2),
    )
}
/// The place of the divider, just after the first part.
fn divider(scene: &Scene) -> i32 {
    let r = scene.tree().bounds(scene.id(1).unwrap()).unwrap();
    r.x + r.w as i32
}
#[test]
fn a_dragged_split_survives_a_rebuild() -> kami::Result<()> {
    let title = State::new("a".to_owned());
    let text = State::new(String::new());
    let share = State::new(500);
    for bound in [false, true] {
        let (label, field, at) = (title.clone(), text.clone(), share.clone());
        let mut scene = Scene::new(move |_| {
            let parts = parts(label.get(), &field);
            if bound {
                Split::at(parts, at.binding()).key(9)
            } else {
                Split::new(parts).key(9)
            }
        });
        show(&mut scene, 1)?;
        scene.focus(scene.id(5).unwrap())?;
        let (ids, start) = ([1, 5, 9].map(|key| scene.id(key)), divider(&scene));
        scene.pointer(start + 1, 100, false, true)?;
        for (by, text) in [(40, "b"), (-30, "c"), (90, "d")] {
            scene.motion(start + 1 + by, 150);
            show(&mut scene, 1)?;
            assert_eq!(divider(&scene), start + by);
            // The window is built anew while the button is down.
            title.set(format!("{text} {bound}"));
            show(&mut scene, 1)?;
            assert_eq!(divider(&scene), start + by);
        }
        // The release also counts as a last step.
        scene.pointer(start + 61, 100, false, false)?;
        scene.motion(start, 100);
        show(&mut scene, 1)?;
        assert_eq!(divider(&scene), start + 60);
        // All elements are still the same, and so is the focus.
        assert_eq!([1, 5, 9].map(|key| scene.id(key)), ids);
        assert_eq!(scene.focused(), ids[1]);
        assert_eq!(share.get() != 500, bound);
    }
    // The app can move it too, and a value that is too large is no error.
    let (at, field) = (share.clone(), text.clone());
    let mut scene = Scene::new(move |_| Split::at(parts("a".into(), &field), at.binding()).key(9));
    for value in [1_000, 9_999, 250] {
        share.set(value);
        show(&mut scene, 1)?;
        assert_eq!(share.get(), value);
    }
    assert_eq!(divider(&scene), (360 - 4) / 4);
    Ok(())
}
#[test]
fn a_splitter_moves_by_arrow_keys() -> kami::Result<()> {
    let text = State::new(String::new());
    let share = State::new(500);
    for bound in [false, true] {
        let (field, at) = (text.clone(), share.clone());
        let mut scene = Scene::new(move |_| {
            let parts = parts("a".into(), &field);
            if bound {
                Split::at(parts, at.binding()).key(9)
            } else {
                Split::new(parts).key(9)
            }
        });
        show(&mut scene, 1)?;
        scene.key(TAB, 0, false);
        assert_eq!(scene.focused(), scene.id(9));
        let mut places = vec![divider(&scene)];
        for code in [LEFT, LEFT, RIGHT, END, HOME] {
            scene.key(code, 0, false);
            show(&mut scene, 1)?;
            places.push(divider(&scene));
            // The app hears of each step, if it asked for it.
            let now = scene.tree().share(scene.id(9).unwrap()).unwrap();
            assert_eq!(share.get(), if bound { now } else { 500 });
        }
        assert!(places[1] < places[0] && places[2] < places[1], "{places:?}");
        assert_eq!(places[3], places[1]);
        assert_eq!(places[4], 360 - 4);
        assert!(places[5] < places[2], "{places:?}");
        assert_eq!(scene.focused(), scene.id(9));
        // Two keys before the next picture are two steps.
        for code in [RIGHT, RIGHT] {
            scene.key(code, 0, true);
        }
        show(&mut scene, 1)?;
        assert_eq!(divider(&scene) - places[5], 2 * (places[0] - places[1]));
    }
    Ok(())
}
#[test]
fn a_held_bar_keeps_the_pointer() -> kami::Result<()> {
    let clicks = State::new(0);
    let n = clicks.clone();
    let mut scene = Scene::new(move |_| {
        let n = n.clone();
        let rows = (0..50).map(|i| Text::new(format!("Row {i}")).key(10 + i));
        Column::new((
            Button::new("Go", move || n.set(n.get() + 1)).key(1),
            Scroll::new(rows.collect::<Vec<_>>())
                .key(2)
                .context_menu(|m| m.command(Command::Open))
                .on_command(Command::Open, |_| true, |_| {}),
        ))
    });
    show(&mut scene, 1)?;
    let area = scene.tree().bounds(scene.id(2).unwrap()).unwrap();
    let (x, y) = (area.x + area.w as i32 - 5, area.y + 5);
    let button = scene.tree().bounds(scene.id(1).unwrap()).unwrap();
    let hold = |scene: &mut Scene| -> kami::Result<i32> {
        scene.pointer(x, y, false, true)?;
        scene.motion(x, y + 20);
        show(scene, 1)?;
        Ok(top(scene, 10))
    };
    let held = hold(&mut scene)?;
    assert!(held < 0);
    // The wheel and the other button do nothing meanwhile, and the release presses nothing.
    scene.wheel(20, 100, 3)?;
    for down in [true, false] {
        scene.pointer(x, y + 20, true, down)?;
    }
    show(&mut scene, 1)?;
    assert_eq!(top(&scene, 10), held);
    assert!(scene.menu_rows().is_empty());
    // Another size of the window does not end it.
    scene.update(360, 190, 1)?;
    scene.pointer(button.x + 5, button.y + 5, false, false)?;
    show(&mut scene, 1)?;
    assert_eq!((top(&scene, 10), clicks.get()), (area.y, 0));
    // When the window loses the focus, the release may go elsewhere.
    let held = hold(&mut scene)?;
    scene.cancel();
    scene.motion(x, y);
    show(&mut scene, 1)?;
    assert_eq!(top(&scene, 10), held);
    // A press after a lost release starts anew.
    scene.pointer(x, y + 20, false, true)?;
    scene.pointer(button.x + 5, button.y + 5, false, true)?;
    show(&mut scene, 1)?;
    assert_eq!(top(&scene, 10), held);
    scene.pointer(button.x + 5, button.y + 5, false, false)?;
    assert_eq!(clicks.get(), 1);
    Ok(())
}
#[test]
fn a_press_beside_a_divider_is_not_for_what_is_there() -> kami::Result<()> {
    let clicks = State::new(0);
    let n = clicks.clone();
    let mut scene = Scene::new(move |_| {
        let n = n.clone();
        Split::new((
            Button::new("Go", move || n.set(n.get() + 1)).key(1),
            Button::command(Command::Open).key(2),
        ))
    });
    show(&mut scene, 1)?;
    let start = divider(&scene);
    // The last pixels of a button, and the first of a button in a tool bar.
    for x in [start - 4, start + 4 + 3] {
        scene.pointer(x, 100, false, true)?;
        scene.motion(x + 20, 100);
        show(&mut scene, 1)?;
        assert_eq!(divider(&scene), start + 20);
        scene.pointer(x, 100, false, false)?;
        show(&mut scene, 1)?;
        assert_eq!((divider(&scene), clicks.get()), (start, 0));
    }
    scene.pointer(start - 5, 100, false, true)?;
    scene.pointer(start - 5, 100, false, false)?;
    assert_eq!(clicks.get(), 1);
    Ok(())
}
/// Which page is open is seen by itself, in dark colours too, and also while the tab has the focus.
#[test]
fn the_open_tab_looks_open() -> kami::Result<()> {
    use sumi_gfx::appearance::{Appearance, Rgb};
    let light = Appearance::new(1).snapshot();
    let mut dark = (*light).clone();
    (dark.theme.paper, dark.theme.face) = (Rgb(24, 24, 22), Rgb(52, 52, 48));
    (dark.theme.ink, dark.theme.outline) = (Rgb(230, 230, 224), Rgb(210, 210, 204));
    for env in [light, std::rc::Rc::new(dark)] {
        let theme = env.theme;
        let page = State::new(1);
        let mut scene = Scene::new(move |_| {
            let tab = |id| Tab::new(id, "Orders", page.binding());
            Column::new((Row::new((tab(1), tab(2))).grow(0), Text::new("x").grow(1)))
        });
        scene.environment(env);
        scene.update(300, 200, 1)?;
        let mut look = |id: u64, focused: bool| {
            // The focus is on this tab, or else on the other one.
            let has_it = if focused { id } else { 3 - id };
            scene.focus(scene.id(has_it).unwrap())?;
            scene.update(300, 200, 1)?;
            let mut pixels = vec![0; 300 * 200];
            let format = sumi_gfx::Format::Opaque;
            let mut c = kami::Canvas::new(&mut pixels, 300, 200, 300, 1, format).unwrap();
            scene.paint(&mut c, true)?;
            let r = scene.tree().bounds(scene.id(id).unwrap()).unwrap();
            let row = |y: i32| {
                let start = ((r.y + y) * 300 + r.x) as usize;
                pixels[start..start + r.w as usize].to_vec()
            };
            kami::Result::Ok((0..r.h as i32).map(row).collect::<Vec<_>>())
        };
        let is = |px: &u32, color: Rgb| {
            px & 0xffffff == sumi_gfx::Color::rgb(color).premultiplied() & 0xffffff
        };
        let count = |look: &[Vec<u32>], color| {
            let all = look.iter().flatten();
            all.filter(|px| is(px, color)).count()
        };
        // The line at the top of the open one, within the frame of the focus.
        let lined = |look: &[Vec<u32>]| {
            let mut inside = look[1..3].iter().flat_map(|row| &row[1..row.len() - 1]);
            inside.all(|px| is(px, theme.ink))
        };
        let ringed = |look: &[Vec<u32>]| {
            let sides = look.iter().flat_map(|row| [&row[0], &row[row.len() - 1]]);
            let mut edge = sides.chain(&look[0]).chain(&look[look.len() - 1]);
            edge.all(|px| is(px, theme.outline))
        };
        let (open, open_focused) = (look(1, false)?, look(1, true)?);
        let (shut, shut_focused) = (look(2, false)?, look(2, true)?);
        // Both have the same size, so no tab moves when another page opens.
        let (high, wide) = (open.len(), open[0].len());
        assert_eq!((high, wide), (shut.len(), shut[0].len()));
        for open in [&open, &open_focused] {
            assert!(count(open, theme.paper) > high * wide / 2);
            assert!(lined(open));
        }
        for shut in [&shut, &shut_focused] {
            assert!(count(shut, theme.face) > high * wide / 2);
            assert!(!lined(shut));
        }
        assert!(!ringed(&open) && !ringed(&shut));
        assert!(ringed(&open_focused) && ringed(&shut_focused));
    }
    Ok(())
}
#[test]
fn a_tool_bar_leaves_an_unfinished_composition() -> kami::Result<()> {
    let text = State::new(String::new());
    let mut scene = Scene::new(move |_| {
        Column::new((
            Button::command(Command::SelectAll).key(1),
            TextEditor::new(text.binding()).key(2).autofocus(true),
        ))
    });
    show(&mut scene, 1)?;
    scene.edit(Edit::Preedit("kana"))?;
    assert!(show(&mut scene, 1)?.0.contains(&"kana".to_owned()));
    let r = scene.tree().bounds(scene.id(1).unwrap()).unwrap();
    scene.pointer(r.x + 5, r.y + 5, false, true)?;
    assert!(show(&mut scene, 1)?.0.contains(&"kana".to_owned()));
    // A press elsewhere ends it.
    let r = scene.tree().bounds(scene.id(2).unwrap()).unwrap();
    scene.pointer(r.x + 5, r.y + 5, false, true)?;
    assert!(!show(&mut scene, 1)?.0.contains(&"kana".to_owned()));
    Ok(())
}
#[test]
fn another_folder_opens_at_the_top() -> kami::Result<()> {
    // By keys, by the wheel, and by the wheel and a click on a row.
    for way in 0..3 {
        let folder = State::new(0_u64);
        let selected = State::new(vec![]);
        let (open, row) = (folder.clone(), selected.clone());
        let mut scene = Scene::new(move |_| {
            let folder = open.get();
            let name = |i| (folder * 100 + i, format!("Folder {folder} file {i}"));
            FileTree::new((1..=40).map(name).collect(), row.binding()).key(1)
        });
        show(&mut scene, 1)?;
        let id = scene.id(1).unwrap();
        scene.focus(id)?;
        if way == 0 {
            scene.key(UP, 0, false);
        } else {
            scene.wheel(20, 20, 20)?;
        }
        if way == 2 {
            // A click is for what is on screen, so this has to be there first.
            show(&mut scene, 1)?;
            scene.pointer(20, 20, false, true)?;
            scene.pointer(20, 20, false, false)?;
            assert_eq!(selected.get().len(), 1);
        }
        let drawn = show(&mut scene, 1)?.0;
        assert!(!drawn.contains(&"Folder 0 file 1".to_owned()), "{way}");
        folder.set(1);
        selected.set(vec![]);
        let drawn = show(&mut scene, 1)?.0;
        assert_eq!(scene.id(1), Some(id));
        assert!(drawn.contains(&"Folder 1 file 1".to_owned()), "{way}");
    }
    Ok(())
}
#[test]
fn a_menu_keeps_the_wheel_from_what_is_behind_it() -> kami::Result<()> {
    let mut scene = Scene::new(|_| {
        let rows = (0..50).map(|i| Text::new(format!("Row {i}")).key(10 + i));
        Scroll::new(rows.collect::<Vec<_>>())
            .key(2)
            .context_menu(|m| m.command(Command::Open))
            .on_command(Command::Open, |_| true, |_| {})
    });
    show(&mut scene, 1)?;
    scene.focus(scene.id(2).unwrap())?;
    assert!(scene.keyboard_menu());
    scene.wheel(20, 150, 3)?;
    show(&mut scene, 1)?;
    assert_eq!((top(&scene, 10), scene.menu_rows().len()), (0, 1));
    scene.dismiss();
    scene.wheel(20, 150, 3)?;
    show(&mut scene, 1)?;
    assert!(top(&scene, 10) < 0);
    scene.close();
    scene.wheel(20, 150, 3)
}

mod describing {
    use super::*;
    use kami::{
        Drawn, Effect, Item, Reject, Schema, Selected, Spec, Thing,
        semantics::{
            ArgumentKind, FOCUS, Node, PRESS, Position, Role, Snapshot, Subject, Surface, state,
            text as printed,
        },
    };
    use sumi::action::{Caller, Method, Type};
    const WINDOW: Surface = Surface {
        session: 1,
        generation: 2,
        window: 3,
    };
    fn describe(scene: &mut Scene) -> Snapshot {
        let s = scene.describe(WINDOW).unwrap();
        assert_eq!(s.check(), Ok(()));
        s
    }
    fn contents(scene: &mut Scene) -> String {
        printed("Print Shop", "Order", &describe(scene)).contents
    }
    /// The numbers in a description are its own, so a node is found as a reader finds it.
    fn node<'a>(s: &'a Snapshot, label: &str) -> &'a Node {
        s.nodes.iter().find(|n| n.label == label).unwrap()
    }
    fn part(s: &Snapshot) -> &Node {
        s.nodes
            .iter()
            .find(|n| n.states & state::PRIVATE != 0)
            .unwrap()
    }
    /// A window with a first picture of what `build` makes.
    fn window(size: (u32, u32), build: impl Fn() -> View + 'static) -> Scene {
        let mut scene = Scene::new(move |_| build());
        show_at(&mut scene, size, 1).unwrap();
        scene
    }
    fn thing(name: &str) -> Thing {
        Thing {
            kind: "order".into(),
            media: "text/x-order".into(),
            name: name.into(),
        }
    }

    #[test]
    fn every_element_describes_itself() {
        let page = State::new(1);
        let paid = State::new(true);
        let by = State::new(7);
        let name = State::new("North Paper".to_owned());
        let picked = State::new(vec![12]);
        let mut scene = window((400, 700), move || {
            let bar = MenuBar::new(MenuBar::item("File", |m| m.command(Command::Save)));
            let tabs = Row::new((
                Tab::new(1, "Order", page.binding()).pressed(page.get() == 1),
                Tab::new(2, "Notes", page.binding()).pressed(page.get() == 2),
            ));
            let texts = Column::new((
                Text::new("Order 1042").thing(thing("1042")),
                Text::status("Not paid", Status::Warn),
                TextEditor::new(name.binding())
                    .label("Name")
                    .required(true)
                    .read_only(true)
                    .describe("As it is on the invoice."),
                Password::new(9, "Portal password").required(true),
            ));
            let choices = Column::new((
                Checkbox::new("Send by mail", paid.binding()),
                Radio::new("Paper", 7, by.binding()),
                Radio::new("Card", 8, by.binding()),
                Progress::new(40).label("Printing").busy(true),
                Button::new("Send", || {}),
                Row::new((
                    Button::command(Command::Save),
                    Button::menu("More", |m| m.command(Command::Save)),
                )),
            ));
            let rows = vec![(11, "Ink".into()), (12, "Paper".into())];
            let lists = Split::new((
                Scroll::new(FileTree::new(rows, picked.binding()).label("Lines")).label("Page"),
                Column::new(Drawing::new("Weeks", |_, _| {}).shows(|| {
                    let part = |key, label: &str, value: &str| Drawn {
                        key,
                        label: label.into(),
                        value: Some(value.into()),
                        ..Drawn::default()
                    };
                    vec![
                        part(1, "Week 1", "€ 120"),
                        Drawn {
                            selected: true,
                            thing: Some(thing("1043")),
                            ..part(2, "Week 2", "€ 80")
                        },
                    ]
                })),
            ));
            Column::new((
                bar,
                tabs,
                texts,
                choices,
                lists,
                Column::new(Text::new("margin 41")).private(),
            ))
        });
        assert_eq!(
            contents(&mut scene),
            r#"contents:
  button "File"
  tab "Order", selected
  tab "Notes"
  text "Order 1042", "order" "1042", type "text/x-order"
  text "Not paid": "warning"
  field "Name": "North Paper", required, read only. "As it is on the invoice."
  password field "Portal password", required, content never told
  checkbox "Send by mail", on
  choice "Paper", on
  choice "Card", off
  progress "Printing": "40%", busy
  button "Send"
  button "Save"
  button "More"
  split
    scroll area "Page"
      list "Lines", 2 rows, rows 1 to 2 shown
        item "Ink", 1 of 2
        item "Paper", 2 of 2, selected
    drawing "Weeks"
      item "Week 1": "€ 120"
      item "Week 2": "€ 80", "order" "1043", type "text/x-order", selected
  (private part)
"#
        );
    }
    #[test]
    fn a_checkbox_says_checked() {
        let paid = State::new(false);
        let mut scene = {
            let paid = paid.clone();
            window((300, 200), move || {
                Checkbox::new("Paid", paid.binding()).key(1)
            })
        };
        let id = scene.id(1).unwrap();
        scene.focus(id).unwrap();
        for on in [true, false] {
            scene.key(0x2c, 0, false);
            assert_eq!(paid.get(), on);
            // The app has not drawn it yet.
            let s = describe(&mut scene);
            let n = node(&s, "Paid");
            assert_eq!((n.role, n.states != 0), (Role::Checkbox, on));
            assert!(n.focused);
        }
    }
    #[test]
    fn a_held_down_button_and_the_open_tab_say_so() {
        let page = State::new(1);
        let mut scene = {
            let page = page.clone();
            window((300, 200), move || {
                Column::new((
                    Tab::new(1, "One", page.binding()),
                    Tab::new(2, "Two", page.binding()),
                    Button::new("Bold", || {}).pressed(true),
                ))
            })
        };
        page.set(2);
        let s = describe(&mut scene);
        let states = ["One", "Two", "Bold"].map(|label| {
            let n = node(&s, label);
            (n.role, n.states)
        });
        assert_eq!(
            states,
            [
                (Role::Tab, 0),
                (Role::Tab, state::SELECTED),
                (Role::Button, state::CHECKED)
            ]
        );
    }
    #[test]
    fn list_rows_are_described_with_their_selection() {
        let picked = State::new(vec![2_001, 2_900]);
        let mut scene = window((300, 100), move || {
            let rows = (0..1_000).map(|i| (2_000 + i, format!("Order {i}")));
            FileTree::new(rows.collect(), picked.binding()).label("Orders")
        });
        let s = describe(&mut scene);
        let list = node(&s, "Orders");
        assert_eq!(list.rows, Some(1_000));
        let rows: Vec<_> = s.nodes.iter().filter(|n| n.role == Role::Item).collect();
        assert!((3..10).contains(&rows.len()));
        for (i, n) in rows.iter().enumerate() {
            let i = i as u64;
            assert_eq!((n.id, n.parent), (list.id << 32 | (i + 1), Some(list.id)));
            assert_eq!(n.key, Some(2_000 + i));
            assert_eq!(
                n.position,
                Some(Position {
                    at: i + 1,
                    of: 1_000
                })
            );
            assert_eq!(n.states, if i == 1 { state::SELECTED } else { 0 });
        }
        // No row that is drawn is missing.
        let drawn = show(&mut scene, 1).unwrap().0;
        let labels: Vec<_> = describe(&mut scene)
            .nodes
            .iter()
            .filter(|n| n.role == Role::Item)
            .map(|n| n.label.clone())
            .collect();
        assert_eq!(drawn.len(), labels.len());
        assert_eq!(drawn, labels);
    }
    #[test]
    fn an_empty_list_has_0_rows() {
        let mut scene = window((300, 100), || {
            FileTree::new(vec![], State::new(vec![]).binding()).label("Orders")
        });
        assert_eq!(
            contents(&mut scene),
            "contents:\n  list \"Orders\", 0 rows\n"
        );
    }
    #[test]
    fn a_password_gives_no_value_length_or_change() {
        let mut scene = window((300, 200), || {
            Column::new((
                Password::new(1, "Portal password")
                    .describe("tulip")
                    .thing(thing("tulip"))
                    .busy(true)
                    .read_only(false),
                Button::new("Go", || {}),
            ))
        });
        let id = scene.id(1).unwrap();
        scene.focus(id).unwrap();
        let before = describe(&mut scene);
        let n = node(&before, "Portal password");
        assert!(n.focused && n.bounds.is_some());
        assert_eq!((n.label.as_str(), n.states), ("Portal password", 0));
        for edit in [
            Edit::Insert("tulip-7731"),
            Edit::SelectAll,
            Edit::Preedit("x"),
            Edit::Move(Direction::Home, true),
            Edit::Insert(""),
        ] {
            scene.edit(edit).unwrap();
            assert_eq!(describe(&mut scene), before);
        }
        // It would be too long to be given.
        scene.edit(Edit::SelectAll).unwrap();
        scene.edit(Edit::Insert(&"x".repeat(4_096))).unwrap();
        assert_eq!(describe(&mut scene), before);
    }
    /// A private part of a fixed size, or as large as what is in it, between two buttons.
    fn with_private(fixed: bool) -> (Scene, State<u8>) {
        let what = State::new(0);
        let now = what.clone();
        let scene = window((400, 600), move || {
            let secret = State::new("margin 41".to_owned());
            let inside = match now.get() {
                0 => vec![],
                1 => vec![
                    Text::new("margin 41").key(20),
                    TextEditor::new(secret.binding()).key(21).autofocus(true),
                ],
                2 => vec![
                    Column::new((
                        Password::new(22, "Pin").autofocus(true),
                        Progress::new(41).busy(true),
                    )),
                    FileTree::new(vec![(1, "margin".into())], State::new(vec![1]).binding()),
                ],
                _ => (0..300)
                    .map(|i| Text::new(format!("margin {i}")).describe("x".repeat(500)))
                    .chain([Drawing::new("margins", |_, _| {})
                        .on_key(|_, _, _| true)
                        .shows(|| panic!("nobody may ask"))])
                    .collect(),
            };
            let inside = Scroll::new(inside).padding(now.get().into());
            let part = if fixed {
                Split::at((inside.key(5), Text::new("41")), State::new(500).binding())
            } else {
                Column::new((inside.key(5), Text::new("a\u{e9}".repeat(now.get().into()))))
            };
            Column::new((
                Button::new("Save", || {}).key(1),
                part.key(2)
                    .label("margins")
                    .describe("margin 41")
                    .required(true)
                    .busy(true)
                    .thing(thing("margin 41"))
                    .private(),
                Button::new("Print", || {}).key(3),
            ))
        });
        (scene, what)
    }
    #[test]
    fn a_private_part_gives_its_role_only() {
        let (mut scene, what) = with_private(true);
        for i in 0..4 {
            what.set(i);
            let s = describe(&mut scene);
            assert_eq!(s.nodes.len(), 5);
            let n = part(&s);
            assert_eq!(*n, Node::private(n.id, n.parent, Role::Split));
            assert!(!s.cut_short);
        }
    }
    #[test]
    fn changing_a_private_part_changes_nothing() {
        let (mut scene, what) = with_private(true);
        let before = describe(&mut scene);
        for i in [1, 2, 3, 0, 2, 1] {
            what.set(i);
            assert_eq!(describe(&mut scene), before, "{i}");
            if i == 1 {
                scene.focus(scene.id(21).unwrap()).unwrap();
                scene.edit(Edit::Insert("42")).unwrap();
                assert_eq!(describe(&mut scene), before);
                scene.edit(Edit::SelectAll).unwrap();
                assert_eq!(describe(&mut scene), before);
            }
        }
        // With another size its neighbours move, and the text says the same as long as they are
        // on screen.
        let (mut scene, what) = with_private(false);
        let before = contents(&mut scene);
        assert_eq!(
            before,
            "contents:\n  button \"Save\"\n  (private part)\n  button \"Print\"\n"
        );
        for i in [1, 2, 3, 0] {
            what.set(i);
            assert_eq!(contents(&mut scene), before, "{i}");
        }
    }
    /// What is around a private part works as ever, and that can be seen.
    #[test]
    fn a_scroll_area_shows_where_the_focus_in_a_private_part_is() {
        let told = |hidden: bool| {
            let mut scene = window((300, 200), move || {
                let button = |i: u64| Button::new(format!("Margin {i}"), || {}).key(i);
                let part = Column::new((1..=30).map(button).collect::<Vec<_>>());
                let all = Scroll::new((Text::new("Order 1042"), part.private()));
                let all = all.key(100).label("Page");
                Column::new(if hidden { all.private() } else { all })
            });
            [1, 10, 30].map(|key| {
                scene.focus(scene.id(key).unwrap()).unwrap();
                describe(&mut scene)
            })
        };
        let seen = told(false);
        let at = seen.each_ref().map(|s| {
            // Not even the area around it is said to have the focus.
            assert!(s.nodes.iter().all(|n| !n.focused));
            assert!(!format!("{s:?}").contains("Margin"));
            assert_eq!(s.revision, 1);
            node(s, "Page").position.unwrap().at
        });
        assert!(at[0] < at[1] && at[1] < at[2], "{at:?}");
        // The remedy.
        let seen = told(true);
        assert!(seen.iter().all(|s| *s == seen[0]));
    }
    #[test]
    fn a_state_that_a_private_part_shares_is_told_outside() {
        let by = State::new(7);
        let mut scene = window((300, 200), move || {
            Column::new((
                Radio::new("Paper", 7, by.binding()),
                Radio::new("Card", 8, by.binding()).key(1).private(),
            ))
        });
        let before = describe(&mut scene);
        assert_eq!(node(&before, "Paper").states, state::CHECKED);
        click(&mut scene, 1);
        let after = describe(&mut scene);
        assert_eq!(node(&after, "Paper").states, 0);
        assert_eq!(after.revision, before.revision + 1);
        assert_eq!(part(&after), part(&before));
    }
    #[test]
    fn a_private_part_that_comes_or_goes_raises_the_revision() {
        let shown = State::new(false);
        let now = shown.clone();
        let mut scene = window((300, 200), move || {
            let mut all = vec![Text::new("Order 1042").key(1)];
            if now.get() {
                all.push(Text::new("Loss").key(2).private())
            }
            Column::new(all)
        });
        assert_eq!(describe(&mut scene).revision, 1);
        for (yes, revision) in [(true, 2), (false, 3), (true, 4)] {
            shown.set(yes);
            assert_eq!(describe(&mut scene).revision, revision);
            assert_eq!(describe(&mut scene).revision, revision);
        }
    }
    #[test]
    fn what_an_app_says_is_told_out_of_sight_too() {
        let mut scene = window((300, 100), || {
            Scroll::new((
                Drawing::new("Map", |_, _| {}),
                Column::new((0..30).map(|_| Text::new("x")).collect::<Vec<_>>()),
                Text::new("North Paper")
                    .describe("Who pays.")
                    .thing(thing("1042")),
                Text::status("Not paid", Status::Warn),
                Progress::new(40).label("Printing"),
            ))
        });
        let s = describe(&mut scene);
        let hidden = |role| {
            let mut all = s.nodes.iter().filter(|n| n.role == role);
            let n = all.next_back().unwrap();
            assert_eq!(n.bounds, None);
            n
        };
        // Of the texts themselves only the length.
        let status = hidden(Role::Text);
        assert_eq!((status.label.as_str(), status.more), ("", 8));
        assert_eq!(status.value.as_deref(), Some("warning"));
        let paper = s.nodes.iter().find(|n| n.more == 11).unwrap();
        assert_eq!((paper.label.as_str(), paper.bounds), ("", None));
        assert_eq!(paper.description, "Who pays.");
        assert_eq!(paper.thing, Some(thing("1042")));
        let progress = hidden(Role::Progress);
        assert_eq!(progress.label, "Printing");
        assert_eq!(progress.value.as_deref(), Some("40%"));
    }
    /// A key means something only to the app, and to a reader that asks for something by it.
    #[test]
    fn a_key_is_for_the_reader_and_not_in_the_text() {
        let mut scene = window((300, 300), || {
            let rows = vec![(4_711, "Ink".into()), (4_712, "Paper".into())];
            let weeks = Drawing::new("Weeks", |_, _| {}).shows(|| {
                vec![Drawn {
                    key: 4_713,
                    label: "Week 1".into(),
                    ..Drawn::default()
                }]
            });
            Column::new((
                FileTree::new(rows, State::new(vec![4_712]).binding()).key(4_714),
                weeks,
            ))
        });
        scene.focus(scene.id(4_714).unwrap()).unwrap();
        let s = describe(&mut scene);
        let keys: Vec<_> = s.nodes.iter().filter_map(|n| n.key).collect();
        assert_eq!(keys, [4_711, 4_712, 4_713]);
        assert!(matches!(&s.subject, Subject::Items { items, .. } if items[0].key == 4_712));
        let text = printed("Shop", "Orders", &s);
        assert!(text.head.contains("Paper") && text.contents.contains("Week 1"));
        assert!(!(text.head + &text.contents).contains("471"));
    }
    /// The numbers in a description count up. They must not count what is private.
    #[test]
    fn no_id_tells_how_much_is_private() {
        let ids = |s: &Snapshot| s.nodes.iter().map(|n| n.id).collect::<Vec<_>>();
        let told = |many: u64, more: u64| {
            let (count, late) = (State::new(many), State::new(false));
            let open = State::new(false);
            let (n, shown, now) = (count.clone(), late.clone(), open.clone());
            let mut scene = window((300, 300), move || {
                let texts = (0..n.get()).map(|i| Text::new("x").key(100 * n.get() + i));
                let inside = Row::new(Column::new(texts.collect::<Vec<_>>()));
                let mut all = vec![
                    Column::new(if now.get() {
                        Row::new(Text::new("Sums"))
                    } else {
                        inside.private()
                    }),
                    Button::new("Save", || {}),
                ];
                if shown.get() {
                    all.push(Button::new("Print", || {}));
                }
                Column::new(all)
            });
            let first = ids(&describe(&mut scene));
            count.set(more);
            describe(&mut scene);
            late.set(true);
            let second = ids(&describe(&mut scene));
            open.set(true);
            (first, second, ids(&describe(&mut scene)))
        };
        let few = told(0, 1);
        assert_eq!((few.0.len(), few.1.len(), few.2.len()), (5, 6, 7));
        assert_eq!(told(40, 3), few);
    }
    /// The part itself may be another element: another kind, another record in it or another key.
    #[test]
    fn a_private_part_does_not_tell_that_it_is_another() {
        let (a, b) = (State::new("a".to_owned()), State::new("b".to_owned()));
        let states: [Box<dyn Fn(bool) -> View>; 3] = [
            Box::new(|other| Text::status("Paid", if other { Status::Error } else { Status::Ok })),
            Box::new(move |other| TextEditor::new(if other { &b } else { &a }.binding())),
            Box::new(|other| Text::new("x").key(if other { 51 } else { 50 })),
        ];
        for (i, part) in states.into_iter().map(std::rc::Rc::new).enumerate() {
            let told = |change: bool| {
                let (other, late) = (State::new(false), State::new(false));
                let (now, shown, part) = (other.clone(), late.clone(), part.clone());
                let mut scene = window((300, 300), move || {
                    let mut all = vec![
                        part(now.get()).private(),
                        Text::new("Sum").private(),
                        Button::new("Save", || {}),
                    ];
                    if shown.get() {
                        all.push(Button::new("Print", || {}));
                    }
                    Column::new(all)
                });
                let first = describe(&mut scene);
                other.set(change);
                assert_eq!(describe(&mut scene), first, "{i}");
                late.set(true);
                describe(&mut scene)
            };
            assert_eq!(told(true), told(false), "{i}");
        }
        // Also if it is the whole window.
        let other = State::new(false);
        let now = other.clone();
        let mut scene = window((300, 300), move || {
            let kind = if now.get() { Status::Error } else { Status::Ok };
            Text::status("Paid", kind).private()
        });
        let first = describe(&mut scene);
        assert_eq!(first.nodes.len(), 2);
        other.set(true);
        assert_eq!(describe(&mut scene), first);
    }
    /// All that a person sees of a window: the picture, whether it is painted again, and the
    /// element with the focus.
    fn seen(scene: &mut Scene) -> (bool, Vec<u32>, Option<u64>) {
        let again = scene.update(360, 200, 1).unwrap();
        let mut pixels = vec![0; 360 * 200];
        let format = sumi_gfx::Format::Opaque;
        let mut c = kami::Canvas::new(&mut pixels, 360, 200, 360, 1, format).unwrap();
        scene.paint(&mut c, true).unwrap();
        let key = (1..10).find(|key| scene.id(*key).is_some_and(|id| Some(id) == scene.focused()));
        (again, pixels, key)
    }
    #[test]
    fn a_window_works_the_same_with_a_private_part() {
        // Which part has the focus at first: a drawing, or the one that asks for it.
        for (drawings, first) in [(true, 1), (false, 2)] {
            let build = |private: bool| {
                let texts = [1, 2, 3].map(|_| State::new("a".to_owned()));
                Scene::new(move |_| {
                    let field = |i: u64| {
                        let text = texts[i as usize - 2].binding();
                        TextEditor::new(text).key(i).autofocus(!drawings && i < 4)
                    };
                    let drawing = |i: u64| {
                        Drawing::new("Sums", |r, c| c.fill(r, kami::Color::rgba(9, 9, 9, 255)))
                            .key(i)
                            .on_key(|_, _, _| true)
                    };
                    let rows = (0..30).map(|i| Text::new(format!("Row {i}")));
                    let one = Column::new((drawing(1), field(2)));
                    Column::new((
                        if private { one.private() } else { one },
                        field(3),
                        drawing(5),
                        Scroll::new(rows.collect::<Vec<_>>()).key(6),
                        field(4),
                    ))
                })
            };
            let (mut open, mut private) = (build(false), build(true));
            let start = seen(&mut open);
            assert_eq!(start.2, Some(first));
            assert!(seen(&mut private) == start);
            // Tab, Shift+Tab, letters, the wheel, clicks and undoing, in an order by chance.
            let mut n = 7_u32;
            for step in 0..300 {
                n = n.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                let (what, x, y) = (n >> 16 & 7, (n >> 8) as i32 % 360, (n >> 12) as i32 % 200);
                let (x, y) = (x.abs(), y.abs());
                for s in [&mut open, &mut private] {
                    match what {
                        0 => s.key(0x2b, 0, false),
                        1 => s.key(0x2b, sumi_proto::screen::mods::SHIFT, false),
                        2 | 3 => drop(s.edit(Edit::Insert("b"))),
                        4 => s.wheel(x, y, 1).unwrap(),
                        5 => {
                            s.pointer(x, y, false, true).unwrap();
                            s.pointer(x, y, false, false).unwrap()
                        }
                        6 => drop(s.invoke(Command::Undo)),
                        _ => {}
                    }
                }
                if step % 5 == 0 {
                    describe(&mut private);
                }
                assert!(seen(&mut open) == seen(&mut private), "{step}");
            }
        }
    }
    #[test]
    fn becoming_private_and_open_again_changes_nothing_in_the_window() {
        let (record, note) = (State::new("a".to_owned()), State::new(String::new()));
        let private = State::new(true);
        let (inside, other, now) = (record.clone(), note.clone(), private.clone());
        let mut scene = window((360, 200), move || {
            let rows = (0..50).map(|i| Text::new(format!("Row {i}")).key(10 + i));
            let part = Column::new((
                TextEditor::new(inside.binding()).key(1),
                Password::new(2, "Pin"),
                Scroll::new(rows.collect::<Vec<_>>()).key(3),
            ));
            Column::new((
                TextEditor::new(other.binding()).key(4),
                if now.get() { part.private() } else { part },
            ))
        });
        let ids = |scene: &Scene| [1, 2, 3, 4, 10, 59].map(|key| scene.id(key).unwrap());
        let first = ids(&scene);
        scene.focus(first[0]).unwrap();
        scene.edit(Edit::Insert("b")).unwrap();
        scene.focus(first[1]).unwrap();
        scene.edit(Edit::Insert("7731")).unwrap();
        show(&mut scene, 1).unwrap();
        let r = scene.tree().bounds(first[2]).unwrap();
        scene.wheel(r.x + 5, r.y + 5, 5).unwrap();
        show(&mut scene, 1).unwrap();
        let down = top(&scene, 10);
        assert!(down < 0);
        let ticket = scene.work();
        scene.focus(first[3]).unwrap();
        for i in 1..=4 {
            private.set(i % 2 == 0);
            scene.edit(Edit::Insert("n")).unwrap();
            if i > 2 {
                describe(&mut scene);
            }
            show(&mut scene, 1).unwrap();
            assert_eq!((ids(&scene), scene.focused()), (first, Some(first[3])));
            assert_eq!((note.get().len(), top(&scene, 10)), (i, down));
        }
        let done = std::cell::Cell::new(false);
        assert!(scene.complete(ticket, || done.set(true)) && done.get());
        scene.focus(first[0]).unwrap();
        scene.invoke(Command::Undo).unwrap();
        assert_eq!(record.get(), "a");
        assert_eq!(scene.take_secret(first[1]).unwrap(), "7731");
    }
    #[test]
    fn a_drawing_leaves_room_for_the_rest_of_the_window() {
        for (many, given) in [(256, 256), (257, 256), (6_000, 256)] {
            let mut scene = window((300, 200), move || {
                Column::new((
                    Drawing::new("Weeks", |_, _| {}).shows(move || {
                        let part = |key| Drawn {
                            key,
                            label: format!("Week {key}"),
                            ..Drawn::default()
                        };
                        (0..many).map(part).collect()
                    }),
                    Text::new("Total 41"),
                ))
            });
            let s = describe(&mut scene);
            let parts = s.nodes.iter().filter(|n| n.role == Role::Item);
            assert_eq!(parts.count(), given);
            assert_eq!(node(&s, "Total 41").role, Role::Text);
            assert_eq!(s.cut_short, many > 256);
        }
    }
    #[test]
    fn a_scene_that_was_never_painted_describes_itself() {
        let name = State::new("a".to_owned());
        let value = name.clone();
        let mut scene = window((300, 200), move || Text::new(value.get()));
        assert_eq!(contents(&mut scene), "contents:\n  text \"a\"\n");
        // Also what changed since, and the next picture still knows that it has to be drawn.
        assert!(!scene.update(300, 200, 1).unwrap());
        name.set("b".into());
        assert_eq!(contents(&mut scene), "contents:\n  text \"b\"\n");
        assert!(scene.update(300, 200, 1).unwrap());
        assert!(!scene.update(300, 200, 1).unwrap());
        describe(&mut scene);
        assert!(!scene.update(300, 200, 1).unwrap());
        scene.close();
        assert!(matches!(scene.describe(WINDOW), Err(kami::Error::NoWindow)));
    }
    #[test]
    fn a_window_without_a_size_has_no_description() {
        let mut scene = Scene::new(|_| {
            let rows = (0..50).map(|i| Text::new(format!("Row {i}")));
            Column::new((
                Button::new("Save", || {}),
                Scroll::new(rows.collect::<Vec<_>>()).key(1).autofocus(true),
            ))
        });
        assert!(matches!(scene.describe(WINDOW), Err(kami::Error::NoWindow)));
        assert!(scene.update(300, 200, 1).unwrap());
        assert_eq!(scene.focused(), scene.id(1));
        assert_eq!(node(&describe(&mut scene), "Save").role, Role::Button);
    }
    #[test]
    fn nothing_is_described_unasked() {
        let asked = std::rc::Rc::new(std::cell::Cell::new(0));
        let title = State::new(0);
        let (count, now) = (asked.clone(), title.clone());
        let mut scene = Scene::new(move |_| {
            let count = count.clone();
            Column::new((
                Text::new(now.get().to_string()),
                Drawing::new("Weeks", |_, _| {}).shows(move || {
                    count.set(count.get() + 1);
                    vec![Drawn::default()]
                }),
            ))
        });
        for i in 0..100 {
            title.set(i);
            show(&mut scene, 1).unwrap();
        }
        assert_eq!(asked.get(), 0);
        assert_eq!(describe(&mut scene).nodes.len(), 5);
        assert_eq!(asked.get(), 1);
    }
    #[test]
    fn what_a_part_shows_is_only_for_a_drawing() {
        let mut scene = window((300, 200), || {
            Button::new("Save", || {}).shows(|| panic!("a button shows its label"))
        });
        assert_eq!(contents(&mut scene), "contents:\n  button \"Save\"\n");
    }

    fn text(key: u64, text: &str) -> Option<Selected> {
        Some(Selected::Text {
            key,
            total: text.len() as u64,
            text: text.into(),
        })
    }
    fn order(key: u64, name: &str) -> Item {
        Item {
            key,
            thing: Some(thing(name)),
            cells: vec![],
        }
    }
    fn method(name: &str, arguments: Vec<Type>) -> Method {
        Method {
            name: name.into(),
            arguments,
            result: Type::Unit,
            policy: Caller::Private,
        }
    }
    fn spec(id: &str, label: &str) -> Spec {
        Spec::new(Command::Custom(id.into()), label, Schema::None).unwrap()
    }
    /// As an app does it: a method, and a command of the same name that explains it.
    fn with_paid(build: impl Fn() -> View + 'static) -> App {
        let paid = spec("shop.paid", "Mark as paid");
        let paid = paid.explain("Marks the selected orders as paid.", Effect::Changes, true);
        App::new("Shop")
            .export(method("paid", vec![]), |_| None)
            .unwrap()
            .window("Orders", move |_| build())
            .command(paid.unwrap().exported("paid").unwrap())
            .unwrap()
    }
    fn paid() -> Command {
        Command::Custom("shop.paid".into())
    }
    fn click(scene: &mut Scene, key: u64) {
        let r = scene.tree().bounds(scene.id(key).unwrap()).unwrap();
        for down in [true, false] {
            scene.pointer(r.x + 5, r.y + 5, false, down).unwrap()
        }
    }

    #[test]
    fn scrolling_moving_and_focus_keep_the_revision() {
        let share = State::new(500);
        let at = share.clone();
        let name = State::new("North Paper".to_owned());
        let mut scene = window((360, 200), move || {
            let rows = (0..50).map(|i| (100 + i, format!("Order {i}")));
            let list = FileTree::new(rows.collect(), State::new(vec![101]).binding());
            let texts = (0..50).map(|i| Text::new(format!("Row {i}")));
            Column::new((
                TextEditor::new(name.binding()).key(1),
                Button::new("Save", || {}).key(2),
                Split::at(
                    (
                        list.key(3),
                        Scroll::new(texts.collect::<Vec<_>>()).key(4).label("Page"),
                    ),
                    at.binding(),
                )
                .key(5),
            ))
        });
        scene.focus(scene.id(3).unwrap()).unwrap();
        let first = describe(&mut scene);
        assert_eq!(first.revision, 1);
        let mut last = first.clone();
        for step in 0..8 {
            match step {
                0 | 1 => {
                    let r = scene.tree().bounds(scene.id(3 + step).unwrap()).unwrap();
                    scene.wheel(r.x + 5, r.y + 5, 5).unwrap()
                }
                2 => scene.wheel(300, 190, 500).unwrap(),
                3 => share.set(200),
                4 => drop(scene.update(500, 300, 1).unwrap()),
                5 => scene.focus(scene.id(1).unwrap()).unwrap(),
                6 => scene.edit(Edit::Move(Direction::Home, false)).unwrap(),
                _ => click(&mut scene, 2),
            }
            let now = describe(&mut scene);
            if step != 6 {
                assert_ne!(now, last, "{step} changed nothing");
            }
            assert_eq!(now.revision, 1, "{step}");
            last = now
        }
    }
    #[test]
    fn selection_content_and_commands_raise_it() {
        let name = State::new("a".to_owned());
        let picked = State::new(vec![1]);
        let sent = State::new(false);
        let open = State::new("2026".to_owned());
        let (field, rows, done, folder) =
            (name.clone(), picked.clone(), sent.clone(), open.clone());
        let mut app = with_paid(move || {
            let list = vec![(1, "Ink".into()), (2, "Paper".into())];
            let done = done.clone();
            Column::new((
                TextEditor::new(field.binding()).key(1),
                FileTree::new(list, rows.binding()).key(2),
                Checkbox::new("Sent", done.binding()),
            ))
            .on_command(paid(), move |_| !done.get(), |_| {})
            .open_thing(thing(&folder.get()))
        });
        let scene = app.scene().unwrap();
        scene.update(300, 300, 1).unwrap();
        scene.focus(scene.id(2).unwrap()).unwrap();
        let mut last = describe(scene).revision;
        for step in 0..7 {
            match step {
                0 => name.set("b".into()),
                1 => picked.set(vec![2]),
                2 => picked.set(vec![1, 2]),
                3 => picked.set(vec![]),
                4 => {
                    scene.focus(scene.id(1).unwrap()).unwrap();
                    scene.edit(Edit::SelectAll).unwrap()
                }
                // The checkbox and the command, at once.
                5 => sent.set(true),
                _ => open.set("2027".into()),
            }
            assert_eq!(describe(scene).revision, last + 1, "{step}");
            last += 1;
            assert_eq!(describe(scene).revision, last, "{step}");
        }
    }
    #[test]
    fn a_password_or_private_part_does_not_raise_it() {
        let (a, b) = (State::new("a".to_owned()), State::new("b".to_owned()));
        let what = State::new(0);
        let picked = State::new(vec![]);
        let (one, now, rows) = (a.clone(), what.clone(), picked.clone());
        let mut scene = window((360, 400), move || {
            let n = now.get();
            let status = Text::status("Paid", if n == 1 { Status::Error } else { Status::Ok });
            let editor = TextEditor::new(if n == 2 { &b } else { &one }.binding());
            let list = FileTree::new(vec![(1, "Margin".into())], rows.binding());
            let grown = (0..20 * u64::from(n == 4)).map(|_| Text::new("margin"));
            Column::new((
                Password::new(1, "Pin").describe(format!("{n}")),
                status.private(),
                editor.key(2).private(),
                Text::new("x").key(if n == 3 { 51 } else { 50 }).private(),
                Column::new((list.key(3), Column::new(grown.collect::<Vec<_>>()))).private(),
                Button::new("Save", || {}).key(4),
            ))
        });
        assert_eq!(describe(&mut scene).revision, 1);
        for i in [1, 2, 3, 4, 0] {
            what.set(i);
            assert_eq!(describe(&mut scene).revision, 1, "{i}");
        }
        picked.set(vec![1]);
        assert_eq!(describe(&mut scene).revision, 1);
        for key in [1, 2, 3, 4] {
            scene.focus(scene.id(key).unwrap()).unwrap();
            if key < 3 {
                for edit in [Edit::Insert("7731"), Edit::Preedit("x"), Edit::SelectAll] {
                    scene.edit(edit).unwrap();
                    assert_eq!(describe(&mut scene).revision, 1, "{key}");
                }
            }
            assert_eq!(describe(&mut scene).revision, 1, "{key}");
        }
        assert_eq!(a.get(), "a7731");
    }
    /// The subject stays what it was in the open part, whatever is done in the private one.
    #[test]
    fn a_selection_in_a_private_part_is_no_subject() {
        for open in [false, true] {
            let mut scene = window((360, 400), move || {
                let list = |key: u64, name: &str| {
                    let rows = vec![(1, name.to_owned())];
                    // The private one is the only one where something is selected, or is not.
                    let on = if open || key == 2 { vec![1] } else { vec![] };
                    let list = FileTree::new(rows, State::new(on).binding());
                    list.key(key).label("Lines")
                };
                let margin = State::new("41 percent".to_owned());
                let inside =
                    Column::new((list(2, "Margin"), TextEditor::new(margin.binding()).key(3)));
                Scroll::new(Column::new((list(1, "Ink"), inside.private())))
            });
            if open {
                scene.focus(scene.id(1).unwrap()).unwrap();
            }
            let before = describe(&mut scene);
            assert_eq!(before.subject != Subject::Nothing, open);
            for key in [2, 3, 2] {
                click(&mut scene, key);
                if key == 3 {
                    scene.edit(Edit::SelectAll).unwrap();
                }
                let s = describe(&mut scene);
                assert_eq!((&s.subject, s.revision), (&before.subject, 1), "{key}");
            }
            let all = format!("{:?}", describe(&mut scene));
            assert!(!all.contains("Margin") && !all.contains("41"));
        }
    }
    #[test]
    fn a_subject_that_names_a_hidden_node_is_dropped() {
        let says = State::new(None);
        let now = says.clone();
        let mut scene = window((360, 400), move || {
            let now = now.clone();
            let field =
                |key, text: &str| TextEditor::new(State::new(text.to_owned()).binding()).key(key);
            Column::new((
                Password::new(1, "Pin"),
                Column::new((field(2, "41"), field(9, "41")))
                    .key(3)
                    .private(),
                field(4, "North").autofocus(true),
                Row::new((field(5, "a"), field(9, "b"))),
            ))
            .subject(move || now.get())
        });
        scene.edit(Edit::SelectAll).unwrap();
        // Nothing from the app: Kami decides.
        let own = describe(&mut scene);
        assert!(matches!(&own.subject, Subject::Text { text, .. } if text == "North"));
        says.set(text(5, "margin"));
        let open = describe(&mut scene);
        assert!(matches!(&open.subject, Subject::Text { text, .. } if text == "margin"));
        // The password, what is in the private part, the part, one that is not there, and one
        // that is there twice. Kami's own choice does not come back either.
        for (i, key) in [1, 2, 3, 77, 9].into_iter().enumerate() {
            says.set(text(key, "margin"));
            let s = describe(&mut scene);
            assert_eq!(s.subject, Subject::Nothing, "{key}");
            assert!(!format!("{s:?}").contains("margin"));
            // Nor does the revision tell which it was, or that it changed.
            assert_eq!(s.revision, open.revision + 1, "{i}");
            says.set(text(key, "41"));
            assert_eq!(describe(&mut scene), s);
        }
    }
    /// The app says that it is nothing. So Kami does not look for something else either.
    #[test]
    fn an_empty_selection_of_the_app_is_no_subject() {
        let says = State::new(None);
        let now = says.clone();
        let mut scene = window((300, 200), move || {
            let now = now.clone();
            let field = TextEditor::new(State::new("North".to_owned()).binding());
            field.key(1).autofocus(true).subject(move || now.get())
        });
        scene.edit(Edit::SelectAll).unwrap();
        assert_ne!(describe(&mut scene).subject, Subject::Nothing);
        let items = Selected::Items {
            key: 1,
            total: 0,
            items: vec![],
        };
        for empty in [text(1, ""), Some(items)] {
            says.set(empty);
            assert_eq!(describe(&mut scene).subject, Subject::Nothing);
        }
        // This one could not be given. That is not the same as nothing.
        says.set(Some(Selected::Text {
            key: 1,
            total: 7,
            text: String::new(),
        }));
        assert_ne!(describe(&mut scene).subject, Subject::Nothing);
    }
    #[test]
    fn an_open_folder_stays_with_a_selection() {
        let picked = State::new(false);
        let now = picked.clone();
        let mut scene = window((300, 200), move || {
            let now = now.clone();
            let items = vec![order(2, "1042"), order(3, "1043")];
            FileTree::new(vec![(2, "a".into())], State::new(vec![]).binding())
                .key(1)
                .open_thing(Thing {
                    kind: "folder".into(),
                    name: "Orders 2026".into(),
                    ..Thing::default()
                })
                .subject(move || {
                    now.get().then(|| Selected::Items {
                        key: 1,
                        total: 5,
                        items: items.clone(),
                    })
                })
        });
        let head = |scene: &mut Scene| printed("Shop", "Orders", &describe(scene)).head;
        assert_eq!(
            head(&mut scene),
            "window \"Orders\" of app \"Shop\"\nopen: \"folder\" \"Orders 2026\"\n\
             selected: nothing\ncommands: none\n"
        );
        picked.set(true);
        assert_eq!(
            head(&mut scene),
            "window \"Orders\" of app \"Shop\"\nopen: \"folder\" \"Orders 2026\"\n\
             selected: 5 of 1\n  \"order\" \"1042\", type \"text/x-order\"\n  \
             \"order\" \"1043\", type \"text/x-order\"\n  (3 more not given)\ncommands: none\n"
        );
    }
    /// Only the root view speaks for the window.
    #[test]
    fn what_another_view_says_of_the_window_is_ignored() {
        let mut scene = window((300, 200), || {
            let field = TextEditor::new(State::new("a".to_owned()).binding()).key(1);
            Column::new(
                field
                    .open_thing(thing("1042"))
                    .subject(|| panic!("nobody may ask")),
            )
        });
        let s = describe(&mut scene);
        assert_eq!((s.open, s.subject), (None, Subject::Nothing));
    }
    #[test]
    fn a_command_that_is_not_exported_is_not_described() {
        let told = spec("shop.print", "Print").explain("Prints it.", Effect::Shows, false);
        let mut app = App::new("Shop")
            .export(method("print", vec![]), |_| None)
            .unwrap()
            .window("Orders", |_| Text::new("x"))
            .command(spec("shop.paid", "Mark as paid"))
            .unwrap()
            .command(told.unwrap())
            .unwrap();
        let scene = app.scene().unwrap();
        assert!(matches!(scene.describe(WINDOW), Err(kami::Error::NoWindow)));
        scene.update(300, 200, 1).unwrap();
        let s = describe(scene);
        assert_eq!((s.commands, s.more_commands), (vec![], 0));
        assert!(App::new("No window").scene().is_none());
    }
    #[test]
    fn an_exported_command_needs_its_method() {
        let told = |action: &str, names: &[&str]| {
            let id = format!("shop.{action}-{}", names.len());
            let first = spec(&id, "A").explain("Does it.", Effect::Shows, false);
            let first = first.unwrap().exported(action).unwrap();
            names
                .iter()
                .fold(first, |spec, n| spec.argument(n).unwrap())
        };
        let app = || {
            let many = vec![Type::Integer; 9];
            App::new("Shop")
                .export(method("rename", vec![Type::String]), |_| None)
                .unwrap()
                .export(method("many", many), |_| None)
                .unwrap()
                .window("Orders", |_| Text::new("x"))
        };
        let refused = |spec| app().command(spec).err() == Some(Reject::Invalid);
        assert!(refused(told("paid", &[])));
        assert!(refused(told("rename", &[])));
        assert!(refused(told("rename", &["name", "place"])));
        // A description has room for 8 arguments, so nobody could name all of these.
        let names = ["1", "2", "3", "4", "5", "6", "7", "8"];
        assert!(refused(told("many", &names)));
        assert!(!refused(told("rename", &["name"])));
        // For other arguments than these three a description has no word. An app cannot even have
        // such a method.
        for (kind, fits) in [
            (Type::String, true),
            (Type::Integer, true),
            (Type::Boolean, true),
            (Type::Unit, false),
            (Type::Document, false),
        ] {
            let app = App::new("Shop").export(method("send", vec![kind]), |_| None);
            let app = app.map(|app| app.window("Orders", |_| Text::new("x")));
            let app = app.and_then(|app| app.command(told("send", &["what"])));
            assert_eq!(app.is_ok(), fits, "{kind:?}");
        }
        // Of two commands for one action a reader could not tell which is meant.
        let again = spec("shop.again", "B").explain("Does it.", Effect::Shows, false);
        let again = again.unwrap().argument("name").unwrap().exported("rename");
        let one = app().command(told("rename", &["name"])).unwrap();
        assert_eq!(one.command(again.unwrap()).err(), Some(Reject::Invalid));
        // The method has to be there before.
        let late = App::new("Shop").window("Orders", |_| Text::new("x"));
        assert!(late.command(told("rename", &["name"])).is_err());
        // A window alone knows no methods.
        let mut scene = window((300, 200), || Text::new("x"));
        let alone = scene.register(told("rename", &["name"]));
        assert_eq!(alone, Err(Reject::Invalid));
        assert_eq!(scene.register(spec("shop.rename-1", "A")), Ok(()));
    }
    #[test]
    fn a_described_command_has_the_actions_name() {
        let kinds = vec![Type::String, Type::Integer, Type::Boolean];
        let rename = spec("shop.new-name", "Rename...")
            .explain("Gives the order another name.", Effect::Changes, true)
            .and_then(|s| s.exported("rename"))
            .and_then(|s| s.argument("name")?.argument("copies")?.argument("notify"));
        let trash = spec("shop.trash", "Delete").explain("Deletes it.", Effect::Deletes, false);
        let mut app = App::new("Shop")
            .export(method("rename", kinds), |_| None)
            .unwrap()
            .export(method("bin", vec![]), |_| None)
            .unwrap()
            .window("Orders", |_| Text::new("x"))
            .command(rename.unwrap())
            .unwrap()
            .command(trash.unwrap().exported("bin").unwrap())
            .unwrap();
        let scene = app.scene().unwrap();
        scene.update(300, 200, 1).unwrap();
        let s = describe(scene);
        let kinds: Vec<_> = s.commands[0].arguments.iter().map(|a| a.1).collect();
        use ArgumentKind::{Flag, Number, Text as Words};
        assert_eq!(kinds, [Words, Number, Flag]);
        assert_eq!(
            printed("Shop", "Orders", &s).head,
            "window \"Orders\" of app \"Shop\"\nselected: nothing\ncommands:\n  \
             \"rename\" \"Rename...\": changes, can be undone, needs text \"name\", \
             needs number \"copies\", needs yes or no \"notify\". \
             \"Gives the order another name.\"\n  \
             \"bin\" \"Delete\": deletes, cannot be undone. \"Deletes it.\"\n"
        );
    }
    /// Whether the command would do something now, which menus show too.
    #[test]
    fn a_command_is_possible_if_what_is_selected_takes_it() {
        let picked = State::new(vec![]);
        let rows = picked.clone();
        let mut app = with_paid(move || {
            let list = |rows: &State<Vec<u64>>| {
                let list = FileTree::new(vec![(1, "Ink".into())], rows.binding());
                list.on_command(paid(), |item| item.is_some(), |_| {})
            };
            Column::new((
                list(&rows).key(1),
                Button::new("Save", || {}).key(2),
                // Neither of these says that something could be done.
                list(&State::new(vec![1])).key(3).private(),
                Password::new(4, "Pin").on_command(paid(), |_| true, |_| {}),
            ))
        });
        let scene = app.scene().unwrap();
        scene.update(300, 400, 1).unwrap();
        let mut last = 1;
        for (selected, keys) in [
            (false, [1, 2, 3, 4]),
            (true, [1, 2, 3, 4]),
            (false, [4, 3, 2, 1]),
        ] {
            picked.set(if selected { vec![1] } else { vec![] });
            let first = describe(scene).revision;
            assert!(first >= last);
            for key in keys {
                scene.focus(scene.id(key).unwrap()).unwrap();
                let s = describe(scene);
                assert_eq!(s.commands[0].enabled, selected, "{key}");
                last = s.revision;
            }
            // Neither the subject nor a command follows the focus here.
            assert_eq!(last, first);
        }
        // One that no view takes is the app's own, and can always be asked for.
        let mut app = with_paid(|| Text::new("x"));
        let scene = app.scene().unwrap();
        scene.update(300, 400, 1).unwrap();
        assert!(describe(scene).commands[0].enabled);
    }
    /// The app may not say of a private part what can be done in it.
    #[test]
    fn a_command_that_only_a_private_part_takes_counts_as_possible() {
        let mut app = with_paid(|| {
            let part = Text::new("x").on_command(paid(), |_| panic!("nobody may ask"), |_| {});
            Column::new((Text::new("Order"), Column::new(part).private()))
        });
        let scene = app.scene().unwrap();
        scene.update(300, 200, 1).unwrap();
        assert!(describe(scene).commands[0].enabled);
    }
    /// Its no counts, although another view would do it.
    #[test]
    fn what_is_selected_decides_whether_a_command_is_possible() {
        for possible in [false, true] {
            let mut app = with_paid(move || {
                let list = FileTree::new(vec![(1, "Ink".into())], State::new(vec![1]).binding());
                let other = Text::new("x").on_command(paid(), move |_| !possible, |_| {});
                let list = list.on_command(paid(), move |_| possible, |_| {});
                Column::new((other, list.key(1)))
            });
            let scene = app.scene().unwrap();
            show_at(scene, (300, 200), 1).unwrap();
            // It is the only list, so this holds before it has had the focus too.
            assert_eq!(describe(scene).commands[0].enabled, possible);
            scene.focus(scene.id(1).unwrap()).unwrap();
            assert_eq!(describe(scene).commands[0].enabled, possible);
        }
    }
    /// Nothing is selected, so any view that can do it is enough.
    #[test]
    fn a_command_is_possible_if_any_view_can_do_it() {
        for (first, second) in [(true, false), (false, true), (false, false), (true, true)] {
            let mut app = with_paid(move || {
                let takes = |yes| Text::new("x").on_command(paid(), move |_| yes, |_| {});
                Column::new((takes(first), takes(second)))
            });
            let scene = app.scene().unwrap();
            scene.update(300, 200, 1).unwrap();
            let s = describe(scene);
            assert_eq!(s.commands[0].enabled, first || second);
        }
    }
    #[test]
    fn a_button_does_not_take_the_subject() {
        let mut scene = window((300, 300), || {
            let rows = vec![(1, "Ink".into()), (2, "Paper".into())];
            Column::new((
                FileTree::new(rows, State::new(vec![2]).binding())
                    .key(1)
                    .label("Orders"),
                Button::new("Save", || {}).key(2),
                Checkbox::new("Sent", State::new(false).binding()).key(3),
            ))
        });
        scene.focus(scene.id(1).unwrap()).unwrap();
        let before = describe(&mut scene).subject;
        let Subject::Items { total, items, .. } = &before else {
            panic!("no items")
        };
        assert_eq!((*total, items.len(), items[0].key), (1, 1, 2));
        assert_eq!(items[0].cells, [("Orders".into(), "Paper".into())]);
        for key in [2, 3] {
            click(&mut scene, key);
            assert_eq!(scene.focused(), scene.id(key));
            assert_eq!(describe(&mut scene).subject, before);
        }
    }
    #[test]
    fn a_private_drawing_still_gets_the_first_focus() {
        let mut scene = window((300, 200), || {
            let drawing = Drawing::new("Margins", |_, _| {}).on_key(|_, _, _| true);
            Column::new((Text::new("x"), drawing.key(1).private()))
        });
        assert!(scene.focused().is_some());
        assert_eq!(scene.focused(), scene.id(1));
        assert!(describe(&mut scene).nodes.iter().all(|n| !n.focused));
    }
    /// The same words mean something else in another order.
    #[test]
    fn swapped_elements_raise_the_revision_and_sorted_rows_do_not() {
        let (swap, sort) = (State::new(false), State::new(false));
        let (swapped, sorted) = (swap.clone(), sort.clone());
        let mut scene = window((300, 400), move || {
            let (a, b) = if swapped.get() { (2, 1) } else { (1, 2) };
            let name = |key| Text::new(if key == 1 { "A" } else { "B" }).key(key);
            let mut rows = vec![(1, "Ink".into()), (2, "Paper".into())];
            if sorted.get() {
                rows.reverse()
            }
            Column::new((
                Text::new("To delete").key(3),
                name(a),
                Text::new("To keep").key(4),
                name(b),
                FileTree::new(rows, State::new(vec![]).binding()).key(5),
            ))
        });
        assert_eq!(describe(&mut scene).revision, 1);
        sort.set(true);
        assert_eq!(describe(&mut scene).revision, 1);
        swap.set(true);
        assert_eq!(describe(&mut scene).revision, 2);
    }
    #[test]
    fn another_word_that_reads_the_same_raises_the_revision() {
        for by_app in [false, true] {
            let note = State::new("ink and ink".to_owned());
            let mut scene = window((300, 200), move || {
                let field = TextEditor::new(note.binding()).key(1).autofocus(true);
                Column::new(field).subject(move || if by_app { text(1, "ink") } else { None })
            });
            let mut select = |first: bool| {
                use Direction::{End, Home, Left, Right};
                let from = if first { Home } else { End };
                scene.edit(Edit::Move(from, false)).unwrap();
                for _ in 0..3 {
                    let to = if first { Right } else { Left };
                    scene.edit(Edit::Move(to, true)).unwrap()
                }
                let s = describe(&mut scene);
                assert!(matches!(s.subject, Subject::Text { total: 3, .. }));
                s.revision
            };
            assert_eq!(select(true), 1);
            assert_eq!(select(false), 2, "{by_app}");
        }
    }
    /// Two orders are selected, then a sentence in the note beside them.
    #[test]
    fn this_is_where_the_person_selected_later() {
        let note = State::new("Pay soon.".to_owned());
        let search = State::new("ink".to_owned());
        let title = State::new("a".to_owned());
        let shown = title.clone();
        let mut scene = window((300, 400), move || {
            let rows = vec![(1, "Ink".into()), (2, "Paper".into())];
            Column::new((
                Text::new(shown.get()),
                FileTree::new(rows, State::new(vec![1, 2]).binding()).key(1),
                TextEditor::new(note.binding()).key(2),
                TextEditor::new(search.binding()).key(3),
                Password::new(4, "Pin"),
                Column::new(Button::new("x", || {}).key(5)).key(6).private(),
            ))
        });
        let is_text = |scene: &mut Scene| match describe(scene).subject {
            Subject::Text { text, .. } => {
                assert_eq!(text, "Pay soon.");
                true
            }
            Subject::Items { total, .. } => {
                assert_eq!(total, 2);
                false
            }
            Subject::Nothing => panic!("nothing is selected"),
        };
        scene.focus(scene.id(1).unwrap()).unwrap();
        assert!(!is_text(&mut scene));
        scene.focus(scene.id(2).unwrap()).unwrap();
        // The person has selected nothing here yet.
        assert!(!is_text(&mut scene));
        scene.edit(Edit::SelectAll).unwrap();
        assert!(is_text(&mut scene));
        // Which of them was later stays, also when the window is built again.
        scene.focus(scene.id(4).unwrap()).unwrap();
        title.set("b".into());
        assert!(is_text(&mut scene));
        scene.focus(scene.id(1).unwrap()).unwrap();
        scene.focus(scene.id(5).unwrap()).unwrap();
        title.set("c".into());
        assert!(!is_text(&mut scene));
        // Typing in the field for searching leaves the orders selected.
        scene.focus(scene.id(3).unwrap()).unwrap();
        scene.edit(Edit::Insert("p")).unwrap();
        assert!(!is_text(&mut scene));
    }
    struct Papers;
    impl kami::table::Rows for Papers {
        fn len(&self) -> usize {
            3
        }
        fn version(&self) -> kami::table::Version {
            thread_local!(static ONE: kami::table::Version = kami::table::Version::new());
            ONE.with(|version| *version)
        }
        fn key(&self, at: usize) -> u64 {
            1 + at as u64
        }
        fn row(&self, _: usize) -> kami::table::RowData {
            Default::default()
        }
    }
    /// Who comes back to a page sees the rows selected there, whatever has the focus.
    #[test]
    fn a_selection_is_this_without_the_focus_if_it_is_the_only_one() {
        // The row that is selected in each of two lists and a private one, 0 for none, which list
        // has the focus, and the row that is "this".
        for (picked, focus, expected) in [
            ([1, 0, 0], None, Some(1)),
            ([0, 2, 0], None, Some(2)),
            ([1, 2, 0], None, None),
            ([1, 2, 0], Some(2), Some(2)),
            ([1, 2, 0], Some(1), Some(1)),
            // The focus is on one where nothing is selected.
            ([1, 0, 0], Some(2), Some(1)),
            ([0, 0, 0], Some(1), None),
            // Nobody may hear of the private one, so it does not count as another either.
            ([0, 0, 3], None, None),
            ([1, 0, 3], None, Some(1)),
            ([1, 0, 3], Some(3), Some(1)),
        ] {
            for table in [false, true] {
                let mut scene = window((300, 600), move || {
                    let list = |at: usize| {
                        let on = Some(picked[at]).filter(|row| *row != 0).into_iter();
                        let list = if table && at == 0 {
                            let picked = State::new(kami::table::Picked {
                                keys: on.collect(),
                                ..Default::default()
                            });
                            let columns = vec![TableColumn::new(1, "Paper")];
                            Table::new(columns, std::rc::Rc::new(Papers), picked.binding())
                        } else {
                            let rows = (1..=3).map(|row| (row, format!("Paper {row}")));
                            FileTree::new(rows.collect(), State::new(on.collect()).binding())
                        };
                        list.key(1 + at as u64)
                    };
                    let go = Button::new("Go", || {}).key(9).autofocus(true);
                    Column::new((go, list(0), list(1), Column::new(list(2)).private()))
                });
                if let Some(key) = focus {
                    scene.focus(scene.id(key).unwrap()).unwrap();
                }
                // Afterwards it is the one that last had the focus.
                for _ in 0..2 {
                    let this = match describe(&mut scene).subject {
                        Subject::Items { items, .. } => Some(items[0].key),
                        _ => None,
                    };
                    assert_eq!(this, expected, "{picked:?} {focus:?} {table}");
                    scene.focus(scene.id(9).unwrap()).unwrap()
                }
            }
        }
    }
    /// Nobody may be told "this" of rows that the person never had on the screen.
    #[test]
    fn a_list_that_was_never_seen_is_not_this() {
        // Where the list is: below 60 texts, or squeezed to nothing.
        for squeezed in [false, true] {
            // Whether another list with a selected row is in view.
            for other in [false, true] {
                let mut app = with_paid(move || {
                    let list = |name: &str, key| {
                        let rows = vec![(key, name.to_owned())];
                        let list = FileTree::new(rows, State::new(vec![key]).binding());
                        // What is selected in either cannot be paid, but the button could do it.
                        list.key(key).on_command(paid(), |_| false, |_| {})
                    };
                    let mut all = vec![Text::new("x").on_command(paid(), |_| true, |_| {})];
                    if other {
                        all.push(list("Ink", 2))
                    }
                    let texts = (0..60).map(|_| Text::new("x"));
                    if squeezed {
                        all.extend(texts);
                        all.push(list("Paper", 1))
                    } else {
                        let texts: Vec<_> = texts.collect();
                        let inside = (Column::new(texts), list("Paper", 1));
                        all.push(Scroll::new(inside).key(3).grow(1));
                    }
                    Column::new(all)
                });
                let scene = app.scene().unwrap();
                show_at(scene, (300, 300), 1).unwrap();
                let this = |scene: &mut Scene| {
                    let s = describe(scene);
                    let key = match s.subject {
                        Subject::Items { items, .. } => Some(items[0].key),
                        _ => None,
                    };
                    assert_eq!(s.commands[0].enabled, key.is_none());
                    key
                };
                let r = scene.tree().bounds(scene.id(1).unwrap()).unwrap();
                assert!(r.w == 0 || r.h == 0, "{squeezed}: {r:?}");
                // It does not make two of the one in view either.
                let before = other.then_some(2);
                assert_eq!(this(scene), before, "{squeezed} {other}");
                if squeezed {
                    continue;
                }
                // Asking does not show it. It counts once it was in a picture, and then there can be
                // two, wherever they are scrolled to.
                let area = scene.id(3).unwrap();
                scene.focus(area).unwrap();
                scene.key(kami::keys::END, 0, false);
                assert_eq!(this(scene), before, "{other}");
                show_at(scene, (300, 300), 1).unwrap();
                let seen = (!other).then_some(1);
                assert_eq!(this(scene), seen, "{other}");
                scene.key(kami::keys::HOME, 0, false);
                show_at(scene, (300, 300), 1).unwrap();
                assert_eq!(this(scene), seen, "{other}");
                // The focus tells which one is meant.
                scene.focus(scene.id(1).unwrap()).unwrap();
                assert_eq!(this(scene), Some(1), "{other}");
            }
        }
    }
    /// The answer to a request names the revision, so that must not go up while nothing changes.
    #[test]
    fn scrolling_sizes_and_private_parts_do_not_change_this() {
        let list = |name: &str| {
            FileTree::new(vec![(1, name.to_owned())], State::new(vec![1]).binding()).label(name)
        };
        // Notes that nobody hears of push the list out of the window and let it come back.
        let notes = State::new(1);
        let many = notes.clone();
        let mut scene = window((300, 200), move || {
            let notes = (0..many.get()).map(|_| Text::new("margin"));
            Column::new((
                Column::new(notes.collect::<Vec<_>>()).private(),
                list("Ink").key(1),
            ))
        });
        let before = describe(&mut scene);
        assert!(matches!(before.subject, Subject::Items { .. }));
        for many in [40, 1, 40] {
            notes.set(many);
            show_at(&mut scene, (300, 200), 1).unwrap();
            let r = scene.tree().bounds(scene.id(1).unwrap()).unwrap();
            assert_eq!(r.h == 0, many == 40);
            let now = describe(&mut scene);
            assert_eq!((now.revision, &now.subject), (1, &before.subject), "{many}");
        }
        // Two lists that are never in view together.
        let mut scene = window((300, 200), move || {
            let texts = (0..60).map(|_| Text::new("x"));
            Scroll::new((
                list("Ink"),
                Column::new(texts.collect::<Vec<_>>()),
                list("Paper"),
            ))
            .key(1)
        });
        let first = describe(&mut scene);
        assert!(matches!(first.subject, Subject::Items { .. }));
        scene.focus(scene.id(1).unwrap()).unwrap();
        // The second one comes into view for the first time. After that nothing changes it.
        for (key, height) in [
            (kami::keys::END, 200),
            (kami::keys::HOME, 200),
            (kami::keys::HOME, 9_000),
            (kami::keys::END, 60),
        ] {
            scene.key(key, 0, false);
            show_at(&mut scene, (300, height), 1).unwrap();
            let now = describe(&mut scene);
            assert_eq!(
                (now.revision, now.subject),
                (2, Subject::Nothing),
                "{height}"
            );
        }
    }
    /// Who leaves a page and comes back sees another list, though it has the same rows.
    #[test]
    fn a_page_that_comes_back_was_not_seen_yet() {
        let page = State::new(1);
        let open = page.clone();
        let mut scene = window((300, 200), move || {
            let rows = FileTree::new(vec![(1, "Ink".into())], State::new(vec![1]).binding());
            if open.get() == 1 {
                rows.key(1)
            } else {
                Text::new("Notes").key(2)
            }
        });
        let this = |scene: &mut Scene| matches!(describe(scene).subject, Subject::Items { .. });
        assert!(this(&mut scene));
        for (number, shown) in [(2, false), (1, true)] {
            page.set(number);
            assert!(!this(&mut scene), "{number}");
            show_at(&mut scene, (300, 200), 1).unwrap();
            assert_eq!(this(&mut scene), shown, "{number}");
        }
    }
    #[test]
    fn a_list_that_moves_into_another_container_was_not_seen_yet() {
        let place = State::new(1);
        let now = place.clone();
        let mut scene = window((300, 200), move || {
            let ink = || FileTree::new(vec![(1, "Ink".into())], State::new(vec![1]).binding());
            let half = |n| Column::new(Vec::from_iter((now.get() == n).then(|| ink().key(1))));
            Row::new((half(1).key(2), half(2).key(3)))
        });
        let before = describe(&mut scene);
        assert!(matches!(before.subject, Subject::Items { .. }));
        place.set(2);
        let moved = describe(&mut scene);
        assert_eq!((moved.revision, moved.subject), (2, Subject::Nothing));
        show_at(&mut scene, (300, 200), 1).unwrap();
        let after = describe(&mut scene);
        assert_eq!(after.revision, 3);
        let nodes = [&before, &after].map(|s| match &s.subject {
            Subject::Items { node, items, .. } => (*node, items[0].key),
            other => panic!("{other:?}"),
        });
        assert!(nodes[0].0 != nodes[1].0 && nodes[0].1 == nodes[1].1);
    }
    /// What happens in a private part or a password can move a list that nobody saw yet into view.
    /// Then the list is told, once, and no more than that.
    #[test]
    fn what_is_private_can_bring_a_list_into_its_first_picture() {
        const SIZE: (u32, u32) = (300, 200);
        let list = || {
            let rows = vec![(1, "Ink".to_owned())];
            FileTree::new(rows, State::new(vec![1]).binding()).key(1)
        };
        // `change` brings it into view with `true`, and out of view with `false`.
        let check = |scene: &mut Scene, hidden: &str, change: &dyn Fn(&mut Scene, bool)| {
            let before = describe(scene);
            assert_eq!(before.subject, Subject::Nothing);
            change(scene, true);
            // Not before a person sees it.
            let now = describe(scene);
            assert_eq!(
                (now.revision, now.subject),
                (before.revision, Subject::Nothing)
            );
            for (at, into) in [true, false, true, true].into_iter().enumerate() {
                if at > 0 {
                    change(scene, into)
                }
                show_at(scene, SIZE, 1).unwrap();
                let r = scene.tree().bounds(scene.id(1).unwrap()).unwrap();
                assert_eq!(r.h > 0, into, "{hidden} {at}");
                let now = describe(scene);
                assert_eq!(now.revision, before.revision + 1, "{hidden} {at}");
                let Subject::Items { items, .. } = &now.subject else {
                    panic!("{hidden} {at}: {:?}", now.subject)
                };
                assert_eq!(items[0].key, 1);
                assert_eq!(now.nodes.len(), before.nodes.len() + usize::from(into));
                assert!(!format!("{now:?}").contains(hidden));
                assert!(!contents(scene).contains(hidden))
            }
        };

        let notes = State::new(40);
        let many = notes.clone();
        let mut scene = window(SIZE, move || {
            let notes = (0..many.get()).map(|_| Text::new("margin"));
            Column::new((Column::new(notes.collect::<Vec<_>>()).private(), list()))
        });
        check(&mut scene, "margin", &|_, into| {
            notes.set(if into { 1 } else { 40 })
        });

        // The list comes when the person has already scrolled away from the password.
        let loaded = State::new(false);
        let there = loaded.clone();
        let mut scene = window(SIZE, move || {
            let mut all = vec![Password::new(9, "Portal password").key(2)];
            all.extend(there.get().then(list));
            all.extend((0..60).map(|_| Text::new("x")));
            Scroll::new(all).key(3)
        });
        let area = |scene: &mut Scene| {
            let r = scene.tree().bounds(scene.id(3).unwrap()).unwrap();
            scene.wheel(r.x + 9, r.y + 9, 9_000).unwrap()
        };
        scene.focus(scene.id(2).unwrap()).unwrap();
        area(&mut scene);
        loaded.set(true);
        show_at(&mut scene, SIZE, 1).unwrap();
        check(&mut scene, "swordfish", &|scene, into| {
            if into {
                scene.edit(Edit::Insert("swordfish")).unwrap()
            } else {
                area(scene)
            }
        });
    }
    /// The person selected a text and then went to a list where nothing is selected.
    #[test]
    fn a_text_goes_before_the_rows_of_a_list_that_had_no_focus() {
        let mut scene = window((300, 400), || {
            let list = |on| FileTree::new(vec![(1, "Ink".into())], State::new(on).binding());
            let name = State::new("North".to_owned());
            Column::new((
                TextEditor::new(name.binding()).key(1),
                list(vec![1]),
                list(vec![]).key(2),
            ))
        });
        scene.focus(scene.id(1).unwrap()).unwrap();
        scene.edit(Edit::SelectAll).unwrap();
        for key in [1, 2] {
            scene.focus(scene.id(key).unwrap()).unwrap();
            let this = describe(&mut scene).subject;
            assert!(matches!(this, Subject::Text { .. }), "{key}")
        }
    }
    /// Seeing a window is not reading all that is in it.
    #[test]
    fn a_field_tells_what_the_person_scrolled_to() {
        let text = "Ink for order 1042, and glue for the one that comes after it";
        let note = State::new(text.to_owned());
        let mut scene = window((160, 100), move || {
            TextEditor::new(note.binding())
                .label("Note")
                .autofocus(true)
        });
        // It opens with the caret at the end.
        for (key, start, end) in [
            (None, false, true),
            (Some(kami::keys::HOME), true, false),
            (Some(kami::keys::END), false, true),
        ] {
            if let Some(key) = key {
                scene.key(key, 0, false)
            }
            let s = describe(&mut scene);
            let field = node(&s, "Note");
            let said = field.value.as_deref().unwrap();
            // A sign says that something is missing before it.
            let given = said.strip_prefix('…');
            assert_eq!(given.is_none(), start);
            let given = given.unwrap_or(said);
            assert!(!given.is_empty());
            assert_eq!(
                (text.starts_with(given), text.ends_with(given)),
                (start, end)
            );
            assert_eq!(given.len() as u64 + field.more, text.len() as u64);
            assert_eq!(s.revision, 1);
            let line = format!(
                "field \"Note\": \"{said}\", focused, {} bytes more",
                field.more
            );
            assert!(contents(&mut scene).contains(&line), "{line}");
        }
    }
    /// The same for a text that wraps. No reader is told where the lines end on the screen.
    #[test]
    fn a_paragraph_tells_the_lines_that_the_person_scrolled_to() {
        let text: String = (1040..1080)
            .map(|n| format!("Order {n} is paid.\n"))
            .collect();
        let whole = text.clone();
        let mut scene = window((200, 100), move || {
            Scroll::new(Paragraph::new(&*whole).label("Answer")).autofocus(true)
        });
        for (key, start, end) in [
            (kami::keys::HOME, true, false),
            (kami::keys::DOWN, false, false),
            (kami::keys::END, false, true),
        ] {
            scene.key(key, 0, false);
            let s = describe(&mut scene);
            let n = node(&s, "Answer");
            let said = n.value.as_deref().unwrap();
            assert!((3..9).contains(&said.lines().count()), "{said}");
            // A sign stands for the lines above.
            let given = said.strip_prefix('…');
            assert_eq!(given.is_none(), start);
            let given = given.unwrap_or(said);
            assert_eq!(
                (text.starts_with(given), text.ends_with(given)),
                (start, end)
            );
            assert_eq!(given.len() as u64 + n.more, text.len() as u64);
            assert_eq!(s.revision, 1);
            let said = kami::semantics::quoted(said);
            let line = format!("text \"Answer\": {said}, {} bytes more", n.more);
            assert!(contents(&mut scene).contains(&line), "{line}");
        }
    }
    /// The name of a row around choices is the question that they answer.
    #[test]
    fn choices_stand_under_their_question() {
        let by = State::new(1);
        let mut scene = window((300, 200), move || {
            let choice = |name, id| Radio::new(name, id, by.binding());
            let choices = Row::new((choice("Paper", 1), choice("Card", 2)));
            Column::new((Text::new("Print on"), choices.label("Print on")))
        });
        assert_eq!(
            contents(&mut scene),
            "contents:\n  text \"Print on\"\n  group \"Print on\"\n    \
             choice \"Paper\", on\n    choice \"Card\", off\n"
        );
        // The name is for readers, and is not shown.
        let drawn = show(&mut scene, 1).unwrap().0;
        assert_eq!(drawn.iter().filter(|text| *text == "Print on").count(), 1);
    }
    #[test]
    fn what_the_description_shows_can_be_clicked() {
        use kami::keys::CTRL;
        let picked = State::new(kami::table::Picked::default());
        let rows = picked.clone();
        let mut scene = window((300, 300), move || {
            let columns = vec![TableColumn::new(1, "Paper")];
            let below: Vec<_> = (0..20).map(|_| Text::new("x")).collect();
            Column::new((
                Table::new(columns, std::rc::Rc::new(Papers), rows.binding()),
                Scroll::new((Column::new(below), Button::new("Go", || {}))).grow(1),
            ))
        });
        for scale in [1, 2] {
            scene.update(300, 300, scale).unwrap();
            let row = |s: &Snapshot, key| {
                let mut rows = s.nodes.iter().filter(|n| n.role == Role::Row);
                rows.find(|n| n.key == Some(key)).unwrap().clone()
            };
            let s = describe(&mut scene);
            scene.click(&row(&s, 2), 0).unwrap();
            assert_eq!(picked.get().keys, [2].into(), "{scale}");
            let s = describe(&mut scene);
            scene.click(&row(&s, 1), CTRL).unwrap();
            assert_eq!(picked.get().keys, [1, 2].into(), "{scale}");
        }
        // It is below what can be seen, and a click does not scroll.
        let s = describe(&mut scene);
        assert!(scene.click(node(&s, "Go"), 0).is_err());
    }
    #[test]
    fn the_subject_is_asked_for_only_on_request() {
        let asked = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = asked.clone();
        let mut scene = window((300, 200), move || {
            let count = count.clone();
            let field = TextEditor::new(State::new("a".to_owned()).binding());
            field.key(1).autofocus(true).subject(move || {
                count.set(count.get() + 1);
                None
            })
        });
        scene.edit(Edit::Insert("b")).unwrap();
        scene.update(400, 200, 1).unwrap();
        assert_eq!(asked.get(), 0);
        describe(&mut scene);
        assert_eq!(asked.get(), 1);
    }
    #[test]
    fn a_private_window_says_nothing_of_itself_as_a_whole() {
        let mut app = with_paid(|| {
            let field = TextEditor::new(State::new("41 percent".to_owned()).binding());
            Column::new(field.key(1))
                .private()
                .open_thing(thing("1042"))
                .subject(|| panic!("nobody may ask"))
                .on_command(paid(), |_| panic!("nobody may ask"), |_| {})
        });
        let scene = app.scene().unwrap();
        scene.update(300, 200, 1).unwrap();
        scene.focus(scene.id(1).unwrap()).unwrap();
        scene.edit(Edit::SelectAll).unwrap();
        let s = describe(scene);
        assert_eq!((s.open, s.subject), (None, Subject::Nothing));
        assert_eq!(
            (s.commands, s.more_commands, s.cut_short),
            (vec![], 0, false)
        );
    }
    /// The numbers that the subject and a request use are those of the nodes, not of the app.
    #[test]
    fn a_request_finds_the_element_by_its_number() {
        let mut scene = window((300, 200), || {
            Column::new((
                Column::new(Text::new("41 percent")).private(),
                Button::new("Save", || {}).key(5),
            ))
        });
        let s = describe(&mut scene);
        let save = node(&s, "Save").id;
        assert_ne!(Some(save), scene.id(5));
        for action in [PRESS, FOCUS] {
            assert!(s.validate(s.request(save, action).unwrap()).is_ok());
        }
    }
}
/// Two questions beside each other. A press on the answer that is given already changes no state, so
/// no new window puts right what it did to the other one.
#[test]
fn a_choice_leaves_the_other_groups_alone() -> kami::Result<()> {
    for mouse in [false, true] {
        let (on, by) = (State::new(1), State::new(4));
        let mut scene = Scene::new(move |_| {
            Row::new((
                Radio::new("Paper", 1, on.binding()).key(1),
                Radio::new("Card", 2, on.binding()).key(2),
                Radio::new("Post", 3, by.binding()).key(3),
                Radio::new("Courier", 4, by.binding()).key(4),
            ))
        });
        scene.update(400, 200, 1)?;
        let chosen = |scene: &Scene| {
            [1, 2, 3, 4].map(|key| scene.tree().checked(scene.id(key).unwrap()).unwrap())
        };
        let press = |scene: &mut Scene, key| {
            let id = scene.id(key).unwrap();
            if mouse {
                let r = scene.tree().bounds(id).unwrap();
                scene.pointer(r.x + 5, r.y + 5, false, true)?;
                scene.pointer(r.x + 5, r.y + 5, false, false)
            } else {
                scene.focus(id)?;
                scene.key(0x2c, 0, false); // Space
                Ok(())
            }
        };
        press(&mut scene, 1)?;
        assert_eq!(chosen(&scene), [true, false, false, true]);
        press(&mut scene, 2)?;
        scene.update(400, 200, 1)?;
        assert_eq!(chosen(&scene), [false, true, false, true]);
    }
    Ok(())
}
