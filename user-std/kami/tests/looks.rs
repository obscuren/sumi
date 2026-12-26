//! What an app can say about how its elements look, as in a panel at the top of the desktop.
use kami::{Canvas, Color, Format, Rect, keys, prelude::*};
use sumi_gfx::appearance::{Rgb, Theme};

const SIZE: (u32, u32) = (400, 200);

struct Shown {
    scene: Scene,
    pixels: Vec<u32>,
}
impl Shown {
    fn new(view: impl Fn() -> View + 'static) -> Self {
        let mut shown = Self {
            scene: Scene::new(move |_| view()),
            pixels: Vec::new(),
        };
        shown.draw();
        shown
    }
    fn draw(&mut self) {
        let (w, h) = SIZE;
        self.scene.update(w, h, 1).unwrap();
        self.pixels = vec![0; (w * h) as usize];
        let mut canvas =
            Canvas::new(&mut self.pixels, w, h, w as usize, 1, Format::Opaque).unwrap();
        self.scene.paint(&mut canvas, true).unwrap()
    }
    fn at(&self, x: i32, y: i32) -> u32 {
        self.pixels[(y * SIZE.0 as i32 + x) as usize] & 0xFF_FFFF
    }
    fn place(&self, key: u64) -> Rect {
        let id = self.scene.id(key).unwrap();
        self.scene.tree().bounds(id).unwrap()
    }
    /// How many dots of this place are not of this colour.
    fn dots(&self, r: Rect, ground: u32) -> usize {
        let all =
            (r.y..r.y + r.h as i32).flat_map(|y| (r.x..r.x + r.w as i32).map(move |x| (x, y)));
        all.filter(|&(x, y)| self.at(x, y) != ground).count()
    }
    fn click(&mut self, x: i32, y: i32) {
        self.scene.pointer(x, y, false, true).unwrap();
        self.scene.pointer(x, y, false, false).unwrap();
        self.draw()
    }
}
fn colour(of: fn(&Theme) -> Rgb) -> u32 {
    let mut pixel = [0; 1];
    let mut canvas = Canvas::new(&mut pixel, 1, 1, 1, 1, Format::Opaque).unwrap();
    canvas.fill(Rect::new(0, 0, 1, 1), Color::rgb(of(&Theme::SYSTEM)));
    pixel[0] & 0xFF_FFFF
}

#[test]
fn a_container_paints_its_ground_behind_all_in_it() {
    let shown = Shown::new(|| {
        let field = TextEditor::new(State::new(String::new()).binding());
        let well = Row::new(field.quiet().grow(1).key(2)).ground(Ground::Well);
        let all = (
            Text::new("").grow(1).key(1),
            well.grow(0).least(0, 38).key(3),
        );
        Column::new(all).ground(Ground::Sheet)
    });
    let (sheet, well) = (colour(|t| t.sheet), colour(|t| t.well));
    assert_ne!(sheet, well);
    assert_eq!((shown.at(0, 0), shown.at(200, 100)), (sheet, sheet));
    let r = shown.place(3);
    assert_eq!((r.h, shown.at(r.x + 200, r.y + 19)), (38, well));
    // The box is sunken, and the field in it has no ground of its own.
    assert_eq!(shown.at(r.x + 200, r.y), colour(|t| t.shadow));
    let field = shown.place(2);
    assert_eq!(shown.at(field.x + 200, field.y + 5), well);
}

#[test]
fn strong_and_dim_texts_look_so_wherever_the_same_words_stand() {
    let shown = Shown::new(|| {
        let text = |key| Text::new("Orders").key(key);
        Column::new((text(1), text(2).strong(), text(3).dim(), text(4))).grow(0)
    });
    let face = colour(|t| t.face);
    let ink = [1, 2, 3, 4].map(|key| shown.dots(shown.place(key), face));
    // The bold one is not taken for the others, nor they for it.
    assert_eq!(ink[0], ink[3]);
    assert!(ink[1] > ink[0], "{ink:?}");
    let darkest = |key| {
        let r = shown.place(key);
        let dots =
            (r.y..r.y + r.h as i32).flat_map(|y| (r.x..r.x + r.w as i32).map(move |x| (x, y)));
        dots.map(|(x, y)| shown.at(x, y) & 0xFF).min().unwrap()
    };
    assert!(darkest(3) > darkest(1));
}

#[test]
fn a_quiet_button_is_a_text_until_it_is_pressed_and_opens_its_menu() {
    let mut shown = Shown::new(|| {
        let name = Button::menu("Kokoro", |menu| menu.command(Command::Find));
        let plain = Button::new("Kokoro", || {}).quiet().key(2);
        // A menu is for what has the focus.
        let field = TextEditor::new(State::new(String::new()).binding()).autofocus(true);
        Column::new((Row::new((name.quiet().key(1), plain)).grow(0), field))
            .on_command(Command::Find, |_| true, |_| {})
            .ground(Ground::Sheet)
    });
    let sheet = colour(|t| t.sheet);
    let (menu, plain) = (shown.place(1), shown.place(2));
    assert_eq!(
        (shown.at(menu.x, menu.y), shown.at(plain.x, plain.y)),
        (sheet, sheet)
    );
    // The arrow is behind the name, and a click on it counts.
    assert_eq!(menu.w, plain.w + 16);
    let arrow = (menu.x + menu.w as i32 - 12, menu.y + menu.h as i32 / 2);
    assert_ne!(shown.at(arrow.0, arrow.1), sheet);
    shown.click(arrow.0, arrow.1);
    assert_eq!(shown.scene.menu_rows().len(), 1);
}

#[test]
fn a_click_in_a_quiet_list_leaves_the_keys_where_they_are() {
    for quiet in [true, false] {
        let picked = State::new(vec![2]);
        let chosen = picked.clone();
        let typed = State::new(String::new());
        let mut shown = Shown::new(move || {
            let rows = vec![(1, "First".to_string()), (2, "Second".to_string())];
            let list = FileTree::new(rows, chosen.binding()).key(1);
            let list = if quiet { list.quiet() } else { list };
            let field = TextEditor::new(typed.binding()).autofocus(true).key(2);
            Column::new((list, field.grow(0)))
        });
        let list = shown.place(1);
        let first = if quiet { list.h as i32 - 42 } else { 14 };
        shown.click(list.x + 20, list.y + first);
        assert_eq!(picked.get(), [1]);
        let has = shown.scene.id(if quiet { 2 } else { 1 });
        assert_eq!(shown.scene.focused(), has, "{quiet}");
        // The keys can go there all the same.
        shown.scene.focus(shown.scene.id(1).unwrap()).unwrap();
        assert_eq!(shown.scene.focused(), shown.scene.id(1));
    }
}

#[test]
fn a_quiet_list_has_its_rows_at_the_end_and_shows_the_picked_one() {
    let rows = State::new(vec![(1, "First".to_string()), (2, "x".repeat(200))]);
    let picked = State::new(vec![2]);
    let (its, chosen) = (rows.clone(), picked.clone());
    let mut shown = Shown::new(move || {
        let list = FileTree::new(its.get(), chosen.binding()).quiet();
        Column::new(list.key(1)).ground(Ground::Sheet)
    });
    let (sheet, face) = (colour(|t| t.sheet), colour(|t| t.face));
    // Nothing above the two rows, and the last one ends with the list.
    assert_eq!(shown.dots(Rect::new(0, 0, SIZE.0, 100), sheet), 0);
    assert_eq!(shown.at(2, 198), face);
    // The long name does not get to the edge.
    assert_eq!(shown.dots(Rect::new(390, 172, 10, 28), face), 0);
    let first = (100..200).find(|y| shown.at(2, *y) == face).unwrap() - 10;
    shown.click(20, first);
    assert_eq!(picked.get(), [1]);
    // A new one that is picked comes into view, though the person was elsewhere.
    rows.update(|all| all.extend((3..40).map(|id| (id, format!("Question {id}")))));
    shown.draw();
    picked.set(vec![39]);
    shown.draw();
    assert_eq!(shown.at(2, 198), face);
    // The person looks elsewhere first.
    shown.scene.wheel(20, 150, -1).unwrap();
    shown.draw();
    assert!((0..200).all(|y| shown.at(2, y) != face));
    picked.set(vec![5]);
    shown.draw();
    assert!((0..200).any(|y| shown.at(2, y) == face));
}

#[test]
fn a_text_that_becomes_strong_gets_its_room() {
    let strong = State::new(false);
    let its = strong.clone();
    let mut shown = Shown::new(move || {
        let text = Text::new("Many orders of this month").key(1);
        let text = if its.get() { text.strong() } else { text };
        Row::new((text.grow(0), Text::new("|").key(2)))
    });
    let plain = shown.place(1).w;
    strong.set(true);
    shown.draw();
    assert!(shown.place(1).w > plain);
    strong.set(false);
    shown.draw();
    assert_eq!(shown.place(1).w, plain);
}

#[test]
fn a_quiet_area_has_a_short_text_at_its_end() {
    let text = State::new("One line".to_string());
    let its = text.clone();
    let mut shown = Shown::new(move || {
        let words = Paragraph::new(its.get()).key(2);
        Column::new(Scroll::new(words).quiet().follow_end(true).key(1))
    });
    let bottom = |shown: &Shown| {
        let r = shown.place(2);
        r.y + r.h as i32
    };
    assert_eq!(bottom(&shown), 200);
    text.set("line\n".repeat(50));
    shown.draw();
    assert_eq!((bottom(&shown), shown.place(2).y), (200, 0));
}

#[test]
fn a_hint_is_there_until_something_is_typed() {
    let text = State::new(String::new());
    let its = text.clone();
    let mut shown = Shown::new(move || {
        let field = TextEditor::new(its.binding()).label("Question");
        field.hint("Ask about your windows").autofocus(true).key(1)
    });
    let says = |shown: &Shown| {
        let drawn = shown.scene.tree().drawn();
        drawn.iter().any(|its| its == "Ask about your windows")
    };
    assert!(says(&shown));
    shown.scene.commit_text("a");
    shown.draw();
    assert!(!says(&shown) && text.get() == "a");
    shown.scene.key(keys::BACKSPACE, 0, false);
    shown.draw();
    assert!(says(&shown));
    // It is no text of the field.
    assert_eq!(text.get(), "");
}

#[test]
fn a_match_shows_its_name_and_what_it_is_and_leaves_the_keys_in_the_field() {
    let (words, opened) = (State::new(String::new()), State::new(0));
    let (typed, opens) = (words.clone(), opened.clone());
    let mut shown = Shown::new(move || {
        let row = |key, name: &str, marked| {
            let opens = opens.clone();
            let row = Match::new(name, "App", marked, move || opens.set(key));
            row.key(key).least(0, 32)
        };
        let field = TextEditor::new(typed.binding()).autofocus(true).key(1);
        let long = "A name that is much longer than there is room for in this window ".repeat(3);
        let rows = (field, row(2, &long, false), row(3, "Terminal", true));
        Column::new(rows).ground(Ground::Sheet).grow(0)
    });
    let (sheet, mark) = (colour(|t| t.sheet), colour(|t| t.title));
    let (long, marked) = (shown.place(2), shown.place(3));
    assert_eq!((long.h, marked.h, marked.w), (32, 32, SIZE.0));
    assert_eq!(shown.at(marked.x + 200, marked.y + 1), mark);
    assert_eq!(shown.at(long.x + 1, long.y + 1), sheet);
    // Whatever a name says, what it is stands behind it, with some room between them.
    let end = |r: Rect, wide| Rect::new(r.x + r.w as i32 - wide, r.y + 1, wide as u32, r.h - 2);
    assert!(shown.dots(end(long, 40), sheet) > 20 && shown.dots(end(marked, 40), mark) > 20);
    assert_eq!(
        shown.dots(
            Rect {
                w: 6,
                ..end(long, 46)
            },
            sheet
        ),
        0
    );
    // A click opens it, and Tab does not stop there.
    let field = shown.scene.id(1);
    shown.click(long.x + 50, long.y + 16);
    assert_eq!((opened.get(), shown.scene.focused()), (2, field));
    for modifiers in [0, keys::SHIFT] {
        shown.scene.key(keys::TAB, modifiers, false);
        assert_eq!(shown.scene.focused(), field);
    }
    shown.scene.commit_text("te");
    assert_eq!(words.get(), "te");
}

#[test]
fn a_field_can_have_all_its_words_selected_for_the_next_ones() {
    let (words, times) = (State::new("How many?".to_owned()), State::new(0));
    let (typed, asked) = (words.clone(), times.clone());
    let mut shown = Shown::new(move || {
        let field = TextEditor::new(typed.binding()).autofocus(true);
        field.selected_anew(asked.get())
    });
    shown.scene.commit_text(" ");
    times.set(1);
    shown.draw();
    shown.draw();
    for letter in ["t", "e"] {
        shown.scene.commit_text(letter);
        shown.draw();
    }
    assert_eq!(words.get(), "te");
}
