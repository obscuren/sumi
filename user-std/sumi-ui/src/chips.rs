//! The labels in a field: what goes along with its text. They come first and the text after them, in as
//! many lines as they need. The field grows with these up to three, and scrolls what is more.
//!
//! Where they are never follows from the text, so typing moves none of them.
use super::*;
use layout::{beside_bar, clip, place};
use sumi_style::{CHIP_GAP_PX, CHIP_HEIGHT_PX, FIELD_ROW_PX};

const GAP: u32 = CHIP_GAP_PX as u32;
/// Between the edge of the field and what is in it.
const EDGE: u32 = (FIELD_ROW_PX - CHIP_HEIGHT_PX) as u32 / 2;
/// So many lines a field asks for at most.
const LINES: u32 = 3;
/// With less room than this beside the last label, the text has a line of its own.
const TEXT: u32 = 60;
/// From the side where a label begins to its letters.
const BEFORE: u32 = 9;
/// The `×` of a label, and what is before and behind it.
const CROSS: u32 = 18;
const BEFORE_CROSS: u32 = 7;
const BEHIND_CROSS: u32 = 4;

/// Something in a field from its start to its end, and in which line.
#[derive(Clone, Copy)]
struct Spot {
    line: u32,
    from: u32,
    wide: u32,
}
struct Lines {
    chips: Vec<(Id, Spot)>,
    text: Spot,
}
impl Lines {
    fn count(&self) -> u32 {
        self.text.line + 1
    }
}
impl Node {
    pub(super) fn has_chips(&self) -> bool {
        self.kind == Kind::Field && !self.children.is_empty()
    }
    /// Where the text of a field has room.
    pub(super) fn text_place(&self) -> Rect {
        if self.has_chips() {
            self.text_place
        } else {
            self.rect
        }
    }
    /// What is in view of the inside of a field.
    pub(super) fn text_clip(&self) -> Rect {
        if !self.has_chips() {
            return self.clip;
        }
        clip(
            self.clip,
            self.inside(self.bar != EMPTY && self.bar.x <= self.rect.x + 1),
        )
    }
    /// Within its edge, and beside its bar.
    fn inside(&self, bar_first: bool) -> Rect {
        let r = within_edge(self.rect);
        if self.bar == EMPTY {
            r
        } else {
            beside_bar(r, bar_first).1
        }
    }
    /// The part of a label that its letters have.
    pub(super) fn chip_text(&self, rtl: bool) -> Rect {
        let behind = behind_text(!self.children.is_empty());
        let x = if rtl { behind } else { BEFORE };
        Rect::new(
            self.rect.x.saturating_add(x as i32),
            self.rect.y,
            self.rect.w.saturating_sub(BEFORE + behind),
            self.rect.h,
        )
    }
    /// From one line of labels to the next, with letters that are so high.
    pub(super) fn chip_line(high: u32) -> u32 {
        chip_height(high) + GAP
    }
    /// How high a label is, and how wide with a text of this size.
    pub(super) fn chip_size(&self, w: u32, h: u32) -> Size {
        Size {
            w: BEFORE + w + behind_text(!self.children.is_empty()),
            h: chip_height(h),
        }
    }
}
fn behind_text(cross: bool) -> u32 {
    if cross {
        BEFORE_CROSS + CROSS + BEHIND_CROSS
    } else {
        BEFORE
    }
}
/// Large letters need more than the usual height.
fn chip_height(line: u32) -> u32 {
    (CHIP_HEIGHT_PX as u32).max(line + 4)
}
fn within_edge(r: Rect) -> Rect {
    Rect::new(
        r.x.saturating_add(1),
        r.y.saturating_add(1),
        r.w.saturating_sub(2),
        r.h.saturating_sub(2),
    )
}
/// The heights between which a label in this field is whole in view.
pub(super) fn between(r: Rect) -> (i64, i64) {
    let (top, end) = (i64::from(r.y), i64::from(r.y) + i64::from(r.h));
    (top + i64::from(EDGE), end - i64::from(EDGE))
}
/// The size of the `×`.
pub(super) const CROSSED: Size = Size { w: CROSS, h: CROSS };

impl Tree {
    /// How high a field with so many lines is.
    fn high(&self, lines: u32) -> u32 {
        let line = self.basis.map_or(0, |basis| basis.style.line_height());
        let lines = lines.saturating_mul(chip_height(line) + GAP);
        (lines + 2 * EDGE - GAP).min(MAX_CONTENT)
    }
    /// How high a field with labels wants to be at this width.
    pub(super) fn chips_height(&self, id: Id, w: u32) -> u32 {
        self.high(self.chip_lines(id, w).count().min(LINES))
    }
    /// In which line each label is in a field of this width, and where the text is.
    fn chip_lines(&self, id: Id, w: u32) -> Lines {
        let room = w.saturating_sub(2 * EDGE);
        let (mut line, mut used) = (0, 0);
        let mut chips = Vec::new();
        // Where the next one begins, or a new line if that leaves it too little.
        let mut next = |least: u32| {
            if used > 0 && used + GAP + least > room {
                (line, used) = (line + 1, 0)
            }
            let from = if used > 0 { used + GAP } else { 0 };
            used = from + least;
            Spot {
                line,
                from,
                wide: least,
            }
        };
        for child in &self.nodes[&id].children {
            let n = &self.nodes[child];
            if n.visible {
                chips.push((*child, next(n.preferred.w.min(room))))
            }
        }
        let text = next(TEXT);
        Lines {
            chips,
            text: Spot {
                wide: room.saturating_sub(text.from),
                ..text
            },
        }
    }
    /// Place what is in a field with labels.
    pub(super) fn arrange_chips(&mut self, id: Id, gap: u32, rtl: bool) {
        let r = self.nodes[&id].rect;
        let mut lines = self.chip_lines(id, r.w);
        let mut inside = r;
        let mut bar = EMPTY;
        if self.high(lines.count()) > r.h {
            let (side, rest) = beside_bar(within_edge(r), rtl);
            // With the edge that `rest` is without.
            inside = Rect::new(rest.x.saturating_sub(1), r.y, rest.w + 2, r.h);
            bar = side;
            lines = self.chip_lines(id, inside.w)
        }
        let content = self.high(lines.count());
        let line = self.high(1) - 2 * EDGE;
        let n = self.nodes.get_mut(&id).unwrap();
        n.bar = bar;
        n.overflow = content.saturating_sub(r.h);
        // The text is in the last line. It stays in view until the person scrolls up.
        if n.at_end || n.scroll > n.overflow {
            n.scroll = n.overflow
        }
        n.at_end = n.scroll == n.overflow;
        n.placed = n.scroll;
        let above = i64::from(EDGE) + i64::from(r.h.saturating_sub(content) / 2);
        let top = i64::from(r.y) + above - i64::from(n.scroll);
        let spot = |its: Spot, more: u32| {
            let from = if rtl {
                inside.w.saturating_sub(EDGE + its.from + its.wide)
            } else {
                EDGE + its.from
            };
            let down = i64::from(its.line) * i64::from(line + GAP);
            Rect::new(
                place(i64::from(inside.x) + i64::from(from) - i64::from(more)),
                place(top + down),
                its.wide + 2 * more,
                line,
            )
        };
        // The painter keeps the text away from the sides of its place.
        n.text_place = spot(lines.text, gap);
        let view = n.text_clip();
        for child in n.children.clone() {
            if !self.nodes[&child].visible {
                self.hide(child)
            }
        }
        let mut in_view: Option<Range<usize>> = None;
        for (child, its) in lines.chips {
            if self.arrange(child, spot(its, 0), view, gap, rtl) {
                let all = &self.nodes[&id].children;
                let at = all.iter().position(|id| *id == child).unwrap();
                in_view = Some(in_view.map_or(at, |view| view.start)..at + 1)
            }
        }
        self.nodes.get_mut(&id).unwrap().in_view = in_view.unwrap_or_default()
    }
    /// Place the `×` of a label.
    pub(super) fn arrange_cross(&mut self, id: Id, gap: u32, rtl: bool) {
        let n = &self.nodes[&id];
        let Some(&cross) = n.children.first() else {
            return;
        };
        let r = n.rect;
        let from_end = CROSS + BEHIND_CROSS;
        // A label that is narrower than this shows none.
        let place = Rect::new(
            r.x + if rtl {
                BEHIND_CROSS as i32
            } else {
                r.w.saturating_sub(from_end) as i32
            },
            r.y + r.h.saturating_sub(CROSS) as i32 / 2,
            if r.w < from_end { 0 } else { CROSS },
            CROSS,
        );
        let clip = n.clip;
        let seen = self.arrange(cross, place, clip, gap, rtl);
        self.nodes.get_mut(&id).unwrap().in_view = 0..usize::from(seen)
    }
    /// The field that this label or its `×` is in.
    pub fn field_of(&self, id: Id) -> Option<Id> {
        let chip = self.chip_of(id)?;
        self.nodes[&chip].parent
    }
    /// Whether a person can read at least the first letter of this label. All other elements count.
    pub(super) fn is_named(&self, n: &Node, scale: u8) -> bool {
        if n.kind != Kind::Chip || n.label.is_empty() {
            return true;
        }
        let room = n.chip_text(false).w * u32::from(scale);
        let mut texts = self.texts.borrow_mut();
        let shown = texts.fitting(Face::Ui, &n.label, room);
        shown.is_ok_and(|shown| shown.is_some_and(|shown| shown != "…" || &*n.label == "…"))
    }
    /// This label, or the one with this `×`.
    fn chip_of(&self, id: Id) -> Option<Id> {
        let n = self.nodes.get(&id)?;
        match n.kind {
            Kind::Chip => Some(id),
            Kind::Remove => n.parent,
            _ => None,
        }
    }
    /// The `×` of a label, if it can be removed.
    pub fn cross_of(&self, chip: Id) -> Option<Id> {
        let n = self.nodes.get(&chip).filter(|n| n.kind == Kind::Chip)?;
        n.children.first().copied()
    }
    /// The label with which the keys go on from the start of the text in the field with the focus, as
    /// nothing before it is left to delete or to go to. None if the caret is elsewhere, or if something
    /// is selected or composed.
    pub fn chip_before_caret(&self) -> Option<Id> {
        let id = self.focus?;
        let n = &self.nodes[&id];
        if n.kind != Kind::Field || !n.field.is_at_start() {
            return None;
        }
        n.children
            .iter()
            .rev()
            .find(|id| self.active(**id))
            .copied()
    }
    /// Move the focus from a label to the one before or behind it, and from the last one to the text.
    /// Returns whether a label has the focus.
    pub fn step_chip(&mut self, back: bool) -> bool {
        let Some((chip, field)) = self.focus.and_then(|id| Some((id, self.field_of(id)?))) else {
            return false;
        };
        let all = &self.nodes[&field].children;
        let at = all.iter().position(|id| *id == chip).unwrap_or(0);
        let on = |id: &&Id| self.active(**id);
        let to = if back {
            all[..at].iter().rev().find(on)
        } else {
            all[at + 1..].iter().find(on).or(Some(&field))
        };
        if let Some(to) = to.copied()
            && self.focus(to).is_ok()
        {
            if to == field {
                let _ = self.edit(Edit::Move(Direction::Home, false));
            }
            self.reveal(to)
        }
        true
    }
}
