//! Surface IDs in the high range are one-generation children. There is
//! one simultaneous child reservation per launch, reused only after death.
use crate::state::Geometry;
use sumi_proto::{BAD_MESSAGE, NO_SPACE, Status, window::*};
pub const ROOT_LIMIT: u64 = 1 << 43;
const CHILD: u64 = 1 << 60;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Relative {
    pub parent: u64,
    pub role: u8,
    pub modal: bool,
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
    Ok((CHILD | (root << 16) | u64::from(seq), aux))
}
impl Geometry {
    pub fn owner(self, id: u64) -> u64 {
        self.relative.map_or(id, |r| r.parent)
    }
    pub fn takes_keys(self) -> bool {
        self.role == 0 && !self.relative.is_some_and(|r| r.role == TOOLTIP)
    }
}
