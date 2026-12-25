//! What moves a view: the wheel, the bar of a scroll area or a table, the divider of a split, and
//! keys.
use super::*;

/// The width of a scroll bar.
pub(super) const BAR: u32 = 14;
/// A shorter handle would be hard to hit.
const MIN_HANDLE: u32 = 16;
/// A divider is as narrow as the space between two elements, which is hard to hit. So a press this
/// near to it, on either side, takes it as well.
const DIVIDER_REACH: u32 = 4;
/// Between the frame of the focus and the texts in a scroll area.
const SPACE: u32 = 2;

/// How far a key moves a view. Down is positive. Lines and pages go less far where a line of a
/// [`Paragraph`](Kind::Paragraph) would pass that was never whole in view.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Step {
    Lines(i32),
    Pages(i32),
    Home,
    End,
}
/// The handle of a scroll bar or a divider while the button is down on it.
#[derive(Clone, Copy)]
pub(super) struct Drag {
    pub id: Id,
    /// Where the pointer holds it, from its start. Beside a divider this can be negative.
    pub grab: i32,
}
impl Node {
    /// The part of the bar that stands for what is in view.
    pub(super) fn handle(&self) -> Rect {
        let (room, all) = (u64::from(self.bar.h), u64::from(self.overflow));
        let size = room * room / (room + all).max(1);
        let size = size.max(MIN_HANDLE.into()).min(room);
        let (travel, scroll) = (room - size, u64::from(self.scroll).min(all));
        let mut down = (travel * scroll + all / 2) / all.max(1);
        // It is at an end only with the view there. So there is a place beside it to press as long as
        // the view can go on, if the bar has room for that.
        if scroll > 0 && scroll < all && travel > 1 {
            down = down.clamp(1, travel - 1)
        }
        let y = self.bar.y.saturating_add(down as i32);
        Rect::new(self.bar.x, y, self.bar.w, size as u32)
    }
    pub(super) fn list_rows_in_view(&self) -> u32 {
        (self.rect.h / self.line_height).max(1)
    }
    /// The first row in view when the last one is in view as well.
    pub(super) fn last_first_row(&self) -> u32 {
        (self.rows.len() as u32).saturating_sub(self.list_rows_in_view())
    }
    /// The top and the end of what should be seen: the chosen row of a list, or of a table the row
    /// that is wanted or else the lead. Without one it is all of the element.
    fn focal(&self) -> (i64, i64) {
        let (top, end) = span(self.rect);
        if let Some(t) = &self.table
            && let wanted = t.wanted.map(|(key, _)| key)
            && let Some(at) = wanted.or(t.picked.lead).and_then(|key| t.find(key))
        {
            let (body, row) = (span(self.body()), span(self.row_place(at)));
            let (start, stop) = (row.0.max(body.0), row.1.min(body.1));
            if start < stop {
                return (start, stop);
            }
        }
        let row = self.rows.iter().position(|row| Some(row.0) == self.chosen);
        if let Some(down) = row.and_then(|row| row.checked_sub(self.first_row())) {
            let above = i64::from(self.above_rows());
            let start = top + above + down as i64 * i64::from(self.line_height);
            if start < end {
                return (start, end.min(start + i64::from(self.line_height)));
            }
        }
        (top, end)
    }
}
/// How far it is until the next line of a text that is not whole in view is at the edge where the view
/// comes from. The text starts at `top` and is so `high`, and only its lines `within` can be seen.
fn next_line(
    (top, line, high): (i64, i64, i64),
    within: (i64, i64),
    view: (i64, i64),
    down: bool,
) -> Option<i64> {
    if line == 0 || line > view.1 - view.0 {
        return None;
    }
    let first = (within.0.max(top) - top + line - 1).div_euclid(line);
    let end = (within.1.min(top + high) - top).div_euclid(line);
    if down {
        let next = first.max((view.1 - top).div_euclid(line));
        (next < end).then(|| top + next * line - view.0)
    } else {
        // It ends where the one after it begins, and that one is the first with its top in view.
        let after = end.min((view.0 - top + line - 1).div_euclid(line));
        (after > first).then(|| view.1 - (top + after * line))
    }
}
fn span(r: Rect) -> (i64, i64) {
    (r.y.into(), i64::from(r.y) + i64::from(r.h))
}
impl Tree {
    /// Turn the wheel at a point. The innermost element there that can still move takes it all, and
    /// goes as far as with [`Step::Lines`].
    /// Returns whether one did.
    pub fn wheel(&mut self, x: i32, y: i32, lines: i32) -> bool {
        self.drag.is_none()
            && self
                .under(x, y)
                .is_some_and(|id| self.move_around(id, Step::Lines(lines)))
    }
    /// Move the scroll area that has the focus, or else the innermost around the focus that can
    /// still move. Returns whether one did.
    pub fn step(&mut self, by: Step) -> bool {
        let Some(id) = self.focus else { return false };
        // The keys of a list or a table move its chosen row, and never only its view.
        let n = &self.nodes[&id];
        let from = match n.kind {
            Kind::List | Kind::Menu | Kind::Table => n.parent,
            _ => Some(id),
        };
        from.is_some_and(|id| self.move_around(id, by))
    }
    fn move_around(&mut self, id: Id, by: Step) -> bool {
        // Its lines would pass unseen in an area that only shows a strip of itself. So first the one
        // around it brings it into view, if that can move.
        for strips in [false, true] {
            let mut cursor = Some(id);
            while let Some(i) = cursor {
                if (strips || !self.is_strip(i)) && self.move_view(i, by) {
                    return true;
                }
                cursor = self.nodes[&i].parent
            }
        }
        false
    }
    /// Whether an area has room for each line of its texts, but shows too little of itself for one.
    fn is_strip(&self, id: Id) -> bool {
        let n = &self.nodes[&id];
        if n.kind != Kind::Scroll || n.clip.h == n.rect.h {
            return false;
        }
        let texts = self.texts_in(id).into_iter();
        let lines = texts.map(|(id, _)| self.nodes[&id].line_height);
        lines
            .filter(|line| *line <= n.rect.h)
            .any(|line| line > n.clip.h)
    }
    /// The paragraphs in an area, each with the heights between which its lines can come into view. An
    /// area in this one shows only what is in its own view.
    fn texts_in(&self, id: Id) -> Vec<(Id, (i64, i64))> {
        let mut inside = vec![(id, (i64::MIN, i64::MAX))];
        let mut texts = Vec::new();
        while let Some((at, within)) = inside.pop() {
            let n = &self.nodes[&at];
            let within = match n.kind {
                Kind::Paragraph => {
                    texts.push((at, within));
                    continue;
                }
                Kind::Scroll if at != id => {
                    let (top, end) = span(n.rect);
                    (within.0.max(top), within.1.min(end))
                }
                _ => within,
            };
            let shown = n.children.iter().filter(|id| self.nodes[id].visible);
            inside.extend(shown.map(|id| (*id, within)))
        }
        texts
    }
    fn move_view(&mut self, id: Id, by: Step) -> bool {
        if !self.active(id) {
            return false;
        }
        let n = &self.nodes[&id];
        // A list counts in rows, and an area or a table in pixels.
        let (last, view, line) = match n.kind {
            Kind::Scroll => (n.overflow, n.rect.h, self.line()),
            Kind::Table => (n.overflow, n.body().h, n.line_height),
            // By whole lines of labels.
            Kind::Field if n.has_chips() => (
                n.overflow,
                n.rect.h / n.line_height * n.line_height,
                n.line_height,
            ),
            Kind::List | Kind::Menu => (n.last_first_row(), n.list_rows_in_view(), 1),
            _ => return false,
        };
        if last == 0 {
            return false;
        }
        // A line of the page before stays, to read on from.
        let page = view.saturating_sub(line).max(line);
        let far = |count: i32, size: u32| {
            let far = i64::from(count) * i64::from(size);
            i64::from(n.scroll) + self.no_line_passed(id, far)
        };
        let to = match by {
            // What is out of view itself would move where nobody sees it.
            Step::Lines(_) | Step::Pages(_) if n.clip == EMPTY => return false,
            Step::Lines(count) => far(count, line),
            Step::Pages(count) => far(count, page),
            Step::Home => 0,
            Step::End => last.into(),
        };
        self.scroll_to(id, to.clamp(0, last.into()) as u32)
    }
    /// How far a scroll area may move at once, if it should go so far. No line of a text may pass that is
    /// not whole in view before or after it. So the first one that is not whole comes to the edge at most.
    /// A line that is higher than the view does not count.
    fn no_line_passed(&self, id: Id, far: i64) -> i64 {
        let n = &self.nodes[&id];
        if n.kind != Kind::Scroll || far == 0 {
            return far;
        }
        // The places are those of the last layout, and it can have moved since.
        let moved = i64::from(n.scroll) - i64::from(n.placed);
        let (top, end) = span(n.clip);
        let view = (top + moved, end + moved);
        let mut most = far.abs();
        for (id, within) in self.texts_in(id) {
            let n = &self.nodes[&id];
            let place = (n.rect.y.into(), n.line_height.into(), n.rect.h.into());
            most = most.min(next_line(place, within, view, far > 0).unwrap_or(most))
        }
        most.max(1) * far.signum()
    }
    fn scroll_to(&mut self, id: Id, to: u32) -> bool {
        let n = self.nodes.get_mut(&id).unwrap();
        if n.scroll == to {
            return false;
        }
        n.scroll = to;
        n.at_end = to >= n.overflow;
        if let Some(t) = &mut n.table {
            t.wanted = None
        }
        if matches!(n.kind, Kind::Scroll | Kind::Table | Kind::Field) {
            self.invalidate(id)
        } else {
            n.loose = true;
            let clip = n.clip;
            self.mark(clip)
        }
        true
    }
    /// Where the focus is drawn, and what is drawn again when it comes or goes. Texts begin right
    /// at the side of a scroll area, so its frame is a little outside, if the window goes on there.
    pub(super) fn frame(&self, id: Id) -> Rect {
        let n = &self.nodes[&id];
        let mut frame = n.clip;
        if n.kind == Kind::Paragraph && frame != EMPTY {
            return self.text_frame(id);
        }
        if n.kind != Kind::Scroll || !n.has_bar() || frame == EMPTY {
            return frame;
        }
        if !self.rtl() {
            frame.x -= SPACE as i32
        }
        frame.w += SPACE;
        let mut around = n.parent;
        while let Some(i) = around {
            let n = &self.nodes[&i];
            if n.kind == Kind::Scroll {
                frame = layout::clip(n.clip, frame)
            }
            around = n.parent
        }
        layout::clip(self.viewport, frame)
    }
    /// The frame of a text is outside of it on all sides, as there is nothing between its letters and its
    /// edge. In a scroll area that is only so at the sides.
    fn text_frame(&self, id: Id) -> Rect {
        let wider = |r: Rect, x: u32, y: u32| {
            let (left, top) = (r.x.saturating_sub(x as i32), r.y.saturating_sub(y as i32));
            Rect::new(left, top, r.w + 2 * x, r.h + 2 * y)
        };
        let n = &self.nodes[&id];
        let mut frame = wider(n.clip, SPACE, SPACE);
        let mut around = n.parent;
        while let Some(i) = around {
            let n = &self.nodes[&i];
            if n.kind == Kind::Scroll {
                frame = layout::clip(wider(n.clip, SPACE, 0), frame)
            }
            around = n.parent
        }
        layout::clip(self.viewport, frame)
    }
    /// Press what a point holds of a scroll bar or a divider. Returns whether there is one, and
    /// then the press is not for the element there. The focus stays where it is.
    pub fn press_bar(&mut self, x: i32, y: i32) -> bool {
        self.let_go();
        let Some(id) = self.bar_at(x, y) else {
            return false;
        };
        // Without a bar, whoever takes the press decides whether it ends a composition.
        self.reset();
        let n = &self.nodes[&id];
        let grab = if let Kind::Split(_) = n.kind {
            x - n.bar.x
        } else {
            let handle = n.handle();
            if !contains(handle, x, y) {
                self.move_view(id, Step::Pages(if y < handle.y { -1 } else { 1 }));
                return true;
            }
            y - handle.y
        };
        self.drag = Some(Drag { id, grab });
        self.mark(self.nodes[&id].clip);
        true
    }
    /// The scroll area, table or split whose bar or divider takes a press at a point. Such a press
    /// is not for the element there.
    pub fn bar_at(&self, x: i32, y: i32) -> Option<Id> {
        let id = self.under(x, y)?;
        // On its own pixels each comes first. Beside a divider is mostly another element.
        if contains(self.nodes[&id].bar, x, y) {
            return self.active(id).then_some(id);
        }
        let near = |id: &Id| {
            let n = &self.nodes[id];
            let left = n.bar.x.saturating_sub(DIVIDER_REACH as i32);
            let wide = Rect::new(left, n.bar.y, n.bar.w + 2 * DIVIDER_REACH, n.bar.h);
            matches!(n.kind, Kind::Split(_)) && n.has_bar() && contains(wide, x, y)
        };
        std::iter::successors(Some(id), |id| self.nodes[id].parent)
            .find(near)
            .filter(|id| self.active(*id))
    }
    /// The scroll area, table or split whose handle or divider is held, from the press to the
    /// release.
    pub fn dragging(&self) -> Option<Id> {
        self.drag.map(|drag| drag.id)
    }
    /// The pointer moved, maybe outside the window. Without a held handle nothing happens.
    pub fn drag(&mut self, x: i32, y: i32) {
        let Some(Drag { id, grab }) = self.drag else {
            return;
        };
        let n = &self.nodes[&id];
        if !n.has_bar() {
            return;
        }
        if let Kind::Split(_) = n.kind {
            self.move_divider(id, i64::from(x) - i64::from(grab));
            return;
        }
        let handle = n.handle();
        let travel = i64::from(n.bar.h - handle.h);
        let wanted = i64::from(y) - i64::from(grab) - i64::from(n.bar.y);
        // One pixel of the bar can stand for many of the content. So where the handle stays, the
        // content stays too. But who pulls beyond the end of the bar wants the very end.
        if wanted != i64::from(handle.y) - i64::from(n.bar.y) {
            let last = i64::from(n.overflow);
            let to = match wanted {
                ..=0 => 0,
                _ if wanted >= travel => last,
                _ => (wanted * last + travel / 2) / travel,
            };
            self.scroll_to(id, to as u32);
        }
    }
    /// End a drag without a release, as when the window loses the pointer.
    pub fn let_go(&mut self) {
        if let Some(drag) = self.drag.take() {
            self.mark(self.nodes[&drag.id].clip)
        }
    }
    /// How a split is divided now, in thousandths for the first part.
    pub fn share(&self, id: Id) -> Option<u16> {
        match self.nodes.get(&id)?.kind {
            Kind::Split(share) => Some(share),
            _ => None,
        }
    }
    /// Move the divider that has the focus by a key: a step to a side of the screen, or as far as
    /// the first part gets small or large. Returns whether it moved.
    pub fn step_split(&mut self, to: Direction) -> bool {
        let Some(id) = self.focus.filter(|&id| self.share(id).is_some()) else {
            return false;
        };
        let n = &self.nodes[&id];
        let line = i64::from(self.line());
        let at = i64::from(n.bar.x);
        let (left, right) = (n.rect.x.into(), i64::from(n.rect.x) + i64::from(n.rect.w));
        let left = match to {
            Direction::Left => at - line,
            Direction::Right => at + line,
            Direction::Home if self.rtl() => right,
            Direction::End if !self.rtl() => right,
            Direction::Home | Direction::End => left,
        };
        self.move_divider(id, left)
    }
    /// Bring the left side of a divider as near to `left` as both parts allow.
    fn move_divider(&mut self, id: Id, left: i64) -> bool {
        let n = &self.nodes[&id];
        let mins = self.tracks(id).cols;
        let room = n.rect.w.saturating_sub(n.bar.w);
        if mins.len() != 2 || u64::from(mins[0]) + u64::from(mins[1]) > room.into() {
            return false;
        }
        // The first part is on the right in a locale that runs to the left.
        let first = |left: i64| {
            let from_left = left - i64::from(n.rect.x);
            if self.rtl() {
                i64::from(room) - from_left
            } else {
                from_left
            }
        };
        let to = first(left).clamp(mins[0].into(), (room - mins[1]).into());
        if to == first(n.bar.x.into()) {
            return false;
        }
        // Rounded up, as the layout rounds down.
        let share = (to as u64 * 1000).div_ceil(room.into());
        self.nodes.get_mut(&id).unwrap().kind = Kind::Split(share as u16);
        self.invalidate(id);
        true
    }
    /// The top and the end of what [`reveal`](Self::reveal) brings into view.
    fn wanted(&self, id: Id) -> (i64, i64) {
        let n = &self.nodes[&id];
        if self.focus == Some(id) && self.focused_column().is_some() {
            span(n.head_place((n.rect.x, n.rect.w)))
        } else {
            n.focal()
        }
    }
    /// Whether all that [`reveal`](Self::reveal) would bring is in view as the last layout has it, or
    /// fills the view.
    pub fn is_revealed(&self, id: Id) -> bool {
        let Some(n) = self.nodes.get(&id) else {
            return false;
        };
        let around = n.parent.map_or(self.viewport, |id| self.nodes[&id].clip);
        let ((top, end), (first, last)) = (self.wanted(id), span(around));
        let (whole, fills) = (top >= first && end <= last, top <= first && end >= last);
        n.clip != EMPTY && (whole || fills)
    }
    /// Scroll the areas around an element so that it can be seen, or of a list its chosen row, or
    /// of a table its lead or the name that has the focus. A field with labels shows its text. Before a
    /// layout nothing has a place yet, and nothing happens.
    pub fn reveal(&mut self, id: Id) {
        if self.active(id) {
            self.bring_into_view(id, self.wanted(id), false);
            let n = &self.nodes[&id];
            if n.has_chips() {
                self.scroll_to(id, n.overflow);
            }
        }
    }
    /// The same for an element that was in view before everything got another place. An area that
    /// follows its end stays there, as more is to come.
    pub fn keep_revealed(&mut self, id: Id) {
        if self.active(id) {
            self.bring_into_view(id, self.wanted(id), true)
        }
    }
    /// The same for what is between two heights in this element.
    pub(super) fn bring_into_view(
        &mut self,
        id: Id,
        (mut top, mut end): (i64, i64),
        follows: bool,
    ) {
        if self.needs_layout || !self.active(id) {
            return;
        }
        let mut cursor = self.nodes[&id].parent;
        while let Some(i) = cursor {
            let n = &self.nodes[&i];
            cursor = n.parent;
            if n.overflow == 0 {
                continue;
            }
            let (first, last) = if n.has_chips() {
                chips::between(n.rect)
            } else {
                span(n.rect)
            };
            let (above, below) = (top - first, end - last);
            // The shortest way. What is larger than the view may stay if it fills it.
            let by = match (above < 0, below > 0) {
                _ if follows && n.follow_end && n.at_end => 0,
                (true, false) => above.max(below),
                (false, true) => above.min(below),
                _ => 0,
            };
            let from = i64::from(n.scroll);
            let to = (from + by).clamp(0, n.overflow.into());
            self.scroll_to(i, to as u32);
            // The areas further out can only show what this one shows.
            top = (top + from - to).clamp(first, last);
            end = (end + from - to).clamp(first, last);
        }
    }
}
