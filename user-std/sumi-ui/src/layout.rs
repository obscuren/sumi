use super::*;
use sumi_gfx::text::{self, Face};

fn clip(parent: Rect, r: Rect) -> Rect {
    let (x, y) = (r.x.max(parent.x), r.y.max(parent.y));
    let right = (r.x + r.w as i32).min(parent.x + parent.w as i32);
    let bottom = (r.y + r.h as i32).min(parent.y + parent.h as i32);
    if right <= x || bottom <= y {
        return EMPTY;
    }
    Rect::new(x, y, (right - x) as u32, (bottom - y) as u32)
}
fn axis(kind: Kind, count: usize) -> (usize, usize) {
    let cols = match kind {
        Kind::MenuBar | Kind::Row | Kind::Split(_) => count,
        Kind::Grid(c) => c as usize,
        _ => 1,
    }
    .max(1)
    .min(count.max(1));
    (cols, count.div_ceil(cols))
}
fn distribute(sizes: &mut [u32], weights: &[u32], available: u32, gap: u32) {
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
    items.iter().sum::<u32>() + gap * items.len().saturating_sub(1) as u32
}
struct Tracks {
    ids: Vec<Id>,
    cols: Vec<u32>,
    rows: Vec<u32>,
    cx: Vec<u32>,
    cy: Vec<u32>,
}
impl Tree {
    fn tracks(&self, id: Id) -> Tracks {
        let n = &self.nodes[&id];
        let ids: Vec<_> = n
            .children
            .iter()
            .copied()
            .filter(|i| self.nodes[i].visible)
            .collect();
        let (cols, rows) = axis(n.kind, ids.len());
        let mut t = Tracks {
            ids,
            cols: vec![0; cols],
            rows: vec![0; rows],
            cx: vec![0; cols],
            cy: vec![0; rows],
        };
        for (i, key) in t.ids.iter().enumerate() {
            let child = &self.nodes[key];
            let (x, y) = (i % cols, i / cols);
            t.cols[x] = t.cols[x].max(child.preferred.w);
            t.rows[y] = t.rows[y].max(child.preferred.h);
            t.cx[x] = t.cx[x].max(child.grow.into());
            t.cy[y] = t.cy[y].max(child.grow.into());
        }
        t
    }
    fn measure(&mut self, id: Id, s: &Snapshot, scale: u8) -> Result<(), Error> {
        let gap = s.theme.spacing as u32;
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
        } else if n.kind != Kind::Canvas {
            let (face, px) = if matches!(n.kind, Kind::Field | Kind::Secret) {
                (Face::Mono, s.theme.mono_size)
            } else {
                (Face::Ui, s.theme.ui_size)
            };
            let l = text::layout(&n.label, face, px, scale).map_err(|_| Error::Text)?;
            let w = l.width().div_ceil(scale as u32);
            let h = l.height().div_ceil(scale as u32);
            let padding = if n.kind == Kind::Label { 0 } else { gap };
            let extra = if matches!(n.kind, Kind::Checkbox | Kind::Radio) {
                18
            } else {
                0
            };
            size.w = size.w.max(w + extra + 4 * padding).min(MAX_SIZE);
            size.h = size.h.max(h + 2 * padding).min(MAX_SIZE);
        }
        if matches!(n.kind, Kind::Menu | Kind::List) {
            let h = text::layout("M", Face::Ui, s.theme.ui_size, scale)
                .map_err(|_| Error::Text)?
                .height()
                .div_ceil(scale as u32)
                + 2 * gap;
            for (_, label) in &n.rows {
                let w = text::layout(label, Face::Ui, s.theme.ui_size, scale)
                    .map_err(|_| Error::Text)?
                    .width()
                    .div_ceil(scale as u32);
                size.w = size.w.max(w + 4 * gap).min(MAX_SIZE)
            }
            size.h = size.h.max(h * n.rows.len().min(8) as u32);
            self.nodes.get_mut(&id).unwrap().line_height = h;
        }
        let inset = u32::from(self.nodes[&id].padding) * 2;
        size.w = (size.w + inset).min(most);
        size.h = (size.h + inset).min(most);
        self.nodes.get_mut(&id).unwrap().preferred = size;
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
        let mut ids = Vec::new();
        self.order(self.root, &mut ids);
        for id in ids.into_iter().rev() {
            self.measure(id, s, scale)?
        }
        for n in self.nodes.values_mut() {
            n.clip = EMPTY;
            n.rect = EMPTY;
        }
        self.viewport = viewport;
        self.arrange(
            self.root,
            viewport,
            viewport,
            s.theme.spacing.into(),
            s.locale.rtl(),
        );
        self.mark(viewport);
        self.snapshot = tag;
        self.needs_layout = false;
        // Geometry changes invalidate a press, not an active composition.
        self.pressed = None;
        Ok(())
    }
    fn arrange(&mut self, id: Id, r: Rect, parent: Rect, gap: u32, rtl: bool) {
        let n = self.nodes.get_mut(&id).unwrap();
        if !n.visible {
            return;
        }
        let pad = u32::from(n.padding);
        let r = Rect::new(
            r.x + pad as i32,
            r.y + pad as i32,
            r.w.saturating_sub(2 * pad),
            r.h.saturating_sub(2 * pad),
        );
        let area = clip(parent, r);
        n.rect = r;
        n.clip = area;
        if matches!(n.kind, Kind::Menu | Kind::List) {
            n.reveal_row()
        }
        let kind = n.kind;
        if !kind.container() {
            return;
        }
        let mut tracks = self.tracks(id);
        let cols = tracks.cols.len();
        if tracks.ids.is_empty() {
            return;
        }
        if let Kind::Split(share) = kind
            && cols == 2
        {
            let avail = r.w.saturating_sub(gap);
            let first = (avail * u32::from(share) / 1000)
                .min(avail.saturating_sub(tracks.cols[1]))
                .max(tracks.cols[0]);
            tracks.cols[0] = first;
            tracks.cols[1] = tracks.cols[1].max(avail.saturating_sub(first));
        } else {
            if cols == 1 {
                tracks.cols[0] = tracks.cols[0].max(r.w)
            }
            distribute(&mut tracks.cols, &tracks.cx, r.w, gap);
        }
        if tracks.rows.len() == 1 && matches!(kind, Kind::MenuBar | Kind::Row | Kind::Split(_)) {
            tracks.rows[0] = tracks.rows[0].max(r.h)
        }
        distribute(&mut tracks.rows, &tracks.cy, r.h, gap);
        let n = self.nodes.get_mut(&id).unwrap();
        n.scroll = n.scroll.min(total(&tracks.rows, gap).saturating_sub(r.h));
        let mut y = r.y - n.scroll as i32;
        for (row, children) in tracks.ids.chunks(cols).enumerate() {
            let mut dx = 0;
            let h = tracks.rows[row];
            for (col, &child) in children.iter().enumerate() {
                let w = tracks.cols[col];
                let x = if rtl {
                    r.x + r.w as i32 - dx - w as i32
                } else {
                    r.x + dx
                };
                let n = &self.nodes[&child];
                let ch = if kind == Kind::Row
                    && matches!(
                        n.kind,
                        Kind::Button | Kind::Checkbox | Kind::Radio | Kind::Progress
                    ) {
                    h.min(n.preferred.h)
                } else {
                    h
                };
                self.arrange(
                    child,
                    Rect::new(x, y + ((h - ch) / 2) as i32, w, ch),
                    area,
                    gap,
                    rtl,
                );
                dx += (w + gap) as i32;
            }
            y += (h + gap) as i32;
        }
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
        self.invalidate();
        Ok(())
    }
    pub fn split(&mut self, id: Id, permille: u16) -> Result<(), Error> {
        let n = self.nodes.get_mut(&id).ok_or(Error::Identity)?;
        if !matches!(n.kind, Kind::Split(_)) || permille > 1000 {
            return Err(Error::Invalid);
        }
        n.kind = Kind::Split(permille);
        self.invalidate();
        Ok(())
    }
}
