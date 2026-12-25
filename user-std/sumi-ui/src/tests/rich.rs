//! Code, lists and large letters in a paragraph.
use super::{
    scrolling::{arabic, english},
    *,
};
use crate::{
    flow::{INSIDE, LIMIT},
    rich::Parts,
};
use sumi_gfx::text::{Face, OPEN_LINES, Set, layout};
use unicode_segmentation::UnicodeSegmentation;

const TEXT: Id = 3;
type Spans = Vec<(Range<usize>, Style)>;

/// A scroll area with a text, and a field below it.
fn window(text: &str, spans: &[(Range<usize>, Style)]) -> Tree {
    around(
        Node::new(TEXT, Kind::Paragraph)
            .text(text.into())
            .spans(spans.into()),
    )
}
fn around(node: Node) -> Tree {
    let mut t = Tree::new(1, Kind::Column).unwrap();
    t.add(1, Node::new(2, Kind::Scroll).grow(1)).unwrap();
    t.add(2, node).unwrap();
    t.add(1, Node::new(4, Kind::Field).label("Field")).unwrap();
    t
}
fn next(old: &mut Tree, mut t: Tree) -> Tree {
    t.retain_controls(old);
    t.adopt(old);
    t
}
fn show(t: &mut Tree, (w, h): (u32, u32), scale: u8, s: &Snapshot) -> Vec<String> {
    t.layout(w, h, scale, s).unwrap();
    super::paint(t, s, scale, true);
    let mut drawn = t.drawn();
    drawn.retain(|text| text != "Field");
    drawn
}
/// Where the letter at this place is, in points: its left side and the top of its line.
fn place_of(t: &Tree, at: usize) -> (i32, i32) {
    let r = t.nodes[&TEXT].rect;
    let found = (r.y..r.y + r.h as i32).find_map(|y| {
        let across = r.x..r.x + r.w as i32;
        let mut over = across.filter(|x| t.text_at(TEXT, *x, y).is_some_and(|on| on.is_over(at)));
        over.next().map(|x| (x, y))
    });
    found.unwrap_or_else(|| panic!("byte {at} is not in view"))
}
/// The spans of the words between the signs of this test: `[code]`, `{block}` and `<item>`.
fn read(text: &str) -> (String, Spans) {
    let (mut plain, mut spans, mut open) = (String::new(), Spans::new(), Vec::new());
    for c in text.chars() {
        let style = match c {
            '[' => Style::Code,
            '{' => Style::Block,
            '<' => Style::Item,
            ']' | '}' | '>' => {
                let at: usize = open.pop().unwrap();
                spans[at].0.end = plain.len();
                continue;
            }
            _ => {
                plain.push(c);
                continue;
            }
        };
        open.push(spans.len());
        spans.push((plain.len()..plain.len(), style));
    }
    (plain, spans)
}

#[test]
fn a_code_block_keeps_its_spaces() {
    let s = english();
    let text = "Run  this:\nfor a\n    b   c  \n\nend  \nand  wait  \n";
    let end = text.find("\nand").unwrap();
    let spans = [(11..end, Style::Block)];
    let lines = show(&mut window(text, &spans), (300, 200), 1, &s);
    // Behind a line of words the spaces are not drawn, as ever.
    let all = [
        "Run  this:",
        "for a",
        "    b   c  ",
        "",
        "end  ",
        "and  wait",
    ];
    assert_eq!(lines, all);
    // Within a line of words they are not drawn there, either.
    let code = [(2..5, Style::Code)];
    assert_eq!(
        show(&mut window("a b  ", &code), (300, 200), 1, &s),
        ["a b"]
    );
    // Too long a line goes on at the next letter, and with a space if that is the next one.
    let code = "abcdefgh ijkl    mnop";
    let mut t = window(code, &[(0..code.len(), Style::Block)]);
    for w in [40, 60, 100, 200] {
        let lines = show(&mut t, (w, 300), 1, &s);
        assert_eq!(lines.concat(), code);
        let long = lines[0].len();
        assert!(lines.iter().rev().skip(1).all(|line| line.len() == long));
        assert!(w == 200 || lines.len() > 1, "{lines:?}")
    }
    // Every letter is equally wide there, and stands in its column.
    show(&mut t, (300, 300), 1, &s);
    let column = |at| place_of(&t, at).0;
    let cell = column(1) - column(0);
    for at in 0..code.len() {
        assert_eq!(column(at), column(0) + at as i32 * cell)
    }
}
#[test]
fn a_list_line_is_indented() {
    let s = english();
    let words = "one two three four five six seven eight nine ten";
    let (text, spans) = read(&format!(
        "Before\n<{words}>\n  <{words}>\n<12. {words}>\nAfter"
    ));
    let mut t = window(&text, &spans);
    let lines = show(&mut t, (160, 600), 1, &s);
    // Only the items without a number get a sign.
    assert_eq!(lines.iter().filter(|line| *line == "- ").count(), 2);
    let item = |at: usize| (spans[at].0.start, spans[at].0.end);
    let left = |at| place_of(&t, at).0;
    let wide = |text: &str| {
        let line = layout(text, Face::Ui, s.theme.ui_size, 1).unwrap();
        line.width() as i32
    };
    for (item, before) in [(item(0), "- "), (item(1), "  - "), (item(2), "")] {
        // All its lines begin where its words do.
        let words = item.0 + if before.is_empty() { 4 } else { 0 };
        let mut lines = Vec::new();
        // No letter is over a space at the end of a line.
        for at in (words..item.1).filter(|at| &text[*at..*at + 1] != " ") {
            let place = place_of(&t, at);
            if lines
                .last()
                .is_none_or(|last: &(i32, i32)| last.1 != place.1)
            {
                lines.push(place)
            }
        }
        assert!(lines.len() > 1);
        assert!(
            lines.iter().all(|line| (line.0 - lines[0].0).abs() <= 1),
            "{lines:?}"
        );
        let before = if before.is_empty() { "12. " } else { before };
        assert!(
            (lines[0].0 - wide(before)).abs() <= 2,
            "{lines:?}, {before:?}"
        )
    }
    assert_eq!(left(0), 0);
    assert_eq!(left(text.len() - 5), 0)
}
#[test]
fn spans_that_do_not_fit_are_ignored() {
    let s = english();
    let text = "Zwölf e\u{301}toiles\n- are here";
    let plain = show(&mut window(text, &[]), (200, 200), 1, &s);
    let end = text.len();
    let inside = text.find('ö').unwrap() + 1;
    #[allow(clippy::reversed_empty_ranges)]
    let odd = [
        0..end + 1,
        end + 1..end + 2,
        0..usize::MAX,
        usize::MAX..usize::MAX,
        5..2,
        usize::MAX..0,
        0..inside,
        inside..end,
    ];
    let pixels = |t: &mut Tree| {
        t.layout(200, 200, 1, &s).unwrap();
        super::paint(t, &s, 1, true)
    };
    let look = pixels(&mut window(text, &[]));
    for style in [Style::Code, Style::Block, Style::Item] {
        for range in &odd {
            let mut t = window(text, &[(range.clone(), style)]);
            assert_eq!(show(&mut t, (200, 200), 1, &s), plain);
            assert!(pixels(&mut t) == look, "{range:?}")
        }
        // An item begins a line. In the middle of one there is no place for its sign.
        let mut t = window(text, &[(1..4, Style::Item)]);
        assert!(pixels(&mut t) == look)
    }
    // The ones around it count all the same.
    let good = (0..2, Style::Code);
    let without = look;
    let look = pixels(&mut window(text, std::slice::from_ref(&good)));
    assert!(look != without);
    for range in odd {
        for style in [Style::Code, Style::Block, Style::Item] {
            let bad = (range.clone(), style);
            for spans in [vec![bad.clone(), good.clone()], vec![good.clone(), bad]] {
                assert!(pixels(&mut window(text, &spans)) == look, "{spans:?}")
            }
        }
    }
    // Of two that cross the first one counts, and so it does of two in the wrong order.
    let look = pixels(&mut window(text, &[(2..8, Style::Block)]));
    assert!(look != without);
    for other in [7..12, 0..5] {
        let spans = [(2..8, Style::Block), (other, Style::Code)];
        assert!(pixels(&mut window(text, &spans)) == look)
    }
}
#[test]
fn a_copy_across_styles_is_the_plain_text() {
    let (text, spans) = read(
        "Use [ls -l] now:\n<one [two] three four five six>\n  <{let  a = 1;\n\tb\n}then>\n<7. x>\n{  end  }",
    );
    for s in [english(), arabic()] {
        for (w, scale) in [(400, 1), (120, 1), (120, 2)] {
            let mut t = window(&text, &spans);
            show(&mut t, (w, 600), scale, &s);
            t.focus(TEXT).unwrap();
            t.select_text(TEXT);
            assert_eq!(t.selection(TEXT), Some(&*text));
            // With the keys, letter by letter.
            t.select_by(Toward::Left, false);
            for end in 1..=text.len() {
                t.select_by(Toward::Right, true);
                assert_eq!(t.selection(TEXT), Some(&text[..end]));
            }
            // With the pointer, from each letter in view to the end.
            let r = t.nodes[&TEXT].rect;
            let last = (
                r.x + if s.locale.rtl() { 0 } else { r.w as i32 - 1 },
                r.y + r.h as i32 - 1,
            );
            let mut starts = BTreeSet::new();
            for y in (r.y..r.y + r.h as i32).step_by(6) {
                for x in r.x..r.x + r.w as i32 {
                    let on = t.text_at(TEXT, x, y).unwrap();
                    t.press_text(TEXT, &on, false, false);
                    t.drag_text(last.0, last.1);
                    let copy = t.selection(TEXT).unwrap_or_default().to_owned();
                    assert!(text.contains(&copy), "{copy:?}");
                    starts.insert(copy.len());
                    t.release_on(Some(TEXT), x, y);
                }
            }
            assert!(starts.len() > text.len() / 2, "{}", starts.len());
            // A double click takes a word, also if it is code.
            let (x, y) = place_of(&t, text.find("two").unwrap() + 1);
            let on = t.text_at(TEXT, x, y).unwrap();
            t.press_text(TEXT, &on, false, true);
            assert_eq!(t.selection(TEXT), Some("two"));
        }
    }
}
/// The painter leaves a line out that would be cut. So do whoever tells and whoever selects.
#[test]
fn no_line_is_cut_in_half() {
    let s = english();
    let text: String = (100..200).map(|n| format!("Line {n}\n")).collect();
    let node = || Node::new(TEXT, Kind::Paragraph).text(text.as_str().into());
    for node in [node(), node().large(true), node().spans([].into())] {
        let mut t = around(node);
        show(&mut t, (200, 160), 1, &s);
        let line = t.nodes[&TEXT].line_height as i32;
        for down in 0..=2 * line {
            t.scroll(2, i32::MIN).unwrap();
            t.scroll(2, down).unwrap();
            let lines = show(&mut t, (200, 160), 1, &s);
            let (r, view) = (t.nodes[&TEXT].rect, t.nodes[&2].rect);
            let first = (down + line - 1) / line;
            let end = (down + view.h as i32) / line;
            let whole: Vec<_> = (first..end).map(|n| format!("Line {}", 100 + n)).collect();
            assert_eq!(lines, whole, "{down}");
            let (told, _) = t.paragraph_in_view(TEXT).unwrap();
            assert_eq!(told.trim_start_matches('…').trim_end(), whole.join("\n"));
            // At the edges the nearest line that is shown takes the press.
            for (y, line) in [(view.y, first), (view.y + view.h as i32 - 1, end - 1)] {
                let on = t.text_at(TEXT, r.x + 1, y).unwrap();
                assert!(on.is_over(line as usize * 9), "{down}")
            }
        }
        // With no whole line in view the cut ones are drawn, or nothing would be left of the text.
        let field = t.nodes[&4].rect.h + u32::from(s.theme.spacing);
        for high in 1..2 * line as u32 {
            for down in 0..=line {
                t.scroll(2, i32::MIN).unwrap();
                t.scroll(2, down).unwrap();
                let lines = show(&mut t, (200, field + high), 1, &s);
                let whole = (down + line - 1) / line..(down + high as i32) / line;
                let cut = down / line..(down + high as i32 + line - 1) / line;
                let seen = if whole.is_empty() { cut } else { whole };
                let seen: Vec<_> = seen.map(|n| format!("Line {}", 100 + n)).collect();
                assert_eq!(lines, seen, "{high} high, {down}")
            }
        }
        // Also if something else is in view, that is not a text.
        t.add(2, Node::new(5, Kind::Canvas).min(10, 1_000)).unwrap();
        let high = t.nodes[&TEXT].rect.h as i32;
        for left in 1..=line {
            t.scroll(2, i32::MIN).unwrap();
            t.scroll(2, high - left).unwrap();
            assert_eq!(show(&mut t, (200, 160), 1, &s), ["Line 199"], "{left}");
            assert!(t.paragraph_in_view(TEXT).is_some() && t.text_at(TEXT, 1, 0).is_some());
        }
        t.scroll(2, i32::MIN).unwrap();
        t.scroll(2, high).unwrap();
        assert!(show(&mut t, (200, 160), 1, &s).is_empty());
        assert!(t.paragraph_in_view(TEXT).is_none());
        // A text with a whole line in view is enough, as then a cut one can be left out.
        t.remove(5).unwrap();
        t.add(
            2,
            Node::new(6, Kind::Paragraph).text("Next\nand last".into()),
        )
        .unwrap();
        t.add(2, Node::new(7, Kind::Canvas).min(10, 1_000)).unwrap();
        t.scroll(2, i32::MIN).unwrap();
        t.scroll(2, high - line + 1).unwrap();
        assert_eq!(show(&mut t, (200, 160), 1, &s), ["Next", "and last"]);
        assert!(t.paragraph_in_view(TEXT).is_none() && t.text_at(TEXT, 1, 0).is_none());
        // But not one whose whole lines are blank.
        let t = &mut around(
            Node::new(TEXT, Kind::Paragraph)
                .text("one\n \ntwo".into())
                .large(true),
        );
        t.layout(200, field + 60, 1, &s).unwrap();
        t.scroll(2, 5).unwrap();
        assert_eq!(show(t, (200, field + 60), 1, &s), ["one", "", "two"]);
    }
}
#[test]
fn large_text_has_its_line_height() {
    let s = english();
    let words = "The assistant answers in letters that are easy to read.";
    let node = |text: &str, large| {
        Node::new(TEXT, Kind::Paragraph)
            .text(text.into())
            .large(large)
    };
    assert_eq!(s.theme.reading_size, 18);
    for scale in [1, 2] {
        let mut t = around(node(words, true));
        let lines = show(&mut t, (200, 400), scale, &s);
        assert!(lines.len() > 1);
        // 18 * 1.55
        assert_eq!(t.nodes[&TEXT].line_height, 28);
        assert_eq!(t.nodes[&TEXT].rect.h, 28 * lines.len() as u32);
        let widest = |size| {
            let wide = |line: &String| layout(line, Face::Ui, size, scale).unwrap().width();
            lines.iter().map(wide).max().unwrap().div_ceil(scale.into())
        };
        assert!(widest(18) <= 200 && widest(18) > 100);
        // The usual size stays next to it.
        let usual = show(&mut around(node(words, false)), (200, 400), scale, &s);
        assert!(usual.len() < lines.len());
        // It comes and goes in the same window.
        let mut t = next(&mut t, around(node(words, false)));
        assert_eq!(show(&mut t, (200, 400), scale, &s), usual);
        let mut t = next(&mut t, around(node(words, true)));
        assert_eq!(show(&mut t, (200, 400), scale, &s), lines);
    }
    // Who asked for larger letters gets them here, too, and code goes with it.
    let mut large = (*s).clone();
    (large.theme.ui_size, large.theme.reading_size) = (18, 23);
    large.revision = 9;
    let (text, spans) = read("a [b]\n{c}");
    for (s, high) in [(&*s, 28), (&large, 36)] {
        let mut t = around(node(&text, true).spans(spans.clone().into()));
        show(&mut t, (200, 400), 1, s);
        assert_eq!(t.nodes[&TEXT].line_height, high)
    }
    // It is as if these were the usual sizes, but with room above and below.
    let mut same = (*s).clone();
    (same.theme.ui_size, same.theme.mono_size) = (18, s.theme.mono_size + 5);
    same.revision = 10;
    let (text, spans) = read("High [code]");
    let of = |large, s: &Snapshot| {
        let mut t = around(node(&text, large).spans(spans.clone().into()));
        show(&mut t, (301, 160), 1, s);
        let high = t.nodes[&TEXT].line_height as usize;
        let px = super::paint(&t, s, 1, true);
        px[..high * 301].to_vec()
    };
    let (large, usual) = (of(true, &s), of(false, &same));
    let above = (large.len() - usual.len()) / 301 / 2;
    assert!(above > 0);
    assert!(large[above * 301..][..usual.len()] == usual);
}
/// An answer of 256 KiB with code and lists. A piece more wraps as many lines as in a plain text.
#[test]
fn a_long_answer_grows_quickly() {
    let s = english();
    let (part, its) = read(
        "A few words with [code] in them, and more than one line.\n<an item [x] that is longer than \
         the window is wide>\n  <1. one more>\n{let a = 1;\n    b(a)}\n",
    );
    let (mut text, mut spans) = (String::new(), Spans::new());
    while text.len() + part.len() < LIMIT - 1_000 {
        let at = text.len();
        text += &part;
        spans.extend(
            its.iter()
                .map(|(r, style)| (r.start + at..r.end + at, *style)),
        );
    }
    let mut t = window(&text, &spans);
    show(&mut t, (300, 160), 1, &s);
    assert!(t.take_work().measured > 10_000);
    // What each piece adds, and which code, block or item is open at its end or begins with it.
    for (more, style) in [
        (" And", None),
        (" more", None),
        ("\n", None),
        ("ls", Some(Style::Code)),
        (" -l", None),
        ("\n", None),
        ("an", Some(Style::Item)),
        (" item", None),
        ("\n  ", None),
        ("fn a() {", Some(Style::Block)),
        ("\n    b", None),
        (&"x".repeat(100), None),
    ] {
        let at = text.len();
        text += more;
        match (style, spans.last_mut()) {
            (Some(style), _) => spans.push((at..text.len(), style)),
            (None, Some(last))
                if last.0.end == at && (!more.starts_with('\n') || last.1 == Style::Block) =>
            {
                last.0.end = text.len()
            }
            _ => (),
        }
        t = next(&mut t, window(&text, &spans));
        show(&mut t, (300, 160), 1, &s);
        let work = t.take_work().measured as usize;
        assert!(work <= OPEN_LINES + 4, "{more:?}: {work}");
        for t in [&mut t, &mut window(&text, &spans)] {
            show(t, (300, 160), 1, &s);
            t.scroll(2, 1 << 20).unwrap()
        }
        let mut fresh = window(&text, &spans);
        fresh.scroll(2, 1 << 20).unwrap();
        assert_eq!(
            show(&mut t, (300, 160), 1, &s),
            show(&mut fresh, (300, 160), 1, &s)
        );
        assert_eq!(places(&t), places(&fresh));
        t.scroll(2, i32::MIN).unwrap();
        show(&mut t, (300, 160), 1, &s);
        t.take_work();
    }
    // Two signs that turned out to be none change the end of the text, and not only add to it.
    let start = text.len();
    text += "\na `b";
    spans.push((start + 3..start + 4, Style::Code));
    let without = text.replace("a `b", "a b");
    t = next(&mut t, window(&without, &spans));
    show(&mut t, (300, 160), 1, &s);
    t.take_work();
    spans.pop();
    t = next(&mut t, window(&text, &spans));
    show(&mut t, (300, 160), 1, &s);
    let work = t.take_work().measured as usize;
    assert!(work <= 3 * OPEN_LINES, "{work}");
}
/// A mark that is in no font joins the last letter, and both become one narrow sign. Then a path has room on
/// a line of its own, and all of the four last lines are other ones.
#[test]
fn one_more_letter_can_change_four_lines() {
    let s = english();
    let before = "WWW a/bbbbbb/cc\u{fdfd}";
    let after = before.to_owned() + "\u{1ab0}";
    let plain = |text: &str| around(Node::new(TEXT, Kind::Paragraph).text(text.into()));
    let rich = |text: &str| window(text, &[]);
    let mut most = 0;
    for make in [&plain as &dyn Fn(&str) -> Tree, &rich] {
        for w in 40..130 {
            let mut t = make(before);
            let old = show(&mut t, (w, 300), 1, &s);
            let mut t = next(&mut t, make(&after));
            let new = show(&mut t, (w, 300), 1, &s);
            assert_eq!(new, show(&mut make(&after), (w, 300), 1, &s), "{w}");
            let same = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
            most = most.max(old.len() - same)
        }
    }
    assert_eq!(most, OPEN_LINES)
}
/// What the letters are by the rules of `Rich::spans`, each asked by itself.
struct Model {
    kept: Spans,
}
impl Model {
    fn new(text: &str, spans: &[(Range<usize>, Style)]) -> Self {
        let mut kept = Spans::new();
        // Where the last one begins that is in the text.
        let mut last = 0;
        for (r, style) in spans {
            if r.start > r.end || text.get(r.clone()).is_none() || r.start < last {
                continue;
            }
            last = r.start;
            let holds = |a: &Range<usize>| a.start <= r.start && r.start < a.end;
            if kept.iter().any(|(a, _)| holds(a) && r.end > a.end) {
                continue;
            }
            if *style == Style::Item {
                let line = |at: usize| text[..at].rfind('\n').map_or(0, |at| at + 1);
                let blank = text[line(r.start)..r.start]
                    .chars()
                    .all(|c| " \t".contains(c));
                let same = |(a, s): &(Range<usize>, Style)| {
                    *s == Style::Item && line(a.start) == line(r.start)
                        || *s == Style::Block && holds(a)
                };
                if !blank || kept.iter().any(same) {
                    continue;
                }
            }
            kept.push((r.clone(), *style))
        }
        Self { kept }
    }
    fn on(&self, at: usize, style: Style) -> Option<&Range<usize>> {
        let mut all = self.kept.iter().rev();
        let found = all.find(|(r, s)| *s == style && r.contains(&at));
        found.map(|(r, _)| r)
    }
    fn set(&self, at: usize) -> Set {
        if self.on(at, Style::Block).is_some() {
            Set::Block
        } else if self.on(at, Style::Code).is_some() {
            Set::Code
        } else {
            Set::Text
        }
    }
    fn number(&self, text: &str, item: &Range<usize>) -> usize {
        let text = &text[item.clone()];
        let digits = text.chars().take_while(char::is_ascii_digit).count();
        let long = digits + 2;
        let number = (1..=3).contains(&digits) && text[digits..].starts_with(". ");
        let words = || (item.start..item.start + long).all(|at| self.set(at) == Set::Text);
        if number && words() { long } else { 0 }
    }
}
fn random_text(dice: &mut Dice, count: usize) -> String {
    let parts = [
        "a",
        " ",
        "  ",
        "\n",
        "one ",
        "two-three ",
        "1. ",
        "123. ",
        "9",
        ".",
        "\t",
        "\r",
        "\0",
        "\u{202e}",
        "\u{301}",
        "ö",
        "漢字",
        "👩\u{200d}🔬",
        "سلام ",
        "/usr/share/a.b ",
        "\n\n",
        "x_long_word_",
    ];
    (0..count).map(|_| dice.one(&parts)).collect()
}
/// Mostly nested and sorted ones, as of an answer, and some with a mistake.
fn random_spans(dice: &mut Dice, text: &str, count: usize) -> Spans {
    let len = text.len();
    let mut spans: Spans = (0..count)
        .map(|_| {
            let start = dice.below(len + 1);
            let far = [2, 9, 40][dice.below(3)];
            let end = (start + dice.below(far)).min(len);
            // Often from the start of a line.
            let line = text.floor_char_boundary(start);
            let line = text[..line].rfind('\n').map_or(0, |at| at + 1);
            let start = if dice.below(2) == 0 { line } else { start };
            let style = dice.one(&[Style::Code, Style::Block, Style::Item]);
            (start..end, style)
        })
        .collect();
    if dice.below(8) > 0 {
        spans.sort_by_key(|(r, _)| (r.start, std::cmp::Reverse(r.end)))
    }
    if dice.below(8) == 0 {
        let odd = [
            0..len + 1,
            len + 5..len + 9,
            usize::MAX - 1..usize::MAX,
            len..0,
        ];
        let odd = odd[dice.below(4)].clone();
        spans.insert(dice.below(spans.len() + 1), (odd, Style::Block))
    }
    spans
}
#[test]
fn every_letter_is_what_its_spans_say() {
    let dice = &mut Dice(0x5ba5);
    let mut seen = [0; 4];
    for _ in 0..4_000 {
        let count = dice.below(20);
        let text = random_text(dice, count);
        let count = dice.below(9);
        let spans = random_spans(dice, &text, count);
        let model = Model::new(&text, &spans);
        let parts = Parts::new(&text, text.len(), &spans);
        for at in 0..text.len() {
            let what = format!("{text:?} {spans:?} {at}");
            assert_eq!(parts.set(at), model.set(at), "{what}");
            let item = parts.item_around(at).map(|item| parts.item(item).start);
            assert_eq!(item, model.on(at, Style::Item).map(|r| r.start), "{what}");
            seen[parts.set(at) as usize] += 1;
        }
        let items = model.kept.iter().filter(|(_, style)| *style == Style::Item);
        for (at, (r, _)) in items.enumerate() {
            let item = parts.item(at);
            assert_eq!(item.start, r.start);
            assert_eq!(item.number, model.number(&text, r), "{text:?} {spans:?}");
            assert!(std::ptr::eq(parts.item_on(item.line).unwrap(), item));
            seen[3] += 1
        }
    }
    assert!(seen.iter().all(|count| *count > 500), "{seen:?}")
}
/// An answer that comes in pieces looks as if all of it had come at once. Some pieces change what came
/// just before them, or anything.
#[test]
fn a_growing_text_looks_like_a_new_one() {
    let dice = &mut Dice(0x6120);
    let mut kept_lines = 0;
    for step in 0..160 {
        let s = if step % 4 == 3 { arabic() } else { english() };
        let scale = 1 + step as u8 % 2;
        let size = (dice.one(&[1, 14, 40, 90, 301]), 160);
        let large = dice.below(3) == 0;
        let (mut text, mut spans) = (String::new(), Spans::new());
        let window = |text: &str, spans: &Spans| {
            let node = Node::new(TEXT, Kind::Paragraph).text(text.into());
            around(node.spans(spans.as_slice().into()).large(large))
        };
        let mut t = window("", &spans);
        for _ in 0..25 {
            let at = text.len();
            match dice.below(12) {
                0 => {
                    let near = text.floor_char_boundary(at.saturating_sub(dice.below(9)));
                    text.truncate(near)
                }
                1 => spans = random_spans(dice, &text, 6),
                2 => drop(spans.pop()),
                _ => (),
            }
            let at = text.len();
            let count = dice.below(9);
            text += &random_text(dice, count);
            // What was open at the end goes on with it.
            if dice.below(2) == 0 {
                for (r, _) in spans.iter_mut().filter(|(r, _)| r.end == at) {
                    r.end = text.len()
                }
            }
            if dice.below(2) == 0 && spans.last().is_none_or(|(r, _)| r.start <= at) {
                spans.push((
                    at..text.len(),
                    dice.one(&[Style::Code, Style::Block, Style::Item]),
                ))
            }
            t = next(&mut t, window(&text, &spans));
            let mut fresh = window(&text, &spans);
            let down = dice.one(&[i32::MIN, 1 << 20]);
            for t in [&mut t, &mut fresh] {
                t.layout(size.0, size.1, scale, &s).unwrap();
                t.scroll(2, i32::MIN).unwrap();
                t.scroll(2, down).unwrap();
                t.layout(size.0, size.1, scale, &s).unwrap()
            }
            let what = format!("{step}: {text:?} {spans:?}");
            let picture = |t: &Tree| super::paint(t, &s, scale, true);
            assert!(picture(&t) == picture(&fresh), "{what}");
            assert_eq!(t.drawn(), fresh.drawn(), "{what}");
            assert_eq!(places(&t), places(&fresh), "{what}");
            let (kept, new) = (t.take_work().measured, fresh.take_work().measured);
            kept_lines += i64::from(new) - i64::from(kept);
            check_lines(&t, &text, &spans, &what);
            // Whatever is selected is a part of the text. The other window has to stay as it is.
            for _ in 0..4 {
                let (x, y) = (dice.below(size.0 as usize) as i32, dice.below(160) as i32);
                if let Some(on) = fresh.text_at(TEXT, x, y) {
                    fresh.press_text(TEXT, &on, dice.below(2) == 0, dice.below(3) == 0);
                    fresh.drag_text(dice.below(400) as i32 - 50, dice.below(300) as i32 - 50);
                    fresh.release_on(Some(TEXT), x, y);
                    let copy = fresh.selection(TEXT).unwrap_or_default();
                    assert!(text.contains(copy), "{what}")
                }
            }
        }
    }
    assert!(kept_lines > 1_000, "{kept_lines}")
}
/// The lines have all of the text in its order, and as much of it as has room.
fn check_lines(t: &Tree, text: &str, spans: &Spans, what: &str) {
    let n = &t.nodes[&TEXT];
    if n.rect.w == 0 {
        return;
    }
    let model = Model::new(text, spans);
    let flow = t.flow(TEXT, n.rect.w);
    let mut at = 0;
    for i in 0..flow.len() {
        let (bytes, _) = flow.bytes(i);
        assert!(
            matches!(&text[at..bytes.start], "" | "\n" | "\r\n"),
            "{what}"
        );
        at = bytes.end;
        let indent = flow.indent_of(i);
        assert!(indent <= n.rect.w / 2, "{what}");
        let in_item = model.on(bytes.start, Style::Item).is_some();
        // Also a line without letters.
        let in_block = model.on(bytes.start, Style::Block).is_some();
        assert!(
            indent == 0 || in_item || in_block || flow.sign(i).is_some(),
            "{what}"
        );
        // Spaces are kept where they are code.
        let drawn = flow.line(i);
        let spaces = text[bytes.clone()].trim_end_matches(' ').len();
        if spaces < bytes.len() && model.set(bytes.end - 1) == Set::Block {
            assert!(drawn.ends_with(' '), "{what}")
        }
        let long = drawn.trim_end().graphemes(true).count();
        let line = t.texts.borrow_mut().look_line(&flow, i).unwrap();
        let scale = u32::from(t.snapshot.unwrap().2);
        let wide = line.prefix_width(drawn.trim_end().len()).div_ceil(scale);
        assert!(long <= 1 || wide + indent <= n.rect.w, "{what}: {drawn:?}");
    }
    assert!(matches!(&text[at..], "" | "\n" | "\r\n"), "{what}")
}
/// Whoever writes the text can write it so that much has to be done for it.
#[test]
fn no_text_takes_long() {
    let s = english();
    let many = 40_000;
    let nested = |style| -> Spans { (0..many).map(|i| (i..2 * many - i, style)).collect() };
    let single = |style| -> Spans { (0..many).map(|i| (i..i + 1, style)).collect() };
    let lines = |style| -> Spans { (0..many).map(|i| (2 * i..2 * i + 1, style)).collect() };
    let mut deep = String::new();
    let mut items = Spans::new();
    for _ in 0..many {
        items.push((deep.len()..0, Style::Item));
        deep += "a\n"
    }
    for item in &mut items {
        item.0.end = deep.len()
    }
    // Where the words of the outer item start takes long to measure, and it is asked in turn with where
    // those of an inner one do.
    let mut in_turn = " ".repeat(4096) + "outer\n";
    let mut inner = vec![(4096..LIMIT, Style::Item)];
    while in_turn.len() + 4 <= LIMIT {
        inner.push((in_turn.len()..in_turn.len() + 3, Style::Item));
        in_turn += "a\nb\n"
    }
    inner[0].0.end = in_turn.len();
    let small = (300, 160, 1);
    let cases = [
        ("x".repeat(LIMIT), nested(Style::Code)),
        ("x".repeat(LIMIT), nested(Style::Block)),
        (" ".repeat(LIMIT), nested(Style::Item)),
        (" ".repeat(LIMIT), single(Style::Item)),
        ("x".repeat(LIMIT), single(Style::Code)),
        ("x".repeat(LIMIT), lines(Style::Block)),
        ("x\n".repeat(LIMIT / 2), lines(Style::Item)),
        (deep, items),
        ("\t".repeat(LIMIT + 9), vec![(0..LIMIT + 9, Style::Block)]),
    ];
    let cases = cases.map(|(text, spans)| (text, spans, small));
    let in_turn = (in_turn, inner, (1912, 1100, 2));
    for (text, spans, (w, h, scale)) in cases.into_iter().chain([in_turn]) {
        let mut t = window(&text, &spans);
        let start = std::time::Instant::now();
        show(&mut t, (w, h), scale, &s);
        t.scroll(2, 1 << 30).unwrap();
        show(&mut t, (w, h), scale, &s);
        // Much more than it takes, and much less than if anything went through all for each part.
        assert!(start.elapsed().as_secs() < 20, "{:?}", &text[..9])
    }
}
fn pixels(rgb: sumi_gfx::appearance::Rgb) -> u32 {
    sumi_gfx::Color::rgb(rgb).premultiplied() & 0xffffff
}
/// Where in a picture of 301 by 160 this colour is, in one row of points: the first and the last.
fn across(t: &Tree, s: &Snapshot, y: i32, color: u32) -> Option<(i32, i32)> {
    let px = super::paint(t, s, 1, true);
    let row = &px[y as usize * 301..][..301];
    let is = |px: &u32| px & 0xffffff == color;
    let first = row.iter().position(is)? as i32;
    Some((first, row.iter().rposition(is)? as i32))
}
/// It goes to the side of the text, but where words are on the same line only as far as the code. Code goes
/// from left to right in every language, or its spaces would be at the wrong end.
#[test]
fn a_block_has_its_own_ground() {
    let (text, spans) = read("words\n{a\n\n  b}\n<{c}>\n<1. {d\ne}>\n<2. {f} words>\n[code]");
    for s in [english(), arabic()] {
        let mut t = window(&text, &spans);
        show(&mut t, (301, 260), 1, &s);
        let (paper, ink) = (pixels(s.theme.paper), pixels(s.theme.ink));
        let r = t.nodes[&TEXT].rect;
        let (high, right) = (t.nodes[&TEXT].line_height as i32, r.x + r.w as i32 - 1);
        let ground = |line: i32| across(&t, &s, line * high + 1, paper);
        // It is as high as its lines, from the first to the last point.
        let is_paper = |y: i32| across(&t, &s, y, paper).is_some();
        assert_eq!(
            [high - 1, high, 4 * high - 1].map(is_paper),
            [false, true, true]
        );
        let letter = |line: i32| {
            let rows = line * high..(line + 1) * high;
            rows.filter_map(|y| across(&t, &s, y, ink)).min().unwrap().0
        };
        // The words, and the code within a line.
        assert_eq!([0, 8].map(ground), [None; 2], "{:?}", s.locale);
        // The block, also where it has an empty line.
        assert_eq!([1, 2, 3].map(ground), [Some((0, right)); 3]);
        assert!(letter(1) >= INSIDE as i32);
        // Two spaces.
        assert!(letter(3) >= letter(1) + 10);
        // In an item it begins where the words of that would, less the space at its side.
        let [item, first, next] = [4, 5, 6].map(|line| ground(line).unwrap());
        assert!(item.0 > 0 && first.0 > item.0, "{item:?} {first:?}");
        assert_eq!(first, next);
        assert_eq!([item.1, first.1], [right; 2]);
        // Behind a sign or a number both lines of the code begin at the same place.
        let flow = t.flow(TEXT, r.w);
        let code = |at: usize| place_of(&t, at).0;
        let at = |c: &str| text.find(c).unwrap();
        assert_eq!(code(at("d\n")), code(at("e\n")));
        assert_eq!(flow.sign(4).unwrap().0, at("c\n"));
        // Words behind it have none.
        let last = ground(7).unwrap();
        assert!(
            last.1 < code(at(" words\n") + 1) && last.0 == first.0,
            "{last:?}"
        );
    }
}
/// It ends where its last letter does, also behind letters that are longer in the text than on the screen, or
/// shorter.
#[test]
fn a_ground_within_a_line_ends_with_its_code() {
    let s = english();
    let (text, spans) = read("a\u{7}\u{202e}{b\tc}\u{7}d {ef\u{7}} g{h}\u{301}{\u{7}}i");
    for scale in [1, 2] {
        let mut t = window(&text, &spans);
        show(&mut t, (301, 160), scale, &s);
        let flow = t.flow(TEXT, t.nodes[&TEXT].rect.w);
        assert_eq!(flow.len(), 1);
        let line = t.texts.borrow_mut().look_line(&flow, 0).unwrap();
        // This looks for each place anew.
        let across = t.across(&flow, 0, &line);
        let places = flow.grounds(0).into_iter();
        let each: Vec<_> = places
            .map(|(from, to)| (from.map(&across), to.map(&across)))
            .collect();
        assert!(each.len() > 2);
        assert_eq!(t.grounds(&flow, 0, &line), each, "{scale}");
        // The first one is around "b", the tab and "c", from the left of one letter to that of the next.
        let ends = [text.find('b').unwrap(), text.find("\u{7}d").unwrap()];
        let x = t.nodes[&TEXT].rect.x;
        let [from, to] = ends.map(|at| Some(place_of(&t, at).0 - x));
        assert_eq!(each[0], (from, to), "{scale}")
    }
}
/// A screen with twice as many pixels shows the same places.
#[test]
fn code_and_signs_stand_at_the_same_points_in_any_scale() {
    let s = english();
    let (text, spans) = read("{a}\n<{b}>\n<c>\n<1. d>\nwords [e]");
    for scale in [1, 2] {
        let mut t = window(&text, &spans);
        show(&mut t, (301, 160), scale, &s);
        let flow = t.flow(TEXT, t.nodes[&TEXT].rect.w);
        let inside = INSIDE as i32;
        assert_eq!(place_of(&t, 0).0, inside);
        let [b, c] = ["b", "c"].map(|letter| place_of(&t, text.find(letter).unwrap()).0);
        assert_eq!(b, c + inside);
        // Both signs stand at the side.
        for line in [1, 2] {
            assert_eq!(flow.sign(line).unwrap().1, flow.indent_of(line), "{scale}")
        }
    }
}
/// What is known of a line is known for its size.
#[test]
fn the_same_words_can_be_large_and_small() {
    let s = english();
    let node = |id, large| {
        let node = Node::new(id, Kind::Paragraph).text("The same words".into());
        node.spans([(4..8, Style::Code)].into()).large(large)
    };
    let mut t = around(node(TEXT, true));
    t.add(2, node(5, false)).unwrap();
    show(&mut t, (301, 160), 1, &s);
    let wide = |id| {
        let flow = t.flow(id, 280);
        t.texts.borrow_mut().look_line(&flow, 0).unwrap().width()
    };
    assert!(wide(TEXT) > wide(5) + 20);
    let px = super::paint(&t, &s, 1, true);
    let ink = pixels(s.theme.ink);
    let last = |id| {
        let r = t.nodes[&id].rect;
        let rows = r.y..r.y + r.h as i32;
        let row = |y: i32| {
            px[y as usize * 301..][..280]
                .iter()
                .rposition(|px| px & 0xffffff == ink)
        };
        rows.filter_map(row).max().unwrap()
    };
    assert!(last(TEXT) > last(5) + 20)
}
/// The letters of code grow with those for reading, but the fonts end at 40.
#[test]
fn the_largest_letters_can_be_large_too() {
    let mut s = (*english()).clone();
    (s.theme.mono_size, s.theme.ui_size, s.theme.reading_size) = (38, 13, 18);
    let (text, spans) = read("a [b]");
    let mut t = around(
        Node::new(TEXT, Kind::Paragraph)
            .text(text.as_str().into())
            .spans(spans.into())
            .large(true),
    );
    assert_eq!(show(&mut t, (301, 160), 1, &s), ["a b"]);
    assert!(t.nodes[&TEXT].line_height >= 40)
}
/// It stands where the line begins, and between it and the words there is a space.
#[test]
fn the_sign_stands_before_the_words() {
    let (text, spans) = read("<1 one two three>\n  <l>\n<4. l>\n<1234. l>\n<>\n<5.l>");
    for s in [english(), arabic()] {
        let mut t = window(&text, &spans);
        let drawn = show(&mut t, (301, 260), 1, &s);
        assert_eq!(drawn.iter().filter(|line| *line == "- ").count(), 5);
        let r = t.nodes[&TEXT].rect;
        let flow = t.flow(TEXT, r.w);
        let signs: Vec<_> = (0..flow.len()).map(|at| flow.sign(at).is_some()).collect();
        assert_eq!(signs, [true, true, false, true, true, true]);
        // The dash is lower than the top of any letter, so it is alone in its row at that side.
        let high = t.nodes[&TEXT].line_height as i32;
        let columns = |line: i32| -> BTreeSet<i32> {
            let px = super::paint(&t, &s, 1, true);
            let rows = line * high..(line + 1) * high;
            let all = rows.flat_map(|y| (0..301).map(move |x| (x, y)));
            // Nothing is drawn in the middle of the window.
            let empty = px[(line * high * 301 + 150) as usize];
            let drawn = all.filter(|(x, y)| px[(y * 301 + x) as usize] != empty);
            drawn.map(|(x, _)| x).collect()
        };
        for line in [0, 1] {
            let columns = columns(line);
            let mut from_side: Vec<_> = columns.into_iter().collect();
            if s.locale.rtl() {
                from_side.reverse()
            }
            let steps = from_side.windows(2).map(|two| (two[1] - two[0]).abs());
            // The first gap is the space behind the dash.
            let dash = steps.clone().take_while(|step| *step == 1).count();
            let gap = steps.clone().nth(dash).unwrap();
            assert!(
                (2..=6).contains(&dash) && (3..=7).contains(&gap),
                "{line} {from_side:?}"
            );
        }
    }
}
/// Models give code with tabs. In any other text they show as all that cannot be drawn.
#[test]
fn a_tab_is_a_space_in_a_text_with_code() {
    let s = english();
    let text = "a\tb\n\tc\u{202e}\r";
    let spans = [(4..text.len(), Style::Block)];
    let lines = show(&mut window(text, &spans), (300, 160), 1, &s);
    assert_eq!(lines, ["a b", " c\u{fffd}\u{fffd}"]);
    let plain = around(Node::new(TEXT, Kind::Paragraph).text(text.into()));
    let lines = show(&mut { plain }, (300, 160), 1, &s);
    assert_eq!(lines, ["a\u{fffd}b", "\u{fffd}c\u{fffd}\u{fffd}"]);
    // A copy has it as it was, wherever it begins.
    let mut t = window(text, &spans);
    show(&mut t, (300, 160), 1, &s);
    for (at, _) in text
        .char_indices()
        .filter(|(_, c)| *c != '\n' && *c != '\r')
    {
        let (x, y) = place_of(&t, at);
        let on = t.text_at(TEXT, x, y).unwrap();
        t.press_text(TEXT, &on, false, false);
        t.drag_text(299, 100);
        assert_eq!(t.selection(TEXT), Some(&text[at..]));
        t.release_on(Some(TEXT), x, y);
    }
}
/// Another look of the same letters is another picture, and what is selected stays selected.
#[test]
fn new_spans_over_the_same_text_are_shown() {
    let s = english();
    let text = "Type ls to see all of the files that are in this folder.";
    let mut t = window(text, &[]);
    show(&mut t, (200, 160), 1, &s);
    t.focus(TEXT).unwrap();
    t.select_text(TEXT);
    for spans in [
        vec![(5..7, Style::Code)],
        vec![(0..7, Style::Block)],
        vec![(0..56, Style::Item)],
        vec![],
    ] {
        t = next(&mut t, window(text, &spans));
        let lines = show(&mut t, (200, 160), 1, &s);
        assert_eq!(lines, show(&mut window(text, &spans), (200, 160), 1, &s));
        assert_eq!(t.selection(TEXT), Some(text));
    }
}
/// The same words in the same width can have their letters elsewhere, if another one of them is code. If
/// nobody knows which picture is on the screen, a press there is for neither.
#[test]
fn a_press_after_a_dropped_picture_is_for_letters_set_alike() {
    let s = english();
    let text = "iii iii iii";
    let code = |r: Range<usize>| window(text, &[(r, Style::Code)]);
    for (new, sure) in [(0..3, true), (4..7, false)] {
        let mut t = code(0..3);
        show(&mut t, (300, 160), 1, &s);
        t.picture_sent();
        t.picture_ended(true);
        let mut t = next(&mut t, code(new));
        show(&mut t, (300, 160), 1, &s);
        t.picture_sent();
        t.picture_ended(false);
        assert_eq!(t.text_at(TEXT, 1, 5).is_some(), sure);
    }
}
