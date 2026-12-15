//! A semantic client in a job with no window, document or input handles.
use sumi_exchange::{
    Error, Result,
    semantics::{PRESS, Role},
    wire::{Message::*, channel},
};
use sumi_rt::{bootstrap, deadline_after};
pub fn run() -> Result<()> {
    let mut names = std::os::sumi::startup::names();
    names.sort();
    if names != ["ctl", "exchange", "ns"] {
        return Err(Error::Denied);
    }
    let h = bootstrap().take("exchange").ok_or(Error::Invalid)?;
    let (issuer, Start(session)) = channel::receive(h, None, deadline_after(8_000_000_000))? else {
        return Err(Error::Invalid);
    };
    let exchange = |m| {
        channel::send(h, &m)?;
        channel::receive(h, Some(issuer), deadline_after(125_000_000_000)).map(|(_, m)| m)
    };
    if exchange(Inspect)? != Denied {
        return Err(Error::Invalid);
    }
    let Publish(s) = exchange(Inspect)? else {
        return Err(Error::Denied);
    };
    if s.surface.session != session {
        return Err(Error::Invalid);
    }
    let node = s
        .nodes
        .iter()
        .find(|n| n.role == Role::Button && n.label == "Save")
        .ok_or(Error::Stale)?;
    let save = Invoke(s.request(node.id, PRESS)?);
    if exchange(save.clone())? != Denied || exchange(Inspect)? != Denied {
        return Err(Error::Invalid);
    }
    if exchange(save)? != Applied {
        return Err(Error::Denied);
    }
    channel::send(h, &End)
}
