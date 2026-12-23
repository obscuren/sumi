//! I2 named actions. No object references, scripts or ambient paths.
//! The caller class in Invoke is authenticated by the private broker channel.
use super::{Instance, VERSION};
use crate::{
    BAD_MESSAGE, Header, Status,
    header::{Reader, Writer},
};
use alloc::{string::String, vec::Vec};
pub const ACTION: u32 = 0x150b;
pub const MAX: usize = 8192;
pub const MAX_ARGS: usize = 16;
pub const MAX_METHODS: usize = 64;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Type {
    Unit,
    Boolean,
    Integer,
    String,
    Document,
}
impl Type {
    fn read(r: &mut Reader<'_>) -> Result<Self, Status> {
        [
            Self::Unit,
            Self::Boolean,
            Self::Integer,
            Self::String,
            Self::Document,
        ]
        .get(r.u8()? as usize)
        .copied()
        .ok_or(BAD_MESSAGE)
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    Unit,
    Boolean(bool),
    Integer(i64),
    String(String),
    Document,
}
impl Value {
    pub fn kind(&self) -> Type {
        match self {
            Self::Unit => Type::Unit,
            Self::Boolean(_) => Type::Boolean,
            Self::Integer(_) => Type::Integer,
            Self::String(_) => Type::String,
            Self::Document => Type::Document,
        }
    }
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u8(self.kind() as u8)?;
        match self {
            Self::Boolean(v) => w.bool(*v),
            Self::Integer(v) => w.i64(*v),
            Self::String(v) => w.str16(v, 4096),
            _ => Ok(()),
        }
    }
    fn read(r: &mut Reader<'_>) -> Result<Self, Status> {
        Ok(match Type::read(r)? {
            Type::Unit => Self::Unit,
            Type::Boolean => Self::Boolean(r.bool()?),
            Type::Integer => Self::Integer(r.i64()?),
            Type::String => Self::String(r.str16(4096)?.into()),
            Type::Document => Self::Document,
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Caller {
    Private,
    User,
    Public,
}
impl Caller {
    fn read(r: &mut Reader<'_>) -> Result<Self, Status> {
        [Self::Private, Self::User, Self::Public]
            .get(r.u8()? as usize)
            .copied()
            .ok_or(BAD_MESSAGE)
    }
    pub fn permits(self, caller: Caller) -> bool {
        matches!(self, Self::Public) || matches!(caller, Self::Private) || self == caller
    }
}
fn valid(name: &str) -> bool {
    name.len() <= 63
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Method {
    pub name: String,
    pub arguments: Vec<Type>,
    pub result: Type,
    pub policy: Caller,
}
impl Method {
    pub fn valid(&self) -> bool {
        valid(&self.name)
            && self.arguments.len() <= MAX_ARGS
            && !self.arguments.contains(&Type::Unit)
            && self
                .arguments
                .iter()
                .filter(|t| **t == Type::Document)
                .count()
                <= 1
    }
    pub fn accepts(&self, caller: Caller, call: &Call) -> bool {
        self.valid()
            && self.policy.permits(caller)
            && self.name == call.name
            && self
                .arguments
                .iter()
                .copied()
                .eq(call.arguments.iter().map(Value::kind))
    }
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if !self.valid() {
            return Err(BAD_MESSAGE);
        }
        w.str8(&self.name, 63)?;
        w.u8(self.policy as u8)?;
        w.u8(self.result as u8)?;
        w.u8(self.arguments.len() as u8)?;
        for t in &self.arguments {
            w.u8(*t as u8)?;
        }
        Ok(())
    }
    fn read(r: &mut Reader<'_>) -> Result<Self, Status> {
        let name = r.str8(63)?.into();
        let policy = Caller::read(r)?;
        let result = Type::read(r)?;
        let n = r.u8()? as usize;
        if n > MAX_ARGS {
            return Err(BAD_MESSAGE);
        }
        let arguments = (0..n).map(|_| Type::read(r)).collect::<Result<_, _>>()?;
        let m = Self {
            name,
            arguments,
            result,
            policy,
        };
        if !m.valid() {
            return Err(BAD_MESSAGE);
        }
        Ok(m)
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub name: String,
    pub arguments: Vec<Value>,
}
impl Call {
    fn check(&self) -> Result<(), Status> {
        if !valid(&self.name)
            || self.arguments.len() > MAX_ARGS
            || self.arguments.contains(&Value::Unit)
            || self.handles() > 1
        {
            return Err(BAD_MESSAGE);
        }
        Ok(())
    }
    fn handles(&self) -> usize {
        self.arguments
            .iter()
            .filter(|v| matches!(v, Value::Document))
            .count()
    }
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.check()?;
        w.str8(&self.name, 63)?;
        w.u8(self.arguments.len() as u8)?;
        for v in &self.arguments {
            v.write(w)?;
        }
        Ok(())
    }
    fn read(r: &mut Reader<'_>) -> Result<Self, Status> {
        let name = r.str8(63)?.into();
        let n = r.u8()? as usize;
        if n > MAX_ARGS {
            return Err(BAD_MESSAGE);
        }
        let arguments = (0..n).map(|_| Value::read(r)).collect::<Result<_, _>>()?;
        let c = Self { name, arguments };
        c.check()?;
        Ok(c)
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    Register(Vec<Method>),
    /// Asks for the running app with the lowest number above this one, which is
    /// that of the last app seen, and 0 at first. The answer is `Running`, or
    /// `Stale` if there is none. Numbers only rise and are not used again, so an
    /// app that is running from the first request to the last is found, whatever
    /// else starts or ends. An app that waits for its permission question has its
    /// number already, so it can still turn up below the last number seen.
    List(u64),
    Running {
        directory: String,
        /// In `~/applications`, not in `/applications`.
        home: bool,
        background: bool,
        ready: bool,
    },
    Describe(u16),
    Description {
        method: Method,
        label: String,
    },
    Send {
        directory: String,
        call: Call,
    },
    Invoke {
        caller: Caller,
        call: Call,
    },
    Result(Value),
    Cancel(u64),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub serial: u64,
    pub target: Instance,
    pub body: Body,
}
impl Message {
    pub fn handles(&self) -> usize {
        match &self.body {
            Body::Send { call, .. } | Body::Invoke { call, .. } => call.handles(),
            Body::Result(Value::Document) => 1,
            _ => 0,
        }
    }
    fn check(&self) -> Result<(), Status> {
        let live = self.target.session != 0 && self.target.serial != 0;
        let empty = self.target.session == 0 && self.target.serial == 0;
        let path = |p: &str| {
            p.ends_with(".app")
                && !p.starts_with('.')
                && !p.contains(['/', '\\'])
                && !p.chars().any(char::is_control)
        };
        let ok = match &self.body {
            Body::Register(methods) => {
                live && methods.len() <= MAX_METHODS
                    && methods.windows(2).all(|p| p[0].name < p[1].name)
            }
            Body::List(_) => empty,
            Body::Running { directory, .. } => live && path(directory),
            Body::Send { directory, .. } => (empty || live) && path(directory),
            Body::Cancel(id) => empty && *id != 0 && *id < self.serial,
            _ => live,
        };
        if !ok || matches!(&self.body, Body::Register(_)) != (self.serial == 0) {
            return Err(BAD_MESSAGE);
        }
        Ok(())
    }
    pub fn encode(&self, b: &mut [u8]) -> Result<usize, Status> {
        self.check()?;
        let mut w = Writer::new(b);
        w.header(&Header::new(ACTION))?;
        w.u16(VERSION)?;
        w.u64(self.serial)?;
        w.u64(self.target.session)?;
        w.u64(self.target.serial)?;
        match &self.body {
            Body::Register(ms) => {
                w.u8(1)?;
                w.u8(ms.len() as u8)?;
                for m in ms {
                    m.write(&mut w)?;
                }
            }
            Body::List(n) => {
                w.u8(2)?;
                w.u64(*n)?;
            }
            Body::Running {
                directory,
                home,
                background,
                ready,
            } => {
                w.u8(3)?;
                w.str8(directory, 255)?;
                w.bool(*home)?;
                w.bool(*background)?;
                w.bool(*ready)?;
            }
            Body::Describe(n) => {
                w.u8(4)?;
                w.u16(*n)?;
            }
            Body::Description { method, label } => {
                w.u8(5)?;
                method.write(&mut w)?;
                w.str16(label, 512)?;
            }
            Body::Send { directory, call } => {
                w.u8(6)?;
                w.str8(directory, 255)?;
                call.write(&mut w)?;
            }
            Body::Invoke { caller, call } => {
                w.u8(7)?;
                w.u8(*caller as u8)?;
                call.write(&mut w)?;
            }
            Body::Result(value) => {
                w.u8(8)?;
                value.write(&mut w)?;
            }
            Body::Cancel(id) => {
                w.u8(9)?;
                w.u64(*id)?;
            }
        }
        if w.len() > MAX {
            return Err(BAD_MESSAGE);
        }
        Ok(w.len())
    }
    pub fn decode(b: &[u8], handles: usize) -> Result<Self, Status> {
        if b.len() > MAX {
            return Err(BAD_MESSAGE);
        }
        let mut r = Reader::new(b);
        if r.header()? != Header::new(ACTION) || r.u16()? != VERSION {
            return Err(BAD_MESSAGE);
        }
        let serial = r.u64()?;
        let target = Instance {
            session: r.u64()?,
            serial: r.u64()?,
        };
        let body = match r.u8()? {
            1 => {
                let n = r.u8()? as usize;
                if n > MAX_METHODS {
                    return Err(BAD_MESSAGE);
                }
                Body::Register(
                    (0..n)
                        .map(|_| Method::read(&mut r))
                        .collect::<Result<_, _>>()?,
                )
            }
            2 => Body::List(r.u64()?),
            3 => Body::Running {
                directory: r.str8(255)?.into(),
                home: r.bool()?,
                background: r.bool()?,
                ready: r.bool()?,
            },
            4 => Body::Describe(r.u16()?),
            5 => Body::Description {
                method: Method::read(&mut r)?,
                label: r.str16(512)?.into(),
            },
            6 => Body::Send {
                directory: r.str8(255)?.into(),
                call: Call::read(&mut r)?,
            },
            7 => Body::Invoke {
                caller: Caller::read(&mut r)?,
                call: Call::read(&mut r)?,
            },
            8 => Body::Result(Value::read(&mut r)?),
            9 => Body::Cancel(r.u64()?),
            _ => return Err(BAD_MESSAGE),
        };
        r.end()?;
        let msg = Self {
            serial,
            target,
            body,
        };
        msg.check()?;
        if msg.handles() != handles {
            return Err(BAD_MESSAGE);
        }
        Ok(msg)
    }
}
#[cfg(test)]
mod tests;
