use super::{scrollbar::BAR, texts::Style, *};
use sumi_gfx::text::Face;

/// How far the label of a checkbox or a radio button is from the start of its place.
pub(super) const MARKED: u32 = 18;
/// Behind the name of a button that opens a menu.
pub(super) const ARROW: u32 = 16;
/// How far its frame is from the label, above and below.
pub(super) const ABOVE_CHOICE: u32 = 1;

/// How many letters a field shows at most, also in a wide window. Longer lines are hard to read. An app
/// that wants all of the room for one says so with `grow`.
const LETTERS: u32 = 60;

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
    /// The width of a field with `LETTERS` and the caret behind them.
    fn field(&self) -> u32 {
        self.style.letters(LETTERS) + 2 * self.gap + 1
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
/// Divide the width of a container among its columns.
fn share_width(kind: Kind, tracks: &mut Tracks, w: u32, gap: u32) {
    tracks.own = w;
    if let Kind::Split(share) = kind
        && tracks.cols.len() == 2
    {
        let avail = w.saturating_sub(gap);
        let first = ((u64::from(avail) * u64::from(share) / 1000) as u32)
            .min(avail.saturating_sub(tracks.cols[1]))
            .max(tracks.cols[0]);
        tracks.cols[0] = first;
        tracks.cols[1] = tracks.cols[1].max(avail.saturating_sub(first));
        return;
    }
    if tracks.cols.len() == 1 {
        tracks.cols[0] = tracks.cols[0].max(w)
    }
    distribute(&mut tracks.cols, &tracks.cx, w, gap)
}
#[derive(Clone)]
pub(super) struct Tracks {
    /// The visible children, with their place among all.
    ids: Vec<(usize, Id)>,
    pub(super) cols: Vec<u32>,
    rows: Vec<u32>,
    cx: Vec<u32>,
    cy: Vec<u32>,
    /// The width that the columns divide.
    own: u32,
}
impl Tracks {
    /// How wide a child in this column is. Below a text that is too wide for the window the column
    /// is as wide as that. A paragraph there keeps to the width there is, as it can wrap.
    fn width(&self, col: usize, wraps: bool) -> u32 {
        if wraps && self.cols.len() == 1 {
            self.own
        } else {
            self.cols[col]
        }
    }
}
impl Tree {
    pub(super) fn line(&self) -> u32 {
        self.basis.map_or(1, |basis| basis.line())
    }
    pub(super) fn rtl(&self) -> bool {
        self.basis.is_some_and(|basis| basis.rtl)
    }
    fn holds_paragraph(&self, tracks: &Tracks) -> bool {
        tracks.ids.iter().any(|(_, child)| self.nodes[child].wraps)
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
            own: 0,
        };
        for (i, (_, child)) in shown.into_iter().enumerate() {
            let (x, y) = (i % cols, i / cols);
            t.cols[x] = t.cols[x].max(child.preferred.w);
            t.rows[y] = t.rows[y].max(child.preferred.h);
            // A paragraph takes the width there is, also if nobody says so, and so does what holds
            // one. In height it needs no more than its lines.
            let across = child.grow.max(child.wraps.into());
            t.cx[x] = t.cx[x].max(across.into());
            t.cy[y] = t.cy[y].max(child.grow.into());
        }
        t
    }
    /// Make the rows as high as what is in them needs to be in these columns.
    fn fit_rows(&mut self, tracks: &mut Tracks, gap: u32) {
        let cols = tracks.cols.len();
        for (i, &(_, child)) in tracks.ids.iter().enumerate() {
            if self.nodes[&child].wraps {
                let high = self.height(child, tracks.width(i % cols, true), gap);
                let row = &mut tracks.rows[i / cols];
                *row = high.max(*row)
            }
        }
    }
    /// How much of this width an element takes, see [`LETTERS`].
    fn field_width(&self, n: &Node, w: u32) -> u32 {
        match &self.basis {
            Some(basis) if matches!(n.kind, Kind::Field | Kind::Secret) && n.grow == 0 => {
                w.min(basis.field().max(n.preferred.w))
            }
            _ => w,
        }
    }
    /// How high a branch wants to be if it gets this width. Only a paragraph and a
    /// field with labels make a difference. That can be less than the least height, which `fit_rows`
    /// looks after.
    fn height(&mut self, id: Id, w: u32, gap: u32) -> u32 {
        let n = &self.nodes[&id];
        if !n.wraps {
            return n.preferred.h;
        }
        let (kind, inset) = (n.kind, 2 * u32::from(n.padding));
        let w = self.field_width(n, w).saturating_sub(inset);
        let high = if kind == Kind::Field {
            self.chips_height(id, w)
        } else if kind == Kind::Paragraph {
            let lines = self.flow(id, w).len() as u32;
            lines.saturating_mul(self.nodes[&id].line_height)
        } else {
            let mut tracks = self.tracks(id);
            share_width(kind, &mut tracks, w, gap);
            self.fit_rows(&mut tracks, gap);
            total(&tracks.rows, gap)
        };
        high.saturating_add(inset).min(MAX_CONTENT)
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
        let mut wraps = n.kind == Kind::Paragraph || n.has_chips();
        if n.kind.container() {
            let t = self.tracks(id);
            // An area is as high as it is, whatever is in it.
            wraps = n.kind != Kind::Scroll && self.holds_paragraph(&t);
            if n.kind != Kind::Scroll {
                size.w = size.w.max(total(&t.cols, gap)).min(most);
                size.h = size.h.max(total(&t.rows, gap)).min(most);
            }
            // Room for one line, and above it for the line that parts it from the window.
            if n.kind == Kind::StatusBar {
                size.h = size.h.max(self.line() + gap)
            }
        }
        let style = self.basis.map(|basis| basis.style);
        let texts = self.texts.get_mut();
        let n = self.nodes.get_mut(&id).unwrap();
        n.wraps = wraps;
        if n.has_chips() {
            n.line_height = Node::chip_line(style.map_or(0, Style::line_height))
        }
        if n.kind == Kind::Paragraph {
            let line = style.map_or(0, |style| style.line_of(n.look()));
            // None of its text is measured yet, so nobody else would hear of a wrong size.
            if line == 0 {
                return Err(Error::Text);
            }
            n.line_height = line;
            // It takes what is left, as a list that may grow.
            size.w = size.w.max(4 * line);
            size.h = size.h.max(line)
        } else if n.kind == Kind::Chip {
            let l = texts.size(Face::Ui, &mut n.label)?;
            size = n.chip_size(l.w.div_ceil(scale), l.h.div_ceil(scale))
        } else if n.kind == Kind::Remove {
            // Its label is only for a description.
            size = chips::CROSSED
        } else if !n.kind.container() && n.kind != Kind::Canvas {
            let face = n.face();
            let l = texts.size(face, &mut n.label)?;
            let w = l.w.div_ceil(scale);
            let h = l.h.div_ceil(scale);
            // How much is above and below the letters. Choices stand close, as they belong together.
            let (extra, padding, above) = match n.kind {
                Kind::Label => (0, 0, 0),
                Kind::Checkbox | Kind::Radio => (MARKED, gap, ABOVE_CHOICE),
                Kind::Button if n.arrow => (ARROW, gap, gap),
                _ => (0, gap, gap),
            };
            size.w = size.w.max(w + extra + 4 * padding).min(MAX_SIZE);
            size.h = size.h.max(h + 2 * above).min(MAX_SIZE);
            if n.beside.is_some() {
                // A long name is cut, so it does not push away what is next to it.
                size.w = n.min.w.max(size.w.min(4 * size.h))
            }
            if matches!(n.kind, Kind::Menu | Kind::List) {
                // Every text of a face is equally high.
                n.line_height = h + 2 * n.above_row(gap);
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
                // Where the last ones are the ones to see, one is enough in a low place.
                let most = if n.quiet { 1 } else { 8 };
                size.h = size.h.max(n.line_height * n.rows.len().min(most) as u32);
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
        let nodes = &self.nodes;
        let stays = |id| {
            nodes
                .get(&id)
                .is_some_and(|n: &Node| n.state != State::Hidden)
        };
        self.texts.get_mut().prune_flows(stays);
        self.mark(viewport);
        self.snapshot = tag;
        self.needs_layout = false;
        // An area that shows all it has takes no focus. If it had the keys from a text that is gone,
        // they go to what had them before the text.
        if self.focus.is_some_and(|id| !self.takes_focus(id)) {
            let before = self.before_text.take();
            self.focus = before.filter(|id| self.can_have(*id));
            self.remember_focus()
        }
        Ok(())
    }
    /// Clear the places in a hidden branch.
    pub(super) fn hide(&mut self, id: Id) {
        let n = self.nodes.get_mut(&id).unwrap();
        if n.state == State::Hidden {
            return;
        }
        n.state = State::Hidden;
        n.rect = EMPTY;
        n.clip = EMPTY;
        n.bar = EMPTY;
        n.text_place = EMPTY;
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
    pub(super) fn arrange(&mut self, id: Id, r: Rect, parent: Rect, gap: u32, rtl: bool) -> bool {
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
        let held = self.drag.is_some_and(|drag| drag.id == id) && n.follow_end && n.has_bar();
        let handle = held.then(|| n.handle().y);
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
            if kind == Kind::Chip {
                self.arrange_cross(id, gap, rtl)
            } else if n.has_chips() {
                self.arrange_chips(id, gap, rtl)
            }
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
            self.nodes.get_mut(&id).unwrap().at_end = true;
            return seen;
        }
        let wraps = self.holds_paragraph(&tracks);
        // The bar of a scroll area, and the room it leaves.
        let (mut bar, mut r) = (EMPTY, r);
        if kind == Kind::Scroll {
            let (side, rest) = beside_bar(r, rtl);
            let mut content = total(&tracks.rows, gap);
            if wraps && content <= r.h {
                // The width beside a bar decides, so a long text is wrapped only once.
                let mut high = |w| {
                    let mut tracks = tracks.clone();
                    share_width(kind, &mut tracks, w, gap);
                    self.fit_rows(&mut tracks, gap);
                    total(&tracks.rows, gap)
                };
                content = high(rest.w);
                // What fits beside a bar nearly always fits without one too. But an address that has
                // room for a line of its own only there can make the text higher. Then the room for a
                // bar stays empty.
                if content <= r.h && high(r.w) > r.h {
                    r = rest
                }
            }
            if content > r.h {
                (bar, r) = (side, rest)
            }
        }
        let area = clip(area, r);
        share_width(kind, &mut tracks, r.w, gap);
        if wraps {
            self.fit_rows(&mut tracks, gap)
        }
        let content = total(&tracks.rows, gap);
        if let Kind::Split(_) = kind
            && cols == 2
        {
            let first = i64::from(tracks.cols[0]);
            let x = if rtl {
                i64::from(r.x) + i64::from(r.w.saturating_sub(gap)) - first
            } else {
                i64::from(r.x) + first
            };
            bar = Rect::new(place(x), r.y, gap.min(r.w), r.h);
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
            if n.scroll > n.overflow || n.follow_end && n.at_end {
                n.scroll = n.overflow
            }
            n.at_end = n.scroll == n.overflow;
            n.placed = n.scroll;
            // The handle got shorter, or went up. The hand goes on from where it is now, or its next
            // little move would take the view away from its place.
            if let (Some(old), Some(drag)) = (handle.filter(|_| n.has_bar()), &mut self.drag) {
                drag.grab = drag.grab.saturating_sub(n.handle().y.saturating_sub(old))
            }
        }
        let mut y = i64::from(r.y) - i64::from(n.scroll);
        if kind == Kind::Scroll && n.quiet {
            y += i64::from(r.h.saturating_sub(content))
        }
        let mut in_view: Option<Range<usize>> = None;
        for (row, children) in tracks.ids.chunks(cols).enumerate() {
            let mut dx = 0i64;
            let h = tracks.rows[row];
            for (col, &(index, child)) in children.iter().enumerate() {
                let n = &self.nodes[&child];
                let track = tracks.width(col, n.wraps);
                let w = self.field_width(n, track);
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
                dx += i64::from(track) + i64::from(gap);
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
        n.at_end = n.scroll >= n.overflow;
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
