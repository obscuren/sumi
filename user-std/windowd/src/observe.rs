//! Observers compare only the fields they may see. Revisions and overflow
//! are per connection so private changes cannot be inferred from gaps.
use crate::Desk;
use sumi_proto::{
    ACCESS_DENIED, BAD_MESSAGE, NO_SPACE, NOT_FOUND, Stamp, Status, UNAVAILABLE,
    window::{admission::Binding, desktop::*, listing::Row},
};
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Grants {
    pub fields: u8,
    pub operations: u16,
    pub target: Option<u64>,
    pub roles: u16,
    pub pick: bool,
    pub hotkey: Option<(u16, u16)>,
    /// Only the place of the sheet gives this.
    pub sheet: bool,
}
impl Grants {
    /// What a program may do by the rights that its person gave it, and by its
    /// place. The place of the sheet also brings windows forward, on any
    /// desktop. A change of the rights never touches what the place gives.
    pub fn scoped(mask: u16, sheet: bool) -> Self {
        use sumi_proto::app::consent as rights;
        let mut g = Self {
            sheet,
            ..Self::default()
        };
        if mask & rights::GEOMETRY != 0 {
            g.fields = GEOMETRY
        }
        if mask & rights::OVERLAY != 0 {
            g.roles |= 1 << OVERLAY
        }
        if mask & rights::BACKGROUND != 0 {
            g.roles |= 1 << BACKGROUND
        }
        if sheet {
            g.operations = 1 << ACTIVATE | 1 << SWITCH;
        }
        g
    }
    pub fn permits(&self, id: u64) -> bool {
        self.target.is_none_or(|t| t == id)
    }
    pub fn role(&self, role: u8) -> bool {
        // No bit of `roles` stands for the sheet.
        role == SHEET && self.sheet
            || (BACKGROUND..=TRAY).contains(&role) && self.roles & (1 << role) != 0
    }
    pub fn operation(&self, op: u8, id: u64) -> bool {
        (ACTIVATE..=CLOSE).contains(&op) && self.operations & (1 << op) != 0 && self.permits(id)
    }
    pub fn restrict(&mut self, by: Self) {
        self.fields &= by.fields;
        self.operations &= by.operations;
        self.roles &= by.roles;
        self.pick &= by.pick;
        self.sheet &= by.sheet;
        if self.hotkey != by.hotkey {
            self.hotkey = None
        }
        if let Some(id) = by.target {
            if self.permits(id) {
                self.target = Some(id)
            } else {
                self.operations = 0;
                self.fields = 0;
            }
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct Owner {
    pub app: u64,
    pub pid: u64,
    pub uid: u32,
}
/// What `windowd` holds of a window's client. It can be a little behind the
/// desk.
#[derive(Clone, Copy, Debug)]
pub struct Standing {
    /// The client was told that it has the focus.
    pub focused: bool,
    pub mapped: bool,
    /// Input for it was dropped, and it has not heard of the reset.
    pub lost: bool,
}
/// The lease that a request for the list of windows names, as the hub holds it.
#[derive(Clone, Copy, Debug)]
pub struct Asker {
    pub binding: Binding,
    /// Its client has not been retired.
    pub live: bool,
    /// None before it makes a window.
    pub window: Option<Standing>,
    /// The issuer has set its first scope.
    pub scoped: bool,
    pub component: bool,
    pub direct: bool,
}
#[derive(Default)]
pub struct Observer {
    pub grants: Grants,
    revision: u64,
    watch: Option<(u8, Vec<Item>)>,
    resync: bool,
    last_workspace: Option<Workspace>,
}
impl Observer {
    /// A window list alone does not authorise focus tracking. Workspace
    /// snapshots require the unrestricted desktop switch right, and end
    /// with the subscription. A stalled reader receives the latest state.
    pub fn workspace(&mut self, desk: &Desk, generation: u64, ready: bool) -> Option<Workspace> {
        if self.watch.is_none()
            || self.grants.target.is_some()
            || !self.grants.operation(SWITCH, 0)
            || self.grants.fields & GEOMETRY == 0
        {
            self.last_workspace = None;
            return None;
        }
        if !ready || desk.suspended {
            return None;
        }
        let active =
            desk.scene
                .as_ref()
                .filter(|s| s.focused)
                .and_then(|s| {
                    let top = s.layers.top()?.image;
                    let id = top.geometry.owner(top.surface);
                    let roots = s.layers.iter().rev().filter(|l| {
                        l.image.geometry.role == 0 && l.image.geometry.relative.is_none()
                    });
                    // A panel popup temporarily holds the keys. Its shell
                    // owner must never appear in an application subscription.
                    roots.reduce(|a, b| if b.image.surface == id { b } else { a })
                })
                .map_or(0, |l| l.image.surface);
        let next = Workspace {
            generation,
            desktop: desk.desktop(),
            count: desk.desktop_count(),
            active,
        };
        if self.last_workspace.as_ref() == Some(&next) {
            return None;
        }
        self.last_workspace = Some(next.clone());
        Some(next)
    }
    pub fn revoke(&mut self, remaining: Grants) {
        let target = self.grants.target;
        self.grants.restrict(remaining);
        if self.watch.as_ref().is_some_and(|(fields, _)| {
            target != self.grants.target || fields & !self.grants.fields != 0
        }) {
            self.resync = true;
            self.watch = None;
        }
    }
    fn event(&mut self, generation: u64, reason: u8, items: Vec<Item>) -> Result<Windows, Status> {
        self.revision = self.revision.checked_add(1).ok_or(NO_SPACE)?;
        Ok(Windows {
            generation,
            reason,
            revision: self.revision,
            items,
        })
    }
    pub fn check(&self, generation: u64, q: &Observe) -> Result<(), Status> {
        if (matches!(q.query, PICK | CANCEL_PICK) && !self.grants.pick)
            || q.generation != generation
            || q.fields & GEOMETRY == 0
            || q.fields & !self.grants.fields != 0
        {
            return Err(UNAVAILABLE);
        }
        Ok(())
    }
    pub fn query(
        &mut self,
        desk: &Desk,
        generation: u64,
        q: &Observe,
    ) -> Result<Option<Windows>, Status> {
        self.check(generation, q)?;
        match q.query {
            UNSUBSCRIBE => {
                self.last_workspace = None;
                self.watch = None;
                self.resync = false;
                Ok(None)
            }
            LIST | SUBSCRIBE | AT => {
                let mut items = desk.enumerate(self.grants, q.fields);
                if q.query == AT {
                    let hit = desk.window_at(q.x, q.y);
                    items.retain(|i| Some(i.id) == hit);
                }
                if q.query == SUBSCRIBE {
                    self.last_workspace = None;
                    self.watch = Some((q.fields, items.clone()));
                    self.resync = false;
                }
                self.event(generation, SNAPSHOT, items).map(Some)
            }
            _ => Err(BAD_MESSAGE),
        }
    }
    pub fn pick(
        &mut self,
        desk: &Desk,
        generation: u64,
        fields: u8,
        selected: Option<u64>,
    ) -> Result<Windows, Status> {
        // The click may already be queued when pick permission is revoked.
        // Retaining geometry access does not authorise revealing the selection.
        if !self.grants.pick {
            return self.event(generation, CANCELLED, vec![]);
        }
        let mut items = desk.enumerate(self.grants, fields);
        items.retain(|i| Some(i.id) == selected);
        self.event(
            generation,
            if items.is_empty() { CANCELLED } else { PICKED },
            items,
        )
    }
    pub fn changes(
        &mut self,
        desk: &Desk,
        generation: u64,
        ready: bool,
    ) -> Result<Option<Windows>, Status> {
        if self.resync {
            if !ready {
                return Ok(None);
            }
            self.resync = false;
            return self.event(generation, RESYNC, vec![]).map(Some);
        }
        let Some((fields, old)) = &mut self.watch else {
            return Ok(None);
        };
        let new = desk.enumerate(self.grants, *fields);
        if *old == new {
            return Ok(None);
        }
        if !ready {
            self.watch = None;
            self.resync = true;
            return Ok(None);
        }
        *old = new.clone();
        self.event(generation, UPDATE, new).map(Some)
    }
}
impl Desk {
    pub fn enumerate(&self, rights: Grants, fields: u8) -> Vec<Item> {
        let mask = rights.fields & fields;
        if mask & GEOMETRY == 0 || self.suspended {
            return vec![];
        }
        let Some(scene) = &self.scene else {
            return vec![];
        };
        self.spaces
            .rows(scene)
            .into_iter()
            .filter_map(|(layer, desktop, minimized)| {
                let id = layer.image.surface;
                let g = layer.image.geometry;
                if !rights.permits(id) || g.relative.is_some() || g.role != 0 {
                    return None;
                }
                let owner = self.owners.get(&id);
                let r = g.outer();
                Some(Item {
                    id,
                    x: r.x,
                    y: r.y,
                    w: r.w,
                    h: r.h,
                    desktop,
                    state: if minimized { MINIMIZED } else { g.mode },
                    visible: scene.layers.visible(id),
                    title: if mask & TITLES != 0 {
                        self.store.get(&id).map(|c| c.title.clone())
                    } else {
                        None
                    },
                    app: owner.filter(|_| mask & IDENTITY != 0).map(|o| o.app),
                    process: owner
                        .filter(|_| mask & INSPECT != 0)
                        .map(|o| (o.pid, o.uid)),
                })
            })
            .collect()
    }
    /// Answers `LIST`. The titles go to the session broker alone: `issuer` is
    /// who opened the admission connection, `from` the kernel's stamp on this
    /// request. Whose windows they are follows from the lease. Only the active
    /// window may ask; `UNAVAILABLE` says not now.
    pub fn answer_list(
        &self,
        issuer: Option<&Stamp>,
        from: &Stamp,
        lease: Option<Asker>,
    ) -> Result<Vec<Row>, Status> {
        if issuer != Some(from) {
            return Err(ACCESS_DENIED);
        }
        let a = lease.ok_or(NOT_FOUND)?;
        if a.binding.pid == 0 || !a.scoped || a.component || a.direct {
            return Err(ACCESS_DENIED);
        }
        if !a.live {
            return Err(NOT_FOUND);
        }
        // After the refusals for good: who may never ask learns nothing of
        // what is on the screen.
        if !a.window.is_some_and(|s| self.active(a.binding.launch, s)) {
            return Err(UNAVAILABLE);
        }
        Ok(self.listing(a.binding.uid, a.binding.launch))
    }
    /// Whether the window `id` has the person's attention now. The desk and
    /// the client must agree, as either can be ahead of the other.
    pub fn active(&self, id: u64, s: Standing) -> bool {
        s.focused && s.mapped && !s.lost && !self.unseen() && self.focused(id)
    }
    /// Another console, the lock screen or a system prompt has the screen, or
    /// the seat has not said yet that the desktop has it.
    pub fn unseen(&self) -> bool {
        self.suspended || self.current.is_none()
    }
    /// The windows of `uid` without the window `but`: the front one first, the
    /// minimised ones last. A window whose owner is not known is nobody's.
    pub fn listing(&self, uid: u32, but: u64) -> Vec<Row> {
        let Some(scene) = self.scene.as_ref().filter(|_| !self.unseen()) else {
            return vec![];
        };
        // From the bottom up. The parked ones, which come first there, are
        // minimised or on another desktop.
        let mut rows: Vec<Row> = self
            .spaces
            .rows(scene)
            .into_iter()
            .rev()
            .filter_map(|(layer, desktop, minimized)| {
                let id = layer.image.surface;
                let g = layer.image.geometry;
                if id == but || g.relative.is_some() || g.role != 0 {
                    return None;
                }
                self.owners.get(&id).filter(|o| o.uid == uid)?;
                Some(Row {
                    launch: id,
                    title: self.store.get(&id)?.title.clone(),
                    minimized,
                    here: desktop == self.desktop(),
                })
            })
            .collect();
        rows.sort_by_key(|r| r.minimized);
        rows.truncate(WINDOWS);
        rows
    }
    pub fn window_at(&self, x: u32, y: u32) -> Option<u64> {
        if self.suspended {
            return None;
        }
        let s = self.scene.as_ref()?;
        s.layers
            .iter()
            .rev()
            .find(|l| l.image.geometry.pick(x, y, false) != crate::state::Hit::Desk)
            .map(|l| l.image.geometry.owner(l.image.surface))
    }
}
