use super::{table::into_view, texts::Style, *};
use sumi_gfx::{
    Canvas, Color,
    appearance::Theme,
    text::{Face, Line, Text},
};
impl Node {
    /// The children that can be seen, and maybe some between them that cannot.
    pub(super) fn shown(&self) -> &[Id] {
        &self.children[self.in_view.clone()]
    }
    pub(super) fn first_row(&self) -> usize {
        self.scroll as usize
    }
    /// The rows from the first in view to the end of the element, with their number and place. The
    /// last one may be cut off.
    pub(super) fn rows_in_place(&self) -> impl Iterator<Item = (usize, &(Id, Rc<str>), Rect)> {
        let (r, line) = (self.rect, self.line_height);
        let rows = self.rows.iter().enumerate().skip(self.first_row());
        rows.zip((self.above_rows()..r.h).step_by(line as usize))
            .map(move |((at, row), down)| (at, row, Rect::new(r.x, r.y + down as i32, r.w, line)))
    }
    /// What a list without a box leaves empty above its rows.
    pub(super) fn above_rows(&self) -> u32 {
        if !self.quiet {
            return 0;
        }
        let rows = (self.rows.len() - self.first_row().min(self.rows.len())) as u32;
        let shown = rows.min(self.rect.h / self.line_height);
        self.rect.h - shown * self.line_height
    }
    /// Between the edge of a row and its text.
    pub(super) fn above_row(&self, gap: u32) -> u32 {
        if self.quiet { gap + gap / 2 } else { gap }
    }
    pub(super) fn has_row(&self, id: Id) -> bool {
        self.rows.iter().any(|row| row.0 == id)
    }
    pub(super) fn is_selected(&self, row: Id) -> bool {
        let set = self.highlighted.as_ref();
        set.map_or(self.chosen == Some(row), |set| set.contains(&row))
    }
    /// Keep the first row in view that was there before in its place, also if rows came or went
    /// above it. A list whose rows are all other ones than `old` starts at the top. It is another
    /// folder, say. `view` is how many rows could be seen.
    pub(super) fn follow_rows(&mut self, old: &[(Id, Rc<str>)], view: u32) {
        let first = self.first_row();
        // At the very top nothing is above it, and there a new first row shows.
        if old.is_empty() || first == 0 {
            return;
        }
        let now = self.rows.iter().enumerate();
        let now: BTreeMap<Id, usize> = now.map(|(at, row)| (row.0, at)).collect();
        // The last one may be cut off.
        let mut seen = old.iter().enumerate().skip(first).take(view as usize + 1);
        if let Some((was, now)) = seen.find_map(|(was, row)| Some((was, *now.get(&row.0)?))) {
            self.scroll = (first + now).saturating_sub(was) as u32
        } else if !old.iter().any(|row| now.contains_key(&row.0)) {
            self.scroll = 0
        }
    }
    /// Bring the chosen row into view. Without one the rows stay, as long as the last one allows.
    pub(super) fn reveal_row(&mut self) {
        let here = |row: &(Id, Rc<str>)| match self.quiet {
            true => self.is_selected(row.0),
            false => Some(row.0) == self.chosen,
        };
        let Some(selected) = self.rows.iter().position(here) else {
            self.scroll = self.scroll.min(self.last_first_row());
            return;
        };
        let scroll = self.scroll.min(self.last_first_row());
        self.scroll = into_view(scroll, selected as u32, 1, self.list_rows_in_view())
    }
}
/// For each row of a radio button how far its ring starts from the side, and what is inside of it.
const RING: [(i32, i32); 14] = [
    (4, 7),
    (2, 4),
    (1, 2),
    (1, 2),
    (0, 1),
    (0, 1),
    (0, 1),
    (0, 1),
    (0, 1),
    (0, 1),
    (1, 2),
    (1, 2),
    (2, 4),
    (4, 7),
];

impl Tree {
    /// Set the rows of a list or menu. A row keeps its id as long as it stands for the same
    /// content: a list whose rows all get new ids starts at the top. Otherwise it stays with the
    /// first row in view that is still there, and moves to where that is now, also if you sort them
    /// or give other content in which some ids of the old one come back. A row shows its text as
    /// [`one_line`] gives it.
    pub fn items(&mut self, id: Id, entries: &[(Id, &str)]) -> Result<(), Error> {
        let n = self.nodes.get_mut(&id).ok_or(Error::Identity)?;
        if !matches!(n.kind, Kind::Menu | Kind::List) {
            return Err(Error::Invalid);
        }
        let mut keys = BTreeSet::new();
        if entries
            .iter()
            .any(|&(key, _)| key == 0 || !keys.insert(key))
        {
            return Err(Error::Invalid);
        }
        n.chosen = n.chosen.filter(|k| keys.contains(k));
        let rows = entries.iter().map(|&(k, l)| (k, one_line(l).into()));
        let rows = rows.collect();
        let view = n.list_rows_in_view();
        let old = std::mem::replace(&mut n.rows, rows);
        n.follow_rows(&old, view);
        self.invalidate(id);
        Ok(())
    }
    pub fn highlight(&mut self, id: Id, keys: &[Id]) -> Result<(), Error> {
        let n = self.nodes.get_mut(&id).ok_or(Error::Identity)?;
        if n.kind != Kind::List {
            return Err(Error::Invalid);
        }
        n.highlighted = Some(keys.iter().copied().collect());
        self.mark(self.nodes[&id].clip);
        Ok(())
    }
    pub fn chosen(&self, id: Id) -> Option<Id> {
        self.nodes.get(&id)?.chosen
    }
    /// Go to the next row of the list or menu with the focus, or to the one before.
    pub fn choose(&mut self, back: bool) -> Option<Id> {
        let id = self.focus?;
        let n = self.nodes.get_mut(&id)?;
        let len = n.rows.len();
        if len == 0 {
            return None;
        }
        let chosen = n.rows.iter().position(|(key, _)| Some(*key) == n.chosen);
        // The app may have selected another row since. A person goes on from what is marked.
        let at = chosen
            .filter(|at| n.is_selected(n.rows[*at].0))
            .or_else(|| n.rows.iter().position(|(key, _)| n.is_selected(*key)))
            .or(chosen);
        let next = if back {
            (at.unwrap_or(0) + len - 1) % len
        } else {
            at.map_or(0, |i| (i + 1) % len)
        };
        n.chosen = Some(n.rows[next].0);
        n.loose = false;
        n.reveal_row();
        self.mark(self.nodes[&id].clip);
        self.reveal(id);
        self.chosen(id)
    }
    /// List what can be seen, in drawing order. Nothing can be inside an element that cannot.
    pub(super) fn shown(&self, id: Id, v: &mut Vec<Id>) {
        let n = self.visit(id);
        if n.clip.w == 0 || n.clip.h == 0 {
            return;
        }
        v.push(id);
        for &child in n.shown() {
            self.shown(child, v)
        }
    }
    pub(super) fn paint_bar(&self, c: &mut Canvas<'_>, n: &Node, theme: &Theme) {
        let rgb = Color::rgb;
        let (light, dark) = (rgb(theme.light), rgb(theme.shadow));
        c.fill(n.bar, rgb(theme.pressed));
        c.bevel(n.bar, dark, light);
        let handle = n.handle();
        let held = self.dragging() == Some(n.id);
        c.fill(handle, rgb(if held { theme.pressed } else { theme.face }));
        c.bevel(handle, light, dark)
    }
    /// Paint a fresh lease. For retained pixels the caller may restrict
    /// the canvas to the union of damage since that buffer was released.
    pub fn paint(
        &self,
        c: &mut Canvas<'_>,
        text: &mut Text,
        s: &Snapshot,
        active: bool,
        mut custom: impl FnMut(Id, Rect, &mut Canvas<'_>),
    ) -> Result<(), Error> {
        let scale = c.scale();
        if self.needs_layout || self.snapshot != Some((s.session, s.revision, scale)) {
            return Err(Error::Invalid);
        }
        let theme = &s.theme;
        self.texts.borrow_mut().start_paint(Style::new(s, scale));
        let rgb = Color::rgb;
        let mut shown = Vec::new();
        self.shown(self.root, &mut shown);
        let gap = i32::from(theme.spacing);
        c.fill(self.viewport, rgb(theme.face));
        let on_ground = |id: Id| {
            let mut around = std::iter::successors(self.parent(id), |id| self.parent(*id));
            around.any(|id| self.nodes[&id].ground.is_some())
        };
        for &id in &shown {
            let n = &self.nodes[&id];
            let face = n.face();
            // Borrow for each text, as `custom` runs in between.
            let line = |str: &str| self.texts.borrow_mut().line(face, str);
            let width = |str: &str| -> Result<i32, Error> {
                Ok(line(str)?.width().div_ceil(scale as u32) as i32)
            };
            let height = line("M")?.height().div_ceil(scale as u32);
            let r = n.rect;
            let mut frame = r;
            let enabled = self.active(id);
            let focused = active && self.focus == Some(id);
            let ink = rgb(if enabled {
                theme.ink
            } else {
                theme.inactive_text
            });
            let ink = match n.tone {
                Tone::Dim => rgb(theme.inactive_text),
                _ => ink,
            };
            let light = rgb(theme.light);
            let dark = rgb(theme.shadow);
            let y = edit::middle(r, height);
            c.with_clip(n.clip, |c| -> Result<(), Error> {
                let mut draw = |c: &mut Canvas<'_>, label: &str, x, y, color| {
                    let line = self.texts.borrow_mut().draw(face, label)?;
                    text.draw(c, (x, y), &line, color).map_err(|_| Error::Text)
                };
                match n.ground {
                    Some(Ground::Sheet) => c.fill(r, rgb(theme.sheet)),
                    Some(Ground::Well) => {
                        c.fill(r, rgb(theme.well));
                        c.bevel(r, dark, light)
                    }
                    None => {}
                }
                match n.kind {
                    Kind::MenuBar => c.fill(Rect::new(r.x, r.y + r.h as i32 - 1, r.w, 1), dark),
                    Kind::StatusBar => c.fill(Rect::new(r.x, r.y, r.w, 1), dark),
                    Kind::Progress => {
                        let y = r.y + r.h as i32 / 2 - 5;
                        c.bevel(Rect::new(r.x, y, r.w, 10), dark, light);
                        c.fill(
                            Rect::new(
                                r.x + 1,
                                y + 1,
                                (u64::from(r.w.saturating_sub(2)) * u64::from(n.progress) / 100)
                                    as u32,
                                8,
                            ),
                            ink,
                        )
                    }
                    Kind::Checkbox | Kind::Radio => {
                        let x = r.x + s.locale.leading(r.w, 14, 0) as i32;
                        let top = r.y + r.h as i32 / 2 - 7;
                        let paper = rgb(if active && self.is_pressed(id) {
                            theme.pressed
                        } else {
                            theme.paper
                        });
                        if n.kind == Kind::Checkbox {
                            let box_rect = Rect::new(x, top, 14, 14);
                            c.fill(box_rect, paper);
                            c.bevel(box_rect, dark, light);
                            if n.checked {
                                c.line((x + 3, top + 7), (x + 6, top + 10), ink);
                                c.line((x + 6, top + 10), (x + 11, top + 3), ink)
                            }
                        } else {
                            // All of the ring is dark. With a light lower half, as the edge of a box
                            // has it, an empty one would look like half a circle.
                            for (row, (ring, inside)) in RING.into_iter().enumerate() {
                                let mut fill = |pad: i32, color| {
                                    let w = (14 - 2 * pad) as u32;
                                    c.fill(Rect::new(x + pad, top + row as i32, w, 1), color)
                                };
                                fill(ring, rgb(theme.outline));
                                fill(inside, paper)
                            }
                            if n.checked {
                                c.fill(Rect::new(x + 4, top + 5, 6, 4), ink);
                                c.fill(Rect::new(x + 5, top + 4, 4, 6), ink)
                            }
                        }
                        let w = width(&n.label)? as u32;
                        draw(
                            c,
                            &n.label,
                            r.x + s.locale.leading(r.w, w, layout::MARKED) as i32,
                            y,
                            ink,
                        )?;
                        // As much as it asks for, wherever it stands. A click counts in all of `r`.
                        frame.w = r.w.min(w + layout::MARKED + 4 * gap as u32);
                        frame.h = r.h.min(height + 2 * layout::ABOVE_CHOICE);
                        frame.x += s.locale.leading(r.w, frame.w, 0) as i32;
                        frame.y += (r.h - frame.h) as i32 / 2
                    }
                    Kind::Status(status) => {
                        let x = n.text_x(width(&n.label)? as u32, s.locale.rtl());
                        draw(c, &n.label, x, y, rgb(status.color()))?
                    }
                    Kind::Paragraph => {
                        let flow = self.flow(id, r.w);
                        let high = n.line_height;
                        let lower = Style::new(s, scale).above(flow.look, high);
                        for at in self.lines_in_view(id, &flow) {
                            let line = self.texts.borrow_mut().draw_line(&flow, at)?;
                            let wide = line.width().div_ceil(scale.into());
                            let (x, rtl) = n.line_x(&flow, at, wide, s.locale.rtl());
                            let down = at as i64 * i64::from(high);
                            let y = layout::place(i64::from(r.y) + down);
                            let across = self.across(&flow, at, &line);
                            for (from, to) in self.grounds(&flow, at, &line) {
                                // Such a line is set from the left.
                                let from = x + from.unwrap_or(0) - flow::INSIDE as i32;
                                let from = from.max(r.x);
                                let to = to.map_or(r.x + r.w as i32, |to| x + to);
                                let wide = (to - from).max(0) as u32;
                                c.fill(Rect::new(from, y, wide, high), rgb(theme.paper))
                            }
                            let (marked, caret) = self.marked(id, &flow, at, &line);
                            if !marked.is_empty() {
                                let (from, wide) = (marked.start as i32, marked.len() as u32);
                                let color = if focused {
                                    theme.inactive
                                } else {
                                    theme.pressed
                                };
                                c.fill(Rect::new(x + from, y, wide, n.line_height), rgb(color))
                            }
                            let y_text = y + lower as i32;
                            let mut draw = |c: &mut Canvas<'_>, x, line: &Line| {
                                let drawn = text.draw(c, (x, y_text), line, ink);
                                drawn.map_err(|_| Error::Text)
                            };
                            draw(c, x, &line)?;
                            if let Some((before, away)) = flow.sign(at) {
                                let sign = flow::SIGN.into();
                                let sign = self.texts.borrow_mut().draw_mixed(
                                    flow.look,
                                    sign,
                                    Vec::new(),
                                )?;
                                // Its space is between it and the words, on whichever side they are.
                                let x = if rtl {
                                    let dash = sign.prefix_width(1).div_ceil(scale.into());
                                    x + wide as i32 + away as i32 - dash as i32
                                } else {
                                    x + across(before) - away as i32
                                };
                                draw(c, x, &sign)?
                            }
                            // A key moves it, so a person has to see where it is.
                            if let Some(caret) = caret.filter(|_| focused) {
                                let last = r.x + r.w.saturating_sub(1) as i32;
                                let x = (x + caret as i32).min(last);
                                c.fill(Rect::new(x, y, 1, n.line_height), ink)
                            }
                        }
                    }
                    Kind::Button if n.tab == Some(true) => {
                        let w = width(&n.label)? as u32;
                        c.fill(r, rgb(theme.paper));
                        c.bevel(r, light, dark);
                        // Within the edge, so that the frame of the focus leaves it in sight.
                        let inner = r.w.saturating_sub(2);
                        c.fill(Rect::new(r.x + 1, r.y + 1, inner, 2), ink);
                        let x = r.x + r.w.saturating_sub(w) as i32 / 2;
                        draw(c, &n.label, x, y, ink)?
                    }
                    Kind::Button if n.beside.is_some() => {
                        let beside = n.beside.as_deref().unwrap_or_default();
                        let marked = n.latched || self.is_pressed(id) && active;
                        let (color, dim) = match marked {
                            true => (theme.title_text, theme.title_text),
                            false => (theme.ink, theme.inactive_text),
                        };
                        if marked {
                            c.fill(r, rgb(theme.title))
                        }
                        let (gap, wide) = (2 * gap, u32::from(scale));
                        let mut texts = self.texts.borrow_mut();
                        let mut room = r.w.saturating_sub(2 * gap as u32) * wide;
                        let mut end = r.x + r.w as i32 - gap;
                        // This one first: the name can come from outside, and has what is left.
                        for (label, color, last) in [(beside, dim, true), (&*n.label, color, false)]
                        {
                            let Some(label) = texts.fitting(Face::Ui, label, room)? else {
                                break;
                            };
                            let line = texts.draw(Face::Ui, &label)?;
                            let (w, h) =
                                (line.width().div_ceil(wide), line.height().div_ceil(wide));
                            end -= if last { w as i32 } else { 0 };
                            let x = if last { end } else { r.x + gap };
                            let y = r.y + r.h.saturating_sub(h) as i32 / 2;
                            text.draw(c, (x, y), &line, rgb(color))
                                .map_err(|_| Error::Text)?;
                            room = room.saturating_sub((w + 2 * gap as u32) * wide)
                        }
                    }
                    Kind::Button | Kind::MenuItem | Kind::Label => {
                        let w = width(&n.label)? as u32;
                        let mut x = n.text_x(w, s.locale.rtl());
                        if n.kind != Kind::Label {
                            let down = n.latched || self.is_pressed(id) && active;
                            let r = if n.default_button {
                                c.outline(r, rgb(theme.outline));
                                Rect::new(
                                    r.x + 2,
                                    r.y + 2,
                                    r.w.saturating_sub(4),
                                    r.h.saturating_sub(4),
                                )
                            } else {
                                r
                            };
                            if n.kind == Kind::Button && !n.quiet || down {
                                c.fill(r, rgb(if down { theme.pressed } else { theme.face }));
                                if down {
                                    c.bevel(r, dark, light)
                                } else {
                                    c.bevel(r, light, dark)
                                }
                            }
                            let arrow = if n.arrow { layout::ARROW } else { 0 };
                            x = r.x + r.w.saturating_sub(w + arrow) as i32 / 2 + i32::from(down);
                            if n.arrow {
                                let (x, y) = (x + w as i32 + 8, r.y + r.h as i32 / 2 - 1);
                                for row in 0..4 {
                                    let wide = 8 - 2 * row as u32;
                                    c.fill(Rect::new(x + row, y + row, wide, 1), ink)
                                }
                            }
                        }
                        draw(c, &n.label, x, y, ink)?
                    }
                    Kind::Field | Kind::Secret => {
                        if n.quiet {
                            if !on_ground(id) {
                                c.fill(r, rgb(theme.sheet))
                            }
                        } else {
                            c.fill(r, rgb(if enabled { theme.paper } else { theme.face }));
                            c.bevel(r, dark, light)
                        }
                        if n.has_bar() {
                            self.paint_bar(c, n, theme)
                        }
                        // Beside the labels, if there are any.
                        let r = n.text_place();
                        let y = edit::middle(r, height);
                        let d = n.field.display(n.kind == Kind::Secret);
                        let across = |end| d.across(end, scale, |str| Ok(line(str)?.width()));
                        let cursor = across(d.caret)?;
                        let (inner, x) = edit::place(r, gap, cursor);
                        let inner = layout::clip(n.text_clip(), inner);
                        c.with_clip(inner, |c| -> Result<(), Error> {
                            let a = across(d.range.start)?;
                            let b = across(d.range.end)?;
                            if b > a {
                                if d.composing {
                                    c.fill(
                                        Rect::new(x + a, y + height as i32 - 1, (b - a) as u32, 1),
                                        ink,
                                    )
                                } else {
                                    c.fill(
                                        Rect::new(x + a, y, (b - a) as u32, height),
                                        rgb(if focused {
                                            theme.inactive
                                        } else {
                                            theme.pressed
                                        }),
                                    )
                                }
                            }
                            let mut offset = 0;
                            if d.runs().next().is_none() && !n.hint.is_empty() {
                                draw(c, &n.hint, x + 1, y, rgb(theme.inactive_text))?
                            }
                            for run in d.runs() {
                                draw(c, run, x + across(offset)?, y, ink)?;
                                offset += run.len();
                            }
                            if focused {
                                c.fill(Rect::new(x + cursor, y, 1, height), ink)
                            }
                            Ok(())
                        })?
                    }
                    Kind::Chip => {
                        // The one with the focus is what the next key takes away.
                        let ground = if focused {
                            theme.inactive
                        } else if active && self.is_pressed(id) {
                            theme.pressed
                        } else {
                            theme.face
                        };
                        c.fill(r, rgb(ground));
                        c.bevel(r, light, dark);
                        let at = n.chip_text(s.locale.rtl());
                        let room = at.w * u32::from(scale);
                        let label = self.texts.borrow_mut().fitting(Face::Ui, &n.label, room)?;
                        if let Some(label) = label {
                            let w = width(&label)? as u32;
                            let x = at.x + s.locale.leading(at.w, w, 0) as i32;
                            draw(c, &label, x, y, ink)?
                        }
                    }
                    Kind::Remove => {
                        if active && self.is_pressed(id) {
                            c.fill(r, rgb(theme.pressed));
                            c.bevel(r, dark, light)
                        }
                        let (x, y) = (r.x + 5, r.y + 5);
                        for (from, to) in [(0, 7), (7, 0)] {
                            c.line((x, y + from), (x + 7, y + to), rgb(theme.inactive_text))
                        }
                    }
                    Kind::List if n.quiet => {
                        for (_, (key, label), place) in n.rows_in_place() {
                            let selected = n.is_selected(*key);
                            let (face, color) = match selected {
                                true => (Face::Title, ink),
                                false => (Face::Ui, rgb(theme.inactive_text)),
                            };
                            if selected {
                                c.fill(place, rgb(theme.face));
                                frame = place
                            }
                            let above = n.above_row(gap as u32) as i32;
                            let room = r.w.saturating_sub(5 * gap as u32) * u32::from(scale);
                            let mut texts = self.texts.borrow_mut();
                            if let Some(label) = texts.fitting(face, label, room)? {
                                let line = texts.draw(face, &label)?;
                                let at = (place.x + 5 * gap / 2, place.y + above);
                                text.draw(c, at, &line, color).map_err(|_| Error::Text)?
                            }
                        }
                    }
                    Kind::List | Kind::Menu => {
                        c.fill(r, rgb(theme.paper));
                        for (_, (key, label), place) in n.rows_in_place() {
                            let selected = n.is_selected(*key);
                            if selected {
                                c.fill(
                                    place,
                                    rgb(if focused { theme.title } else { theme.inactive }),
                                )
                            }
                            draw(
                                c,
                                label,
                                place.x + gap,
                                place.y + gap,
                                if selected && focused {
                                    rgb(theme.title_text)
                                } else {
                                    ink
                                },
                            )?;
                        }
                        c.outline(r, dark)
                    }
                    Kind::Table => self.paint_table(c, text, n, s, ink, focused)?,
                    Kind::Canvas => custom(id, r, c),
                    Kind::Scroll if n.has_bar() => self.paint_bar(c, n, theme),
                    Kind::Split(_) if n.has_bar() => {
                        let held = self.dragging() == Some(id);
                        c.fill(n.bar, rgb(if held { theme.pressed } else { theme.face }));
                        c.bevel(n.bar, light, dark);
                        // It is too narrow for a frame.
                        if focused {
                            c.fill(n.bar, rgb(theme.outline))
                        }
                    }
                    Kind::Dialog => c.bevel(r, light, dark),
                    _ => {}
                }
                let whole = match n.kind {
                    Kind::Table => self.focused_column().is_none(),
                    Kind::Paragraph => false,
                    // The caret shows where the keys go, or the label that has them.
                    Kind::Field => !n.quiet,
                    _ => !n.has_bar(),
                };
                if focused && whole {
                    c.outline(frame, rgb(theme.outline))
                }
                Ok(())
            })?;
        }
        // The frame of an area goes on top of what is in it, and that of a text is outside of it.
        if active
            && let Some(id) = self.focus
            && let n = &self.nodes[&id]
            && matches!(n.kind, Kind::Scroll | Kind::Paragraph)
        {
            c.outline(self.frame(id), rgb(theme.outline))
        }
        self.picture_painted(&shown, scale);
        self.texts.borrow_mut().end_paint();
        Ok(())
    }
}
