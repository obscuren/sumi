//! Independent, optional verification-only accountd. A rescan replaces
//! every storage and console channel, but must not reset password delays.
//! Keep this one service (no mount, no authority, no account cache) alive
//! until shutdown. Neither a failed start nor a crash permits a retry.

use alloc::vec;
use alloc::vec::Vec;
use sumi_config::{Node, RESCUE_VERIFIER};
use sumi_proto::rescue::VERIFY_PORT;
use sumi_rt::supervise::{Children, Ctx, Hooks, StartError};
use sumi_rt::{Handle, channel_create, channel_write};

use crate::close;

/// Supervisor state shared across rescans. Only the first admission
/// may start the verifier. Later mounts receive distinct channels.
pub struct Verifier {
    node: Option<Node>,
    pub group: Option<Children>,
    manager: Option<Handle>,
}

impl Verifier {
    /// Save the optional launch configuration until the first mount.
    /// Without it, public operations remain available and proofs fail.
    pub fn new(node: Option<Node>) -> Self {
        Self {
            node,
            group: None,
            manager: None,
        }
    }

    /// The peer is the one endpoint held back during this admission.
    /// A later mount gets a fresh channel, even on the same physical disk.
    pub fn connect(&mut self, ctx: &Ctx, peer: Handle) {
        if let Some(node) = self.node.take()
            && let Ok(mut group) = Children::new(vec![node], false, crate::VERIFY_KEY)
        {
            group.start_with(ctx, self);
            self.group = Some(group);
        }
        if let Some(group) = &self.group {
            crate::boot::sample_budget(ctx, group);
        }
        if !self
            .manager
            .is_some_and(|h| channel_write(h, &[], &[peer]).is_ok())
        {
            close(&[peer]);
            ctx.log(format_args!("boot: password verification unavailable"));
        }
    }
}

impl Hooks for Verifier {
    fn before_start(
        &mut self,
        _: &Ctx,
        _: usize,
        node: &Node,
    ) -> Result<Vec<(&'static str, Handle)>, StartError> {
        let failed = StartError {
            step: "recovery verifier",
            status: sumi_proto::UNAVAILABLE,
            unbound: None,
        };
        // rescue_stage checked the full, non-restarting profile.
        if node.name != RESCUE_VERIFIER || self.manager.is_some() {
            return Err(failed);
        }
        let (manager, worker) = channel_create().map_err(|_| failed)?;
        self.manager = Some(manager);
        Ok(vec![(VERIFY_PORT, worker)])
    }
}

impl Drop for Verifier {
    fn drop(&mut self) {
        if let Some(h) = self.manager.take() {
            close(&[h]);
        }
    }
}
