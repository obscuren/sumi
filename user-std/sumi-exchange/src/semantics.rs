//! Full snapshots replace prior revisions. Every notification is independently
//! decodable, so a gap needs no replay of stale actions.
use super::*;
use std::collections::BTreeMap;
#[cfg(test)]
mod tests;
pub const MAX: usize = 48 * 1024;
pub const FOCUS: u8 = 1;
pub const PRESS: u8 = 2;
pub const SELECT: u8 = 4;
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    Group,
    Dialog,
    Text,
    Button,
    Field,
    Secret,
    List,
    Menu,
    Canvas,
    Item,
}
impl Role {
    fn read(i: u8) -> Result<Self> {
        use Role::*;
        [
            Group, Dialog, Text, Button, Field, Secret, List, Menu, Canvas, Item,
        ]
        .get(i as usize)
        .copied()
        .ok_or(Error::Invalid)
    }
    pub fn actions(self) -> u8 {
        match self {
            Self::Button => FOCUS | PRESS,
            Self::Field | Self::Secret | Self::List | Self::Menu => FOCUS,
            Self::Canvas => PRESS,
            Self::Item => SELECT,
            _ => 0,
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Surface {
    pub session: u64,
    pub generation: u64,
    pub window: u64,
}
impl Surface {
    fn valid(self) -> bool {
        self.session != 0 && self.generation != 0 && self.window != 0
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Bounds {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}
impl Bounds {
    fn inside(self, parent: Self) -> bool {
        self.w != 0
            && self.h != 0
            && self.x >= parent.x
            && self.y >= parent.y
            && self
                .x
                .checked_add(self.w)
                .is_some_and(|x| x <= parent.x + parent.w)
            && self
                .y
                .checked_add(self.h)
                .is_some_and(|y| y <= parent.y + parent.h)
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Node {
    pub id: u64,
    pub parent: Option<u64>,
    pub role: Role,
    pub bounds: Bounds,
    pub label: String,
    pub value: Option<String>,
    pub enabled: bool,
    pub focused: bool,
    pub actions: u8,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Snapshot {
    pub surface: Surface,
    pub revision: u64,
    pub nodes: Vec<Node>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Request {
    pub surface: Surface,
    pub revision: u64,
    pub node: u64,
    pub action: u8,
}
impl Snapshot {
    pub fn check(&self) -> Result<()> {
        if !self.surface.valid() || self.revision == 0 || self.nodes.len() > 256 {
            return Err(Error::Invalid);
        }
        let mut seen = BTreeMap::<u64, (Bounds, u8)>::new();
        let mut focus = false;
        let mut size = 38;
        for n in &self.nodes {
            let (bounds, depth) = match n.parent {
                Some(id) => *seen.get(&id).ok_or(Error::Invalid)?,
                None if seen.is_empty() => (
                    Bounds {
                        x: 0,
                        y: 0,
                        w: 16384,
                        h: 16384,
                    },
                    0,
                ),
                _ => return Err(Error::Invalid),
            };
            if n.id == 0
                || depth >= 16
                || !n.bounds.inside(bounds)
                || seen.insert(n.id, (n.bounds, depth + 1)).is_some()
                || n.label.len() > 1024
                || n.label.chars().any(char::is_control)
                || n.value.as_ref().is_some_and(|v| {
                    n.role == Role::Secret || v.len() > 4096 || v.chars().any(char::is_control)
                })
                || n.actions & !n.role.actions() != 0
                || (!n.enabled && (n.focused || n.actions != 0))
                || (n.focused && focus)
            {
                return Err(Error::Invalid);
            }
            focus |= n.focused;
            size += 40 + n.label.len() + n.value.as_ref().map_or(0, String::len);
            if size > MAX {
                return Err(Error::TooLarge);
            }
        }
        Ok(())
    }
    pub fn request(&self, node: u64, action: u8) -> Result<Request> {
        self.check()?;
        if !action.is_power_of_two()
            || !self
                .nodes
                .iter()
                .any(|n| n.id == node && n.actions & action != 0)
        {
            return Err(Error::Denied);
        }
        Ok(Request {
            surface: self.surface,
            revision: self.revision,
            node,
            action,
        })
    }
    pub fn validate(&self, q: Request) -> Result<()> {
        if q.surface != self.surface || q.revision != self.revision {
            return Err(Error::Stale);
        }
        self.request(q.node, q.action).map(drop)
    }
    pub fn encode(&self) -> Result<Vec<u8>> {
        self.check()?;
        let mut b = b"SMT1".to_vec();
        for v in [
            self.surface.session,
            self.surface.generation,
            self.surface.window,
            self.revision,
        ] {
            b.extend(v.to_le_bytes())
        }
        b.extend((self.nodes.len() as u16).to_le_bytes());
        for n in &self.nodes {
            b.extend(n.id.to_le_bytes());
            b.extend(n.parent.unwrap_or(0).to_le_bytes());
            b.extend([n.role as u8, n.enabled as u8, n.focused as u8, n.actions]);
            for v in [n.bounds.x, n.bounds.y, n.bounds.w, n.bounds.h] {
                b.extend(v.to_le_bytes())
            }
            b.extend((n.label.len() as u16).to_le_bytes());
            b.extend(n.label.as_bytes());
            match &n.value {
                Some(v) => {
                    b.extend((v.len() as u16).to_le_bytes());
                    b.extend(v.as_bytes())
                }
                None => b.extend(u16::MAX.to_le_bytes()),
            }
        }
        Ok(b)
    }
    pub fn decode(mut b: &[u8]) -> Result<Self> {
        if b.len() > MAX || !b.starts_with(b"SMT1") {
            return Err(Error::Invalid);
        }
        b = &b[4..];
        macro_rules! read {
            ($t:ty) => {
                <$t>::from_le_bytes(
                    b.split_off(..std::mem::size_of::<$t>())
                        .ok_or(Error::Invalid)?
                        .try_into()
                        .map_err(|_| Error::Invalid)?,
                )
            };
        }
        let surface = Surface {
            session: read!(u64),
            generation: read!(u64),
            window: read!(u64),
        };
        let revision = read!(u64);
        let count = read!(u16);
        if count > 256 {
            return Err(Error::Invalid);
        }
        let mut nodes = Vec::new();
        for _ in 0..count {
            let id = read!(u64);
            let parent = match read!(u64) {
                0 => None,
                i => Some(i),
            };
            let role = Role::read(read!(u8))?;
            let enabled = read!(u8);
            let focused = read!(u8);
            let actions = read!(u8);
            if enabled > 1 || focused > 1 {
                return Err(Error::Invalid);
            }
            let bounds = Bounds {
                x: read!(u32),
                y: read!(u32),
                w: read!(u32),
                h: read!(u32),
            };
            let size = read!(u16);
            let label = string(&mut b, size)?;
            let value = match read!(u16) {
                u16::MAX => None,
                n => Some(string(&mut b, n)?),
            };
            nodes.push(Node {
                id,
                parent,
                role,
                bounds,
                label,
                value,
                enabled: enabled == 1,
                focused: focused == 1,
                actions,
            });
        }
        if !b.is_empty() {
            return Err(Error::Invalid);
        }
        let s = Self {
            surface,
            revision,
            nodes,
        };
        s.check()?;
        Ok(s)
    }
}
fn string(b: &mut &[u8], size: u16) -> Result<String> {
    let data = b.split_off(..size as usize).ok_or(Error::Invalid)?;
    Ok(std::str::from_utf8(data)
        .map_err(|_| Error::Invalid)?
        .into())
}
pub struct Mirror {
    surface: Surface,
    state: Option<Snapshot>,
}
impl Mirror {
    pub fn new(surface: Surface) -> Self {
        Self {
            surface,
            state: None,
        }
    }
    pub fn current(&self) -> Option<&Snapshot> {
        self.state.as_ref()
    }
    pub fn replace(&mut self, s: Snapshot) -> Result<bool> {
        s.check()?;
        let previous = self.state.as_ref().map_or(0, |p| p.revision);
        if s.surface != self.surface || s.revision <= previous {
            return Err(Error::Stale);
        }
        let gap = s.revision != previous + 1;
        self.state = Some(s);
        Ok(gap)
    }
}
/// One broker-owned call path. The issuer derives both peers from authenticated
/// connections and drops this scope on death, logout or protected takeover.
pub struct Scope {
    owner: Peer,
    client: Peer,
    surface: Surface,
    read: bool,
    invoke: bool,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Synthetic {
    pub caller: Peer,
    pub request: Request,
}
impl Scope {
    pub fn new(owner: Peer, client: Peer, surface: Surface) -> Result<Self> {
        if !owner.related(client) || owner.session != surface.session || !surface.valid() {
            return Err(Error::Denied);
        }
        Ok(Self {
            owner,
            client,
            surface,
            read: false,
            invoke: false,
        })
    }
    pub fn owner(&self) -> Peer {
        self.owner
    }
    pub fn update(&mut self, read: bool, invoke: bool) {
        self.read = read;
        self.invoke = invoke
    }
    pub fn inspect(&self, sender: Peer, s: &Snapshot) -> Result<Vec<u8>> {
        if !self.read || sender != self.client || s.surface != self.surface {
            return Err(Error::Denied);
        }
        s.encode()
    }
    pub fn invoke(&self, sender: Peer, s: &Snapshot, q: Request) -> Result<Synthetic> {
        if !self.invoke || sender != self.client || s.surface != self.surface {
            return Err(Error::Denied);
        }
        s.validate(q)?;
        Ok(Synthetic {
            caller: sender,
            request: q,
        })
    }
}
