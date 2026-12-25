//! What a person sees of an element: whether it stands out from what is around it, and where it ends.
use super::{scrolling::*, *};
use crate::table::{Column, Picked, RowData, Rows, Sort, Version};
use sumi_gfx::{
    Canvas, Color, Format,
    appearance::Rgb,
    text::{self, Text},
};

/// With this size of the letters, and this language.
fn dressed(font: u8, language: &str) -> Rc<Snapshot> {
    let mut a = Appearance::new(1);
    let mono = font + 1;
    a.update(
        1,
        2,
        &format!("font={font}\nmono={mono}\nlocale={language}"),
    )
    .unwrap();
    a.snapshot()
}
/// Each size of the letters, each scale, and both directions.
fn every_look(mut check: impl FnMut(&Rc<Snapshot>, u8)) {
    for font in 10..=18 {
        for language in ["en", "ar"] {
            for scale in [1, 2] {
                check(&dressed(font, language), scale)
            }
        }
    }
}
struct Picture {
    px: Vec<u32>,
    wide: i32,
    scale: i32,
}
impl Picture {
    fn of(t: &Tree, s: &Snapshot, scale: u8, active: bool) -> Self {
        let k = u32::from(scale);
        let (w, h) = (t.viewport.w * k, t.viewport.h * k);
        let mut px = vec![0; (w * h) as usize];
        let mut c = Canvas::new(&mut px, w, h, w as usize, scale, Format::Opaque).unwrap();
        t.paint(&mut c, &mut Text::default(), s, active, |_, _, _| {})
            .unwrap();
        Self {
            px,
            wide: w as i32,
            scale: k as i32,
        }
    }
    /// The colour at a point of the layout.
    fn at(&self, x: i32, y: i32) -> u32 {
        self.px[(y * self.scale * self.wide + x * self.scale) as usize] & 0xffffff
    }
    /// The columns of this place where something has another colour than its first pixel.
    fn marked(&self, r: Rect) -> Vec<i32> {
        let empty = self.at(r.x, r.y);
        (r.x..r.x + r.w as i32)
            .filter(|x| (r.y..r.y + r.h as i32).any(|y| self.at(*x, y) != empty))
            .collect()
    }
}
fn colour(c: Rgb) -> u32 {
    Color::rgb(c).premultiplied() & 0xffffff
}
/// How well one colour can be told from another, from 1 to 21, as in the WCAG.
fn contrast(a: u32, b: u32) -> f64 {
    let light = |c: u32| {
        let part = |shift: u32| {
            let v = f64::from(c >> shift & 255) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * part(16) + 0.7152 * part(8) + 0.0722 * part(0) + 0.05
    };
    let (a, b) = (light(a), light(b));
    a.max(b) / a.min(b)
}
/// The left side of the box or the ring of this element.
fn mark(r: Rect, s: &Snapshot) -> i32 {
    if s.locale.rtl() {
        r.x + r.w as i32 - 14
    } else {
        r.x
    }
}

#[test]
fn the_whole_ring_of_a_radio_button_is_seen() {
    every_look(|s, scale| {
        for state in ["empty", "chosen", "focus", "off", "pressed", "behind"] {
            let mut t = Tree::new(1, Kind::Column).unwrap();
            let one = Node::new(2, Kind::Radio).label("Card");
            t.add(1, one.checked(state == "chosen")).unwrap();
            t.layout(200, 60, scale, s).unwrap();
            let r = t.bounds(2).unwrap();
            let (x, y) = (mark(r, s), r.y + r.h as i32 / 2 - 7);
            match state {
                "focus" => t.focus(2).unwrap(),
                "off" => t.enable(2, false).unwrap(),
                "pressed" => t.press(x + 7, y + 7),
                _ => (),
            }
            let p = Picture::of(&t, s, scale, state != "behind");
            // Beside the point of a chosen one.
            let inside = p.at(x + 7, y + 2);
            let outside = colour(s.theme.face);
            // Paint that is poured in does not run out.
            let seen = |c| contrast(c, inside).min(contrast(c, outside)) >= 3.0;
            let mut wet = vec![(x + 7, y + 2)];
            let mut next = 0;
            while let Some(&(at, down)) = wet.get(next) {
                let within = (x + 1..x + 13).contains(&at) && (y + 1..y + 13).contains(&down);
                assert!(within, "{state}, {scale}: it runs out at {at}, {down}");
                for (a, b) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    let to = (at + a, down + b);
                    if !wet.contains(&to) && !seen(p.at(to.0, to.1)) {
                        wet.push(to)
                    }
                }
                next += 1
            }
            assert!(wet.len() > 60, "{state}: {}", wet.len());
        }
    })
}
/// They belong together, and none is a button.
#[test]
fn choices_in_a_column_stand_close() {
    every_look(|s, scale| {
        let mut t = Tree::new(1, Kind::Column).unwrap();
        let kinds = [
            Kind::Checkbox,
            Kind::Radio,
            Kind::Checkbox,
            Kind::Button,
            Kind::Button,
        ];
        for (id, kind) in (2..).zip(kinds) {
            t.add(1, Node::new(id, kind).label("Name")).unwrap()
        }
        t.layout(500, 400, scale, s).unwrap();
        let step = |id| t.bounds(id + 1).unwrap().y - t.bounds(id).unwrap().y;
        let line = t.basis.unwrap().style.line_height();
        for id in [2, 3] {
            assert_eq!(step(id) as u32, line + 2 + u32::from(s.theme.spacing));
            assert!(step(id) < step(5));
            // The box has room, too.
            assert!(t.bounds(id).unwrap().h >= 14)
        }
    });
}
#[test]
fn the_frame_of_the_focus_is_tight_around_a_box_and_its_label() {
    every_look(|s, scale| {
        for kind in [Kind::Checkbox, Kind::Radio] {
            let gap = i32::from(s.theme.spacing);
            // Beside others it is as wide as it asks for. In a column it is as wide as that.
            let frame = |parent, high| {
                let mut t = Tree::new(1, parent).unwrap();
                let one = Node::new(2, kind).label("Send the invoice");
                t.add(1, one.min(0, high)).unwrap();
                t.add(1, Node::new(3, Kind::Label).label("x").grow(1))
                    .unwrap();
                t.layout(500, 150, scale, s).unwrap();
                t.focus(2).unwrap();
                let p = Picture::of(&t, s, scale, true);
                let line = colour(s.theme.outline);
                let r = t.bounds(2).unwrap();
                let middle = r.y + r.h as i32 / 2;
                // The first line up and down from beside the text, and its ends.
                let inside = if s.locale.rtl() {
                    r.x + r.w as i32 - 16
                } else {
                    r.x + 16
                };
                let top = (0..middle)
                    .rev()
                    .find(|y| p.at(inside, *y) == line)
                    .unwrap();
                let bottom = (middle..150).find(|y| p.at(inside, *y) == line).unwrap();
                let ends: Vec<i32> = (0..500).filter(|x| p.at(*x, top) == line).collect();
                // The place where a click counts is still all of it.
                let click = [r.x, r.x + r.w as i32 - 1].map(|x| t.hit(x, middle));
                assert_eq!(click, [Some(2); 2]);
                let texts = Rect::new(ends[1], top + 1, ends.len() as u32 - 2, 1);
                let texts = Rect::new(texts.x, texts.y, texts.w, (bottom - top - 1) as u32);
                (
                    r,
                    ends.len() as i32,
                    bottom + 1 - top,
                    p.marked(texts),
                    ends[0],
                )
            };
            let (row, wide, high, _, _) = frame(Kind::Row, 0);
            assert_eq!(wide, row.w as i32);
            let (column, w, h, texts, left) = frame(Kind::Column, 0);
            assert_eq!((column.w, w, h), (500, wide, high));
            // Its two sides are as far from what is in it as beside others.
            let (first, last) = (texts[0] - left, left + w - texts[texts.len() - 1]);
            let (start, end) = if s.locale.rtl() {
                (last, first)
            } else {
                (first, last)
            };
            assert!(start <= 2 && end <= 4 * gap + 3, "{kind:?}: {start}, {end}");
            // Also in a high place.
            assert_eq!(frame(Kind::Column, 80).2, high);
        }
    })
}
/// One row, with nothing in it.
struct Bare(Version);
impl Rows for Bare {
    fn len(&self) -> usize {
        1
    }
    fn version(&self) -> Version {
        self.0
    }
    fn key(&self, _: usize) -> Id {
        1
    }
    fn row(&self, _: usize) -> RowData {
        RowData::default()
    }
}
/// The header of a table with a column of this width: which columns of the picture its name takes, and
/// which ones the arrow, from the place of the column on. And the name as it is drawn.
fn header(s: &Snapshot, scale: u8, width: u16, end: bool, sorted: bool) -> (Vec<i32>, String) {
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(2, Kind::Table).grow(1)).unwrap();
    let column = |key, name: &str| Column {
        width,
        grow: 0,
        end,
        sorts: true,
        ..Column::new(key, name)
    };
    let sort = Sort {
        column: if sorted { 1 } else { 2 },
        down: false,
    };
    let columns = vec![column(1, "Total"), column(2, "Date")];
    let rows = Rc::new(Bare(Version::new()));
    t.table(2, columns, rows, Picked::default(), Some(sort))
        .unwrap();
    t.layout(400, 100, scale, s).unwrap();
    let p = Picture::of(&t, s, scale, true);
    let n = &t.nodes[&2];
    let place = n.head_place(n.table.as_ref().unwrap().places[0]);
    let inside = Rect::new(place.x + 1, place.y + 1, place.w - 2, place.h - 2);
    let marked = p.marked(inside).iter().map(|x| x - place.x).collect();
    let name = t.drawn().into_iter().find(|text| text.starts_with('T'));
    (marked, name.unwrap_or_default())
}
#[test]
fn the_arrow_stands_beside_the_name_and_does_not_move_it() {
    every_look(|s, scale| {
        for end in [false, true] {
            let (name, _) = header(s, scale, 150, end, false);
            let (both, _) = header(s, scale, 150, end, true);
            let arrow: Vec<i32> = both.iter().copied().filter(|x| !name.contains(x)).collect();
            assert!(
                name.iter().all(|x| both.contains(x)),
                "{end}: the name moves"
            );
            // Where the reading goes on, for each column.
            let (first, last) = (arrow[0], arrow[arrow.len() - 1]);
            let gap = if s.locale.rtl() {
                name[0] - last
            } else {
                first - name[name.len() - 1]
            };
            let wanted = i32::from(s.theme.spacing);
            assert!((wanted..wanted + 5).contains(&gap), "{end}: {gap} away");
            assert_eq!(last - first, 6);
        }
    })
}
#[test]
fn a_name_is_cut_only_where_the_arrow_needs_the_room() {
    for s in [english(), arabic()] {
        for end in [false, true] {
            let (mut whole, mut cut) = (0, 0);
            for width in 12..100 {
                let (name, plain) = header(&s, 1, width, end, false);
                let (both, sorted) = header(&s, 1, width, end, true);
                // Without the arrow a name has the whole column.
                let room = u32::from(width) - 2 * u32::from(s.theme.spacing);
                let fits = |room| {
                    let line = text::layout("Total", text::Face::Ui, s.theme.ui_size, 1).unwrap();
                    line.width() <= room
                };
                assert_eq!(plain == "Total", fits(room), "{width}");
                let left = room.saturating_sub(7 + u32::from(s.theme.spacing));
                assert_eq!(sorted == "Total", fits(left), "{width}");
                if sorted == "Total" {
                    whole += 1;
                    assert!(name.iter().all(|x| both.contains(x)), "{width}");
                } else if plain == "Total" {
                    // It is cut at its end then, and starts where it did.
                    cut += 1;
                    let start = |seen: &[i32]| {
                        if s.locale.rtl() {
                            seen[seen.len() - 1]
                        } else {
                            seen[0]
                        }
                    };
                    // Another letter is at the right then, with other room beside it.
                    let off = (start(&name) - start(&both)).abs();
                    assert!(off <= if s.locale.rtl() { 2 } else { 0 }, "{width}: {off}")
                }
            }
            assert!(whole > 20 && cut > 5);
        }
    }
}

#[test]
fn a_selection_is_paler_in_a_field_without_the_focus() {
    every_look(|s, scale| {
        let mut t = Tree::new(1, Kind::Column).unwrap();
        t.add(1, Node::new(2, Kind::Field).label("Name")).unwrap();
        t.add(1, Node::new(3, Kind::Button).label("Send")).unwrap();
        t.set_value(2, "Harbour Books").unwrap();
        t.layout(300, 100, scale, s).unwrap();
        t.focus(2).unwrap();
        t.edit(Edit::SelectAll).unwrap();
        let r = t.bounds(2).unwrap();
        // Above the first letter, inside the line of the text.
        let x = if s.locale.rtl() {
            r.x + 20
        } else {
            r.x + i32::from(s.theme.spacing) + 1
        };
        let behind = |t: &Tree, active| {
            let p = Picture::of(t, s, scale, active);
            p.at(x, r.y + i32::from(s.theme.spacing) + 1)
        };
        let paper = colour(s.theme.paper);
        let focused = behind(&t, true);
        let window = behind(&t, false);
        t.focus(3).unwrap();
        let other = behind(&t, true);
        assert_eq!(window, other);
        assert!(contrast(focused, paper) > contrast(other, paper) + 0.1);
        assert!(contrast(other, paper) > 1.25);
        for behind in [focused, other] {
            assert!(contrast(behind, colour(s.theme.ink)) >= 4.5)
        }
    })
}
/// The place of a field in a wide window, below a table and beside nothing.
fn field(s: &Snapshot, scale: u8, wide: u32, one: Node) -> (Tree, Rect) {
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(3, Kind::List).min(0, 40)).unwrap();
    t.add(1, Node::new(4, Kind::Row)).unwrap();
    t.add(4, one).unwrap();
    t.layout(wide, 200, scale, s).unwrap();
    assert_eq!(t.bounds(3).unwrap().w, wide, "a list has all of the width");
    let r = t.bounds(2).unwrap();
    (t, r)
}
#[test]
fn a_field_is_no_wider_than_a_line_that_is_easy_to_read() {
    every_look(|s, scale| {
        for kind in [Kind::Field, Kind::Secret] {
            let one = || Node::new(2, kind).label("Name");
            let (mut t, r) = field(s, scale, 3_000, one());
            t.set_value(2, &"n".repeat(60)).unwrap();
            // Sixty letters and the caret behind them, and not many more.
            let (inner, at) = edit::place(r, s.theme.spacing.into(), 0);
            let cell = text::layout("n", text::Face::Mono, s.theme.mono_size, scale).unwrap();
            let all = (cell.width() * 60).div_ceil(scale.into());
            assert_eq!(inner.w, all + 1);
            assert_eq!(edit::place(r, s.theme.spacing.into(), all as i32).1, at);
            // It starts where the others do.
            let start = if s.locale.rtl() {
                3_000 - r.w as i32
            } else {
                0
            };
            assert_eq!(r.x, start);
            // With less room it has all of that, and an app can ask for all of it.
            assert_eq!(field(s, scale, 200, one()).1.w, 200);
            assert_eq!(field(s, scale, 3_000, one().grow(1)).1.w, 3_000);
            assert_eq!(field(s, scale, 3_000, one().min(2_000, 0)).1.w, 2_000);
        }
    })
}
#[test]
fn what_is_beside_a_field_stays_where_it_is() {
    for s in [english(), arabic()] {
        let mut t = Tree::new(1, Kind::Grid(2)).unwrap();
        for id in [2, 4] {
            t.add(1, Node::new(id, Kind::Field).label("Name")).unwrap();
            let long = "A long text that makes this column wide enough ".repeat(3);
            t.add(1, Node::new(id + 1, Kind::Label).label(&long))
                .unwrap();
        }
        t.add(1, Node::new(6, Kind::Label).label(&"M".repeat(100)))
            .unwrap();
        t.layout(3_000, 200, 1, &s).unwrap();
        let place = |id| t.bounds(id).unwrap();
        assert!(place(2).w < 600 && place(6).w > 1_000);
        assert_eq!((place(3).x, place(3).w), (place(5).x, place(5).w));
        let beside = if s.locale.rtl() {
            place(6).x - (place(3).x + place(3).w as i32)
        } else {
            place(3).x - (place(6).x + place(6).w as i32)
        };
        assert_eq!(beside, i32::from(s.theme.spacing));
    }
}
