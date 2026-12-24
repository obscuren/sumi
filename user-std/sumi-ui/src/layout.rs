use super::{scrollbar::BAR, texts::Style, *};
use sumi_gfx::text::Face;

/// Everything outside the tree that sizes and places follow from.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct Basis {
    pub(super) style: Style,
    pub(super) gap: u32,
    rtl: bool,
}
impl Basis {
    /// A line of text with the space to the next one.
    fn line(&self) -> u32 {
        self.style.line_height() + self.gap
    }
}
pub(super) fn clip(parent: Rect, r: Rect) -> Rect {
    let end = |at: i32, size: u32| i64::from(at) + i64::from(size);
    let (x, y) = (r.x.max(parent.x), r.y.max(parent.y));
    let right = end(r.x, r.w).min(end(parent.x, parent.w)) - i64::from(x);
    let bottom = end(r.y, r.h).min(end(parent.y, parent.h)) - i64::from(y);
    if right <= 0 || bottom <= 0 {
        return EMPTY;
    }
    Rect::new(x, y, right as u32, bottom as u32)
}
/// The nearest place there is a number for.
pub(super) fn place(at: i64) -> i32 {
    at.clamp(i32::MIN.into(), i32::MAX.into()) as i32
}
/// The place of a scroll bar in a rectangle, at the side where a line ends, and the rest of it.
pub(super) fn beside_bar(r: Rect, rtl: bool) -> (Rect, Rect) {
    let w = BAR.min(r.w);
    let left = i64::from(r.x);
    let right = place(left + i64::from(r.w) - i64::from(w));
    let rest = if rtl { place(left + i64::from(w)) } else { r.x };
    (
        Rect::new(if rtl { r.x } else { right }, r.y, w, r.h),
        Rect::new(rest, r.y, r.w - w, r.h),
    )
}
fn axis(kind: Kind, count: usize) -> (usize, usize) {
    let cols = match kind {
        Kind::MenuBar | Kind::Row | Kind::Split(_) | Kind::StatusBar => count,
        Kind::Grid(c) => c as usize,
        _ => 1,
    }
    .max(1)
    .min(count.max(1));
    (cols, count.div_ceil(cols))
}
pub(super) fn distribute(sizes: &mut [u32], weights: &[u32], available: u32, gap: u32) {
    let mut remaining = available.saturating_sub(total(sizes, gap));
    let mut sum = weights.iter().sum::<u32>();
    for (size, &weight) in sizes.iter_mut().zip(weights) {
        if sum == 0 {
            break;
        }
        let share = (u64::from(remaining) * u64::from(weight) / u64::from(sum)) as u32;
        *size += share;
        remaining -= share;
        sum -= weight;
    }
}
fn total(items: &[u32], gap: u32) -> u32 {
    let gaps = gap.saturating_mul(items.len().saturating_sub(1) as u32);
    items
        .iter()
        .fold(gaps, |sum, &item| sum.saturating_add(item))
}
pub(super) struct Tracks {
    /// The visible children, with their place among all.
    ids: Vec<(usize, Id)>,
    pub(super) cols: Vec<u32>,
    rows: Vec<u32>,
    cx: Vec<u32>,
    cy: Vec<u32>,
}
impl Tree {
    pub(super) fn line(&self) -> u32 {
        self.basis.map_or(1, |basis| basis.line())
    }
    pub(super) fn rtl(&self) -> bool {
        self.basis.is_some_and(|basis| basis.rtl)
    }
    pub(super) fn tracks(&self, id: Id) -> Tracks {
        let n = &self.nodes[&id];
        let children = n.children.iter().map(|i| &self.nodes[i]).enumerate();
        let shown: Vec<_> = children.filter(|(_, child)| child.visible).collect();
        let (cols, rows) = axis(n.kind, shown.len());
        let mut t = Tracks {
            ids: shown.iter().map(|(i, child)| (*i, child.id)).collect(),
            cols: vec![0; cols],
            rows: vec![0; rows],
            cx: vec![0; cols],
            cy: vec![0; rows],
        };
        for (i, (_, child)) in shown.into_iter().enumerate() {
            let (x, y) = (i % cols, i / cols);
            t.cols[x] = t.cols[x].max(child.preferred.w);
            t.rows[y] = t.rows[y].max(child.preferred.h);
            t.cx[x] = t.cx[x].max(child.grow.into());
            t.cy[y] = t.cy[y].max(child.grow.into());
        }
        t
    }
    fn measure(&mut self, id: Id, gap: u32, scale: u32) -> Result<(), Error> {
        let n = self.nodes.get_mut(&id).unwrap();
        if n.state != State::Stale {
            return Ok(());
        }
        let children = std::mem::take(&mut n.children);
        let measured = children
            .iter()
            .try_for_each(|&child| self.measure(child, gap, scale));
        self.nodes.get_mut(&id).unwrap().children = children;
        measured?;
        let n = &self.nodes[&id];
        let mut size = n.min;
        let most = if n.kind.container() {
            MAX_CONTENT
        } else {
            MAX_SIZE
        };
        if n.kind.container() {
            let t = self.tracks(id);
            if n.kind != Kind::Scroll {
                size.w = size.w.max(total(&t.cols, gap)).min(most);
                size.h = size.h.max(total(&t.rows, gap)).min(most);
            }
            // Room for one line, and above it for the line that parts it from the window.
            if n.kind == Kind::StatusBar {
                size.h = size.h.max(self.line() + gap)
            }
        }
        let texts = self.texts.get_mut();
        let n = self.nodes.get_mut(&id).unwrap();
        if !n.kind.container() && n.kind != Kind::Canvas {
            let face = if matches!(n.kind, Kind::Field | Kind::Secret) {
                Face::Mono
            } else {
                Face::Ui
            };
            let l = texts.size(face, &mut n.label)?;
            let w = l.w.div_ceil(scale);
            let h = l.h.div_ceil(scale);
            let padding = if n.kind == Kind::Label { 0 } else { gap };
            let extra = if matches!(n.kind, Kind::Checkbox | Kind::Radio) {
                18
            } else {
                0
            };
            size.w = size.w.max(w + extra + 4 * padding).min(MAX_SIZE);
            size.h = size.h.max(h + 2 * padding).min(MAX_SIZE);
            if matches!(n.kind, Kind::Menu | Kind::List) {
                // Every text of a face is equally high.
                n.line_height = h + 2 * gap;
                // One that may grow asks for little, and gets what is left. If it asked for its
                // longest row, a long name would push away what is beside it, also in a split that
                // a person set. In a column its width is that of the column, or this little one if
                // the column does not grow. One with `grow(0)` asks for its longest row.
                let most = if n.grow > 0 {
                    4 * n.line_height
                } else {
                    MAX_SIZE
                };
                for (_, label) in &mut n.rows {
                    let w = texts.size(face, label)?.w.div_ceil(scale);
                    size.w = size.w.max((w + 4 * gap).min(most))
                }
                size.h = size.h.max(n.line_height * n.rows.len().min(8) as u32);
            }
            if n.kind == Kind::Table {
                // Its columns take the room there is, so none is asked for them. One that grows
                // asks for one row. If it asked for more, a low window would cut off its end, where
                // no scrolling gets to.
                n.line_height = h + 2 * gap;
                let most = if n.grow > 0 { 1 } else { 8 };
                let rows = n.table.as_ref().map_or(0, |t| t.len().min(most));
                size.h = size.h.max(n.line_height * (1 + rows as u32));
            }
        }
        let inset = u32::from(n.padding) * 2;
        size.w = (size.w + inset).min(most);
        size.h = (size.h + inset).min(most);
        n.preferred = size;
        n.state = State::Measured;
        Ok(())
    }
    pub fn layout(&mut self, w: u32, h: u32, scale: u8, s: &Snapshot) -> Result<(), Error> {
        if w > MAX_SIZE || h > MAX_SIZE || !(1..=2).contains(&scale) {
            return Err(Error::Limit);
        }
        let viewport = Rect::new(0, 0, w, h);
        let tag = Some((s.session, s.revision, scale));
        if self.snapshot == tag && viewport == self.viewport && !self.needs_layout {
            return Ok(());
        }
        let basis = Basis {
            style: Style::new(s, scale),
            gap: s.theme.spacing.into(),
            rtl: s.locale.rtl(),
        };
        if self.basis != Some(basis) {
            for n in self.nodes.values_mut() {
                n.state = State::Stale
            }
            self.basis = Some(basis);
        }
        self.texts.get_mut().style(basis.style);
        self.measure(self.root, basis.gap, scale.into())?;
        self.texts.get_mut().prune();
        self.viewport = viewport;
        self.arrange(self.root, viewport, viewport, basis.gap, basis.rtl);
        self.read_tables();
        self.mark(viewport);
        self.snapshot = tag;
        self.needs_layout = false;
        // Geometry changes invalidate the press of an element, but not that of a row, which knows
        // where the row was, and not an active composition.
        self.pressed = None;
        // An area that shows all it has takes no focus.
        self.focus = self.focus.filter(|id| self.nodes[id].focusable());
        Ok(())
    }
    /// Clear the places in a hidden branch.
    fn hide(&mut self, id: Id) {
        let n = self.nodes.get_mut(&id).unwrap();
        if n.state == State::Hidden {
            return;
        }
        n.state = State::Hidden;
        n.rect = EMPTY;
        n.clip = EMPTY;
        n.bar = EMPTY;
        n.overflow = 0;
        if let Some(t) = &mut n.table {
            t.places.clear();
            t.shown = None
        }
        for i in 0..n.children.len() {
            self.hide(self.nodes[&id].children[i])
        }
    }
    /// Place a branch, and return whether any of it can be seen.
    fn arrange(&mut self, id: Id, r: Rect, parent: Rect, gap: u32, rtl: bool) -> bool {
        let n = self.nodes.get_mut(&id).unwrap();
        if !n.visible {
            self.hide(id);
            return false;
        }
        let pad = u32::from(n.padding);
        let r = Rect::new(
            r.x.saturating_add(pad as i32),
            r.y.saturating_add(pad as i32),
            r.w.saturating_sub(2 * pad),
            r.h.saturating_sub(2 * pad),
        );
        let area = clip(parent, r);
        let seen = area != EMPTY;
        // The places inside follow from these two and from what `same` compares.
        if n.state == State::Placed && n.rect == r && n.clip == area {
            return seen;
        }
        self.arranged = self.arranged.saturating_add(1);
        n.state = State::Placed;
        n.rect = r;
        n.clip = area;
        n.in_view = 0..0;
        n.bar = EMPTY;
        n.overflow = 0;
        if matches!(n.kind, Kind::Menu | Kind::List) {
            if n.loose {
                n.scroll = n.scroll.min(n.last_first_row())
            } else {
                n.reveal_row()
            }
        }
        if n.kind == Kind::Table {
            n.arrange_table(rtl)
        }
        let kind = n.kind;
        if !kind.container() {
            return seen;
        }
        let all = n.children.len();
        let mut tracks = self.tracks(id);
        let cols = tracks.cols.len();
        if tracks.ids.len() < all {
            for i in 0..all {
                let child = self.nodes[&id].children[i];
                if !self.nodes[&child].visible {
                    self.hide(child)
                }
            }
        }
        if tracks.ids.is_empty() {
            return seen;
        }
        let content = total(&tracks.rows, gap);
        // The bar of a scroll area, and the room it leaves.
        let (mut bar, mut r) = (EMPTY, r);
        if kind == Kind::Scroll && content > r.h {
            (bar, r) = beside_bar(r, rtl)
        }
        let area = clip(area, r);
        if let Kind::Split(share) = kind
            && cols == 2
        {
            let avail = r.w.saturating_sub(gap);
            let first = ((u64::from(avail) * u64::from(share) / 1000) as u32)
                .min(avail.saturating_sub(tracks.cols[1]))
                .max(tracks.cols[0]);
            tracks.cols[0] = first;
            let x = if rtl {
                i64::from(r.x) + i64::from(avail) - i64::from(first)
            } else {
                i64::from(r.x) + i64::from(first)
            };
            bar = Rect::new(place(x), r.y, gap.min(r.w), r.h);
            tracks.cols[1] = tracks.cols[1].max(avail.saturating_sub(first));
        } else {
            if cols == 1 {
                tracks.cols[0] = tracks.cols[0].max(r.w)
            }
            distribute(&mut tracks.cols, &tracks.cx, r.w, gap);
        }
        if tracks.rows.len() == 1
            && matches!(
                kind,
                Kind::MenuBar | Kind::Row | Kind::Split(_) | Kind::StatusBar
            )
        {
            tracks.rows[0] = tracks.rows[0].max(r.h)
        }
        distribute(&mut tracks.rows, &tracks.cy, r.h, gap);
        let n = self.nodes.get_mut(&id).unwrap();
        n.bar = bar;
        if kind == Kind::Scroll {
            n.overflow = content.saturating_sub(r.h);
            n.scroll = n.scroll.min(n.overflow)
        }
        let mut y = i64::from(r.y) - i64::from(n.scroll);
        let mut in_view: Option<Range<usize>> = None;
        for (row, children) in tracks.ids.chunks(cols).enumerate() {
            let mut dx = 0i64;
            let h = tracks.rows[row];
            for (col, &(index, child)) in children.iter().enumerate() {
                let w = tracks.cols[col];
                let x = if rtl {
                    i64::from(r.x) + i64::from(r.w) - dx - i64::from(w)
                } else {
                    i64::from(r.x) + dx
                };
                let mut ch = h;
                if kind == Kind::Row
                    && let n = &self.nodes[&child]
                    && matches!(
                        n.kind,
                        Kind::Button | Kind::Checkbox | Kind::Radio | Kind::Progress
                    )
                {
                    ch = h.min(n.preferred.h)
                }
                let y = y + i64::from((h - ch) / 2);
                let rect = Rect::new(place(x), place(y), w, ch);
                if self.arrange(child, rect, area, gap, rtl) {
                    let first = in_view.map_or(index, |view| view.start);
                    in_view = Some(first..index + 1)
                }
                dx += i64::from(w) + i64::from(gap);
            }
            y += i64::from(h) + i64::from(gap);
        }
        self.nodes.get_mut(&id).unwrap().in_view = in_view.unwrap_or_default();
        seen
    }
    pub fn scroll(&mut self, id: Id, delta: i32) -> Result<(), Error> {
        if !self.active(id) {
            return Err(Error::Inactive);
        }
        let n = self.nodes.get_mut(&id).unwrap();
        if n.kind != Kind::Scroll {
            return Err(Error::Invalid);
        }
        n.scroll = n.scroll.saturating_add_signed(delta);
        self.invalidate(id);
        Ok(())
    }
    pub fn split(&mut self, id: Id, permille: u16) -> Result<(), Error> {
        let n = self.nodes.get_mut(&id).ok_or(Error::Identity)?;
        if !matches!(n.kind, Kind::Split(_)) || permille > 1000 {
            return Err(Error::Invalid);
        }
        n.kind = Kind::Split(permille);
        self.invalidate(id);
        Ok(())
    }
}
