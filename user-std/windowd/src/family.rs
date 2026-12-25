//! Surface IDs in the high range are one-generation children. There is
//! one simultaneous child per root. Ordinary children share a separate
//! bounded pool. The panel retains its own dedicated popup reservation.
use crate::state::Geometry;
use sumi_proto::{BAD_MESSAGE, NO_SPACE, Status, window::*};
pub const ROOTS: usize = 6;
const _: () = assert!(ROOTS <= desktop::WINDOWS);
pub const TRANSIENTS: usize = 6;

/// A reservation follows the child through installation, abort, and
/// destruction. No second request can race a queued close.
#[derive(Clone)]
pub struct Transients(std::rc::Rc<std::cell::Cell<usize>>);
pub struct Reservation(Transients);
impl Transients {
    pub fn new(limit: usize) -> Self {
        Self(std::rc::Rc::new(std::cell::Cell::new(limit)))
    }
    pub fn take(&self) -> Result<Reservation, Status> {
        self.0.set(self.0.get().checked_sub(1).ok_or(NO_SPACE)?);
        Ok(Reservation(self.clone()))
    }
}
impl Drop for Reservation {
    fn drop(&mut self) {
        let free = &self.0.0;
        free.set(free.get() + 1);
    }
}

pub const ROOT_LIMIT: u64 = 1 << 43;
pub const PANEL_POPUP_PAGES: u64 = 64;
const CHILD: u64 = 1 << 60;
/// The surface that this one belongs to: itself, or what it was made for.
pub(crate) fn root(id: u64) -> u64 {
    if id & CHILD == 0 { id } else { root_of(id) }
}
/// The surface that this child was made for.
pub(crate) fn root_of(child: u64) -> u64 {
    (child & !CHILD) >> 16
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Relative {
    pub parent: u64,
    pub role: u8,
    pub modal: bool,
}
/// Check the root's single slot before charging the shared pool. Only
/// the authenticated panel lease may use the dedicated popup reserve.
#[cfg(any(test, target_os = "sumi"))]
pub(crate) struct Parent {
    pub id: u64,
    pub geometry: Geometry,
    pub occupied: bool,
    pub panel: bool,
}

#[cfg(any(test, target_os = "sumi"))]
impl Parent {
    pub fn reserve(
        self,
        pool: &crate::budget::Copies,
        seq: u32,
        req: &CreateChild,
        screen: (u32, u32),
    ) -> Result<(u64, Geometry, Option<Reservation>), Status> {
        if self.occupied {
            return Err(sumi_proto::BUSY);
        }
        let (id, geometry) = attach(self.id, self.geometry, seq, req, screen)?;
        let credit = if self.panel {
            None
        } else {
            Some(pool.transient()?)
        };
        Ok((id, geometry, credit))
    }
}

pub fn attach(
    root: u64,
    g: Geometry,
    seq: u32,
    req: &CreateChild,
    screen: (u32, u32),
) -> Result<(u64, Geometry), Status> {
    if root == 0
        || root >= ROOT_LIMIT
        || req.parent != root
        || g.relative.is_some()
        || seq == 0
        || seq > u16::MAX as u32
    {
        return Err(BAD_MESSAGE);
    }
    let mut check = [0; 256];
    req.encode(&mut check)?;
    let panel = g.role == desktop::PANEL;
    if !matches!(g.role, 0 | desktop::SHEET)
        && (!panel
            || req.role != POPUP
            || req.y != 0
            || req.height > g.content.y
            || u64::from(req.width) * u64::from(req.height) > PANEL_POPUP_PAGES * 1024)
    {
        return Err(NO_SPACE);
    }
    let mut aux = Geometry::new(screen, req.width, req.height)?;
    if (aux.content.w, aux.content.h) != (req.width, req.height) {
        return Err(NO_SPACE);
    }
    aux.relative = Some(Relative {
        parent: root,
        role: req.role,
        modal: req.modal,
    });
    aux.bare = matches!(req.role, POPUP | TOOLTIP);
    let (x, y) = if aux.bare { (0, 0) } else { (4, 28) };
    let r = &mut aux.content;
    r.x = g
        .content
        .x
        .saturating_add(req.x)
        .clamp(x, screen.0 - r.w - x);
    r.y = g
        .content
        .y
        .saturating_add(req.y)
        .clamp(y, screen.1 - r.h - x);
    if panel {
        r.y = g.content.y - r.h;
    }
    Ok((CHILD | (root << 16) | u64::from(seq), aux))
}
impl crate::Desk {
    /// Which window of this family an application may take for the one with the keys: `main`,
    /// its `child` (0: none), or 0 for neither. `had` is what it was told last. While its
    /// next window waits for the first frame that stays, as the application is as active as
    /// before. Only `Focus` says that the old window gets no key meanwhile.
    pub fn key_in_family(&self, main: u64, child: u64, had: u64) -> u64 {
        let ours = |id: &u64| *id != 0 && (*id == main || *id == child);
        match self.keys().filter(ours) {
            Some(id) if !self.focused(id) => {
                let had = Some(had).filter(ours);
                had.filter(|&id| self.on_desktop(id)).unwrap_or(0)
            }
            key => key.unwrap_or(0),
        }
    }
}
impl Geometry {
    pub fn owner(self, id: u64) -> u64 {
        self.relative.map_or(id, |r| r.parent)
    }
    pub fn takes_keys(self) -> bool {
        // A closed sheet is not in the scene.
        self.launcher
            || matches!(self.role, 0 | desktop::SHEET)
                && !self.relative.is_some_and(|r| r.role == TOOLTIP)
    }
}
