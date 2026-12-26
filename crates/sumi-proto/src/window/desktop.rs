//! Negotiated desktop operations. All authority is attached to the sender
//! by the session broker. Fields and target IDs describe requests only.
use super::*;
pub const FEATURE_DESKTOP: u64 = 128;
/// Coalesced current desktop and active application root. Requires
/// SUBSCRIBE plus global desktop switching authority.
pub const FEATURE_WORKSPACE: u64 = 256;
message!(Workspace,0x121f,true,0,{generation:u64,desktop:u8,count:u8,active:u64},v=>
    v.generation!=0 && (1..=16).contains(&v.count) && (1..=v.count).contains(&v.desktop));
/// An explicit Hotkey action for the issuer's two chooser profiles.
/// Switcher accepts Super+Tab and launcher accepts Super+Space. A
/// Shortcut carries one of these actions. Zero unregisters the chord.
/// Only a live chord may expose the temporary overlay. Showing the
/// launcher does not imply permission to start any particular program.
pub mod chooser {
    pub const TAB: u16 = 0x2b;
    pub const SPACE: u16 = 0x2c;
    pub const BEGIN: u64 = 1;
    pub const ADVANCE: u64 = 2;
    pub const ACCEPT: u64 = 3;
    pub const CANCEL: u64 = 4;
    pub const TERMINAL: u64 = 5;
    /// Panel-only invocation of the registered launcher. No binding changes.
    pub const SHOW_LAUNCHER: u64 = 6;
    /// Shift+Enter in the active launcher. Request a reviewed terminal draft.
    pub const ACCEPT_TERMINAL: u64 = 7;
    /// Role.x for a chooser resizing its visible list within its fixed buffer.
    /// Role.y is the visible height. Other overlay coordinates are unchanged.
    pub const FIT_HEIGHT: u32 = u32::MAX;
}

pub const GEOMETRY: u8 = 1;
pub const TITLES: u8 = 2;
pub const IDENTITY: u8 = 4;
pub const INSPECT: u8 = 8;
pub const FIELDS: u8 = GEOMETRY | TITLES | IDENTITY | INSPECT;
pub const LIST: u8 = 1;
pub const AT: u8 = 2;
pub const SUBSCRIBE: u8 = 3;
pub const UNSUBSCRIBE: u8 = 4;
pub const PICK: u8 = 5;
pub const CANCEL_PICK: u8 = 6;
pub const SNAPSHOT: u8 = 1;
pub const UPDATE: u8 = 2;
pub const RESYNC: u8 = 3;
pub const PICKED: u8 = 4;
pub const CANCELLED: u8 = 5;
pub const ACTIVATE: u8 = 1;
pub const SET_RECT: u8 = 2;
pub const SET_STATE: u8 = 3;
pub const MOVE_TO: u8 = 4;
pub const SWITCH: u8 = 5;
pub const CLOSE: u8 = 6;
pub const MINIMIZED: u8 = 6;
pub const BACKGROUND: u8 = 1;
pub const OVERLAY: u8 = 2;
pub const PANEL: u8 = 3;
pub const TRAY: u8 = 4;
/// Comes down from the top of the screen while the windows make room. Not a
/// right that a program can ask for: see `admission::TAKE_SHEET`.
pub const SHEET: u8 = 5;
/// Where the sheet is. `Role.x` asks for one of these, at any time, and
/// `Role.y` is the height wanted; 0 leaves it as it was. While it is closed,
/// this is the height of the picture for the next time it opens. As `WINDOW`
/// it is an ordinary window, and `Role.y` does not count.
pub mod sheet {
    pub const CLOSED: u32 = 1;
    pub const RUNNER: u32 = 2;
    pub const CONVERSATION: u32 = 3;
    pub const WINDOW: u32 = 4;
    /// Only to ask for, and never where the sheet is. It closes, but not as a window, and the
    /// person has started a program in it: what they type next is for that. `windowd` believes
    /// it once for each Return or click that it gave to the sheet. Else it is `CLOSED`.
    pub const STARTED: u32 = 5;
    /// Nobody can ask for less height, but for 0.
    pub const LEAST: u32 = 34;
}
pub const WINDOWS: usize = 8;
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: u64,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub visible: bool,
    pub desktop: u8,
    pub state: u8,
    pub title: Option<String>,
    pub app: Option<u64>,
    pub process: Option<(u64, u32)>,
}
impl Item {
    pub fn fields(&self) -> u8 {
        GEOMETRY
            | if self.title.is_some() { TITLES } else { 0 }
            | if self.app.is_some() { IDENTITY } else { 0 }
            | if self.process.is_some() { INSPECT } else { 0 }
    }
    fn valid(&self) -> bool {
        self.id != 0
            && self.w != 0
            && self.h != 0
            && self.x.checked_add(self.w).is_some()
            && self.y.checked_add(self.h).is_some()
            && (1..=16).contains(&self.desktop)
            && (NORMAL..=MINIMIZED).contains(&self.state)
            && self.app != Some(0)
            && self.process.is_none_or(|(pid, _)| pid != 0)
    }
}
impl Field for Vec<Item> {
    fn put(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        require(self.len() <= WINDOWS)?;
        w.u8(self.len() as u8)?;
        for item in self {
            w.u64(item.id)?;
            for n in [item.x, item.y, item.w, item.h] {
                w.u32(n)?;
            }
            item.visible.put(w)?;
            w.u8(item.desktop)?;
            w.u8(item.state)?;
            w.u8(item.fields())?;
            if let Some(t) = &item.title {
                t.put(w)?;
            }
            if let Some(a) = item.app {
                w.u64(a)?;
            }
            if let Some((pid, uid)) = item.process {
                w.u64(pid)?;
                w.u32(uid)?;
            }
        }
        Ok(())
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, Status> {
        let n = r.u8()?;
        require(usize::from(n) <= WINDOWS)?;
        (0..n)
            .map(|_| {
                let (id, x, y, w, h, visible, desktop, state, fields) = (
                    r.u64()?,
                    r.u32()?,
                    r.u32()?,
                    r.u32()?,
                    r.u32()?,
                    bool::get(r)?,
                    r.u8()?,
                    r.u8()?,
                    r.u8()?,
                );
                require(fields & GEOMETRY != 0 && fields & !FIELDS == 0)?;
                let title = if fields & TITLES != 0 {
                    Some(String::get(r)?)
                } else {
                    None
                };
                let app = if fields & IDENTITY != 0 {
                    Some(r.u64()?)
                } else {
                    None
                };
                let process = if fields & INSPECT != 0 {
                    Some((r.u64()?, r.u32()?))
                } else {
                    None
                };
                Ok(Item {
                    id,
                    x,
                    y,
                    w,
                    h,
                    visible,
                    desktop,
                    state,
                    title,
                    app,
                    process,
                })
            })
            .collect()
    }
}
message!(Observe,0x1219,false,0,{generation:u64,query:u8,fields:u8,x:u32,y:u32},v=>
 v.generation!=0&&(LIST..=CANCEL_PICK).contains(&v.query)&&v.fields&GEOMETRY!=0&&v.fields&!FIELDS==0&&(v.query==AT||(v.x==0&&v.y==0)));
message!(Windows,0x121a,true,0,{generation:u64,revision:u64,reason:u8,items:Vec<Item>},v=>
 v.generation!=0&&v.revision!=0&&match v.reason{
 SNAPSHOT|UPDATE=>true,
 RESYNC|CANCELLED=>v.items.is_empty(),
 PICKED=>v.items.len()==1,
 _=>false
 }&&v.items.iter().enumerate().all(|(i,b)|b.valid()&&v.items[..i].iter().all(|a|a.id!=b.id)));
message!(Manage,0x121b,false,0,{generation:u64,operation:u8,target:u64,value:u8,x:u32,y:u32,w:u32,h:u32},v=>
v.generation!=0&&(v.target==0)==(v.operation==SWITCH)
&&(v.operation==SET_RECT||[v.x,v.y,v.w,v.h]==[0;4])&&match v.operation{
ACTIVATE|CLOSE=>v.value==0,
SET_RECT=>v.value==0&&v.w>0&&v.h>0&&v.x.checked_add(v.w).is_some()&&v.y.checked_add(v.h).is_some(),
SET_STATE=>(NORMAL..=MINIMIZED).contains(&v.value),
MOVE_TO|SWITCH=>(1..=16).contains(&v.value),
_=>false
});
// TRAY anchors x pixels left of the right edge. y clips that many backing
// columns from the left for both drawing and input (zero keeps the full tray).
message!(Role,0x121c,false,0,{generation:u64,role:u8,x:u32,y:u32},v=>v.generation!=0&&((BACKGROUND..=TRAY).contains(&v.role)||v.role==SHEET&&(sheet::CLOSED..=sheet::STARTED).contains(&v.x)));
// Where the sheet is now: after a request of its owner, also one that changed
// nothing, and after a change by anybody else. Only the newest place is told,
// so requests that come close together get one between them. There can be less
// height than was asked for. Closed, and as a window, it has none.
message!(SheetAt,0x1227,true,0,{generation:u64,position:u32,height:u32},v=>v.generation!=0&&match v.position{
    sheet::RUNNER|sheet::CONVERSATION=>v.height!=0,
    sheet::CLOSED|sheet::WINDOW=>v.height==0,
    _=>false
});
message!(Hotkey,0x121d,false,0,{generation:u64,key:u16,mods:u16,action:u64},v=>v.generation!=0&&v.key<256&&v.mods&!mods::ALL==0);
message!(Shortcut,0x121e,true,0,{generation:u64,action:u64},v=>v.generation!=0&&v.action!=0);

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    fn item(id: u64) -> Item {
        Item {
            id,
            x: 4,
            y: 5,
            w: 10,
            h: 20,
            desktop: 1,
            state: NORMAL,
            visible: true,
            title: None,
            app: None,
            process: None,
        }
    }
    #[test]
    fn reject_invalid_desktop_and_stale_workspace_headers() {
        let mut b = [0; 64];
        let good = Workspace {
            generation: 1,
            desktop: 3,
            count: 4,
            active: 9,
        };
        let n = good.encode(&mut b).unwrap();
        assert_eq!(Workspace::decode(&b[..n]), Ok(good.clone()));
        for invalid in [
            Workspace {
                generation: 0,
                ..good.clone()
            },
            Workspace {
                desktop: 0,
                ..good.clone()
            },
            Workspace {
                desktop: 5,
                ..good.clone()
            },
            Workspace { count: 17, ..good },
        ] {
            assert!(invalid.encode(&mut b).is_err());
        }
    }
    fn role(role: u8, x: u32, y: u32) -> Role {
        Role {
            generation: 7,
            role,
            x,
            y,
        }
    }
    #[test]
    fn the_sheet_role_round_trips() {
        let mut b = [0; 64];
        for x in [
            sheet::CLOSED,
            sheet::RUNNER,
            sheet::CONVERSATION,
            sheet::WINDOW,
            sheet::STARTED,
        ] {
            for y in [0, 60, u32::MAX] {
                let q = role(SHEET, x, y);
                let n = q.encode(&mut b).unwrap();
                crate::header::set_txid(&mut b, 9).unwrap();
                assert_eq!(Role::decode(&b[..n]), Ok(q));
            }
        }
        for (position, height) in [
            (sheet::CLOSED, 0),
            (sheet::RUNNER, 60),
            (sheet::CONVERSATION, 965),
            (sheet::WINDOW, 0),
        ] {
            let at = SheetAt {
                generation: 7,
                position,
                height,
            };
            let n = at.encode(&mut b).unwrap();
            assert_eq!(SheetAt::decode(&b[..n]), Ok(at));
            for k in 0..n {
                assert!(SheetAt::decode(&b[..k]).is_err());
            }
        }
    }
    #[test]
    fn a_position_that_is_none_is_refused() {
        let mut b = [0; 64];
        for x in [0, sheet::STARTED + 1, u32::MAX] {
            assert!(role(SHEET, x, 60).encode(&mut b).is_err());
            // And on the way in, whoever wrote it.
            let n = role(OVERLAY, x, 60).encode(&mut b).unwrap();
            crate::header::set_txid(&mut b, 9).unwrap();
            assert!(Role::decode(&b[..n]).is_ok());
            b[24] = SHEET;
            assert_eq!(Role::decode(&b[..n]), Err(BAD_MESSAGE));
        }
        assert!(role(SHEET + 1, sheet::RUNNER, 60).encode(&mut b).is_err());
        // The other roles have places of their own.
        assert!(role(TRAY, 0, 0).encode(&mut b).is_ok());
        for (generation, position, height) in [
            (0, sheet::RUNNER, 60),
            (7, 0, 0),
            (7, sheet::STARTED, 0),
            (7, sheet::RUNNER, 0),
            (7, sheet::CONVERSATION, 0),
            (7, sheet::CLOSED, 60),
            (7, sheet::WINDOW, 60),
        ] {
            let at = SheetAt {
                generation,
                position,
                height,
            };
            assert!(at.encode(&mut b).is_err());
        }
    }
    #[test]
    fn no_hidden_placeholders_or_ambiguous_snapshot() {
        let mut b = [0; 4096];
        let mut v = Windows {
            generation: 1,
            revision: 1,
            reason: SNAPSHOT,
            items: vec![item(1)],
        };
        let n = v.encode(&mut b).unwrap();
        assert_eq!(n, 16 + 8 + 8 + 1 + 1 + 8 + 16 + 4);
        assert_eq!(Windows::decode(&b[..n]), Ok(v.clone()));
        for k in 0..n {
            assert!(Windows::decode(&b[..k]).is_err());
        }
        b[n - 1] |= 0x80;
        assert!(Windows::decode(&b[..n]).is_err());
        v.items.push(item(1));
        assert!(v.encode(&mut b).is_err());
        v.items = (1..=8)
            .map(|id| Item {
                title: Some("z".repeat(128)),
                app: Some(2),
                process: Some((3, 4)),
                ..item(id)
            })
            .collect();
        let n = v.encode(&mut b).unwrap();
        assert!(n < 2048);
        assert_eq!(Windows::decode(&b[..n]), Ok(v.clone()));
        v.items.push(item(9));
        assert!(v.encode(&mut b).is_err());
        v.items.truncate(1);
        v.reason = RESYNC;
        assert!(v.encode(&mut b).is_err());
    }
    #[test]
    fn refuse_overflow_noncanonical_operations_and_unknown_rights() {
        let mut b = [0; 128];
        let q = Manage {
            generation: 1,
            target: 2,
            operation: SET_RECT,
            value: 0,
            x: 0,
            y: 0,
            w: 1,
            h: 1,
        };
        assert!(q.encode(&mut b).is_ok());
        for invalid in [
            Manage {
                x: u32::MAX,
                ..q.clone()
            },
            Manage {
                operation: CLOSE,
                ..q.clone()
            },
            Manage {
                operation: 7,
                ..q.clone()
            },
            Manage { target: 0, ..q },
        ] {
            assert!(invalid.encode(&mut b).is_err())
        }
        for fields in [0, TITLES, 0x81] {
            assert!(
                Observe {
                    generation: 1,
                    query: LIST,
                    fields,
                    x: 0,
                    y: 0
                }
                .encode(&mut b)
                .is_err()
            )
        }
    }
}
