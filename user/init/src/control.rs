//! A private, single-use return path for the recovery console.
//! Each start gets a new channel and watch key. A queued packet from
//! a retired console cannot consume the next console's channel.

use sumi_config::{Node, NodeIdentity, RESCUE_CONTROL, RESCUE_LOGIN, ROOT};
use sumi_proto::rescue::Control;
use sumi_rt::supervise::{Children, Ctx};
use sumi_rt::{
    Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, channel_create, channel_read, wait_async,
};

use crate::close;

/// The supervisor's end of the current recovery console's control
/// channel. A new endpoint always uses a different port key.
pub struct Console {
    key: u64,
    endpoint: Option<Handle>,
}

impl Console {
    /// Start without a channel. Only [`Self::start`] can attach one
    /// after checking the supervised node and its identity.
    pub fn new() -> Self {
        // Above all child groups, below the lifecycle and server keys.
        Self {
            key: 1 << 48,
            endpoint: None,
        }
    }

    /// Close the old endpoint before replacing the console. Its port
    /// notifications may still arrive after the handle has closed.
    pub fn retire(&mut self) {
        if let Some(h) = self.endpoint.take() {
            close(&[h]);
        }
    }

    /// Lack of this optional route leaves public recovery usable.
    pub fn start(&mut self, ctx: &Ctx, node: &Node) -> Option<(&'static str, Handle)> {
        self.retire();
        if node.name != RESCUE_LOGIN
            || node.parent.as_deref() != Some(ROOT)
            || node.program.as_deref() != Some("/boot/bin/rescued")
            || !node.args.is_empty()
            || node.identity != Some(NodeIdentity::Rescue)
            || self.key >= (1 << 60) - 1
        {
            return None;
        }
        self.key += 1;
        let (ours, theirs) = channel_create().ok()?;
        if wait_async(ours, SIG_READABLE | SIG_PEER_CLOSED, ctx.port, self.key).is_err() {
            close(&[ours, theirs]);
            return None;
        }
        self.endpoint = Some(ours);
        Some((RESCUE_CONTROL, theirs))
    }

    /// Route only events for the live endpoint. [`Self::take`] still
    /// has to check the sender and consume the message.
    pub fn owns(&self, key: u64) -> bool {
        self.endpoint.is_some() && self.key == key
    }

    /// Consume even a malformed event. A closed channel, an exited child,
    /// extra handles or any identity mismatch means no action.
    pub fn take(&mut self, group: &Children) -> Option<Control> {
        let channel = self.endpoint.take()?;
        let mut bytes = [0; sumi_proto::HEADER_LEN + 2];
        let mut info = MsgInfo::default();
        let read = channel_read(channel, &mut bytes, &mut [], &mut info);
        close(&[channel]);
        read.ok()?;
        let i = group.index(RESCUE_LOGIN)?;
        if !group.alive(i) {
            return None;
        }
        Control::receive(
            bytes.get(..info.bytes as usize)?,
            info.handles,
            info.stamp,
            group.pid(i)?,
        )
        .ok()
    }
}
