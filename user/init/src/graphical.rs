//! Delay the optional graphical group without giving any client a
//! supervisor endpoint. Only dispd can request a start. Only logind
//! can request the fixed application service view for a new session.
//! Normal restart budgets apply after the first start.
use super::*;
use sumi_config::{Desktop, Node, session_view};
use sumi_proto::{NOT_FOUND, Status};
use sumi_rt::supervise::{Hooks, STORAGE_WAIT_NS, StartError};

const REQUEST: u64 = 5;
/// How long `nsd` may take to look for the services of `appd`'s view and to derive it.
const VIEW_WAIT_NS: u64 = 2_000_000_000;
const VIEW: u64 = 6;
// Children::owns covers its timer and one key per configured service.
const GROUP: u64 = 1 << 32;

pub(super) struct Startup<H> {
    pub inner: H,
    mode: Option<Desktop>,
    waiting: Option<Handle>,
    graphical_login: bool,
    login: Option<Handle>,
    group: Option<Children>,
    started: bool,
    splash: bool,
    total: u16,
    /// The first stage's direct services, by name (`total` of them), and those started at
    /// least once: by name, as one group's indices are not another's (the held `kurafsd` is
    /// index 0 of its own group, as `devd` is of the first; KuraFS 6J-5b), and the second
    /// stage's services are not counted.
    expected: alloc::collections::BTreeSet<String>,
    complete: alloc::collections::BTreeSet<String>,
    /// The boot latch (KuraFS 6L-2b, `sumi_proto::storage::latch`): made once at boot and
    /// kept for the whole boot, never closed; each normal start of the storage service gets
    /// a duplicate (`sumi_supervise::latch`). `None` if it could not be made: `kurafsd` then
    /// starts no trial and serves the default.
    pub latch: Option<Handle>,
    /// Whether a writable duplicate of the latch was lent this boot: only the first start
    /// gets one (`sumi_supervise::latch::latch_rights`).
    latch_lent_writable: bool,
}

impl<H: Hooks> Startup<H> {
    pub fn new(inner: H, nodes: &mut Vec<Node>, log: Handle, splash: bool) -> Self {
        let mode = nodes.iter().find_map(|n| n.desktop);
        let mut group = None;
        if let Some(mode) = mode {
            let (deferred, rest) = core::mem::take(nodes)
                .into_iter()
                .partition::<Vec<_>, _>(|n| matches!(n.name.as_str(), "windowd" | "appd"));
            *nodes = rest;
            if mode != Desktop::Off {
                match Children::new(deferred, false, GROUP) {
                    Ok(c) => group = Some(c),
                    Err(e) => {
                        let _ = debug_format(log, format_args!("desktop unavailable {e:?}"));
                    }
                }
            }
        }
        let expected: alloc::collections::BTreeSet<String> =
            nodes.iter().map(|n| n.name.clone()).collect();
        Self {
            splash: splash && mode == Some(Desktop::Boot),
            total: u16::try_from(expected.len()).unwrap_or(0),
            expected,
            complete: Default::default(),
            inner,
            mode,
            waiting: None,
            graphical_login: false,
            login: None,
            group,
            started: false,
            latch: None,
            latch_lent_writable: false,
        }
    }

    /// The boot latch's duplicate for `node`'s start, if it gets one
    /// (`sumi_supervise::latch::gets_latch`): writable for the boot's first start while the
    /// latch holds nothing, read-only for every later start, once it holds anything, or if it
    /// cannot be read. A failed duplicate is logged and the start goes on without it
    /// (`kurafsd` then starts no trial).
    fn latch_for(&mut self, ctx: &Ctx, node: &Node) -> Option<(&'static str, Handle)> {
        use sumi_proto::storage::latch::{BOOT_LATCH, LATCH_LEN};
        let latch = self.latch?;
        if !sumi_supervise::latch::gets_latch(node) {
            return None;
        }
        let mut bytes = [0u8; LATCH_LEN];
        let read = sumi_rt::vmo_read(latch, 0, &mut bytes)
            .ok()
            .map(|()| &bytes);
        let rights = sumi_supervise::latch::latch_rights(read, self.latch_lent_writable);
        match sumi_rt::handle_duplicate(latch, rights) {
            Ok(h) => {
                self.latch_lent_writable |= rights & sumi_rt::rights::WRITE != 0;
                Some((BOOT_LATCH, h))
            }
            Err(e) => {
                ctx.log(format_args!("boot latch not lent to {}: {e:?}", node.name));
                None
            }
        }
    }

    /// A queued display request cannot start a greeter without a login service.
    /// A zero total ends the optional splash immediately, revealing the boot log.
    pub fn no_system(&mut self) {
        self.group = None;
        if let Some(h) = self.waiting.take() {
            if self.splash {
                let _ = sumi_rt::channel_write(h, &[0; 4], &[]);
            }
            close(&[h]);
        }
    }

    // Only the private channel to graphical logind can authorize a desktop drain.
    pub fn login_for_stop(&self) -> Result<Option<Handle>, ()> {
        if self.started && self.login.is_some() {
            return Ok(self.login);
        }
        if self.started && self.mode.is_some() && self.graphical_login {
            return Err(());
        }
        Ok(None)
    }
    pub fn stop(&mut self, ctx: &Ctx, reason: u8) {
        if let Some(mut group) = self.group.take() {
            group.stop_all(ctx, reason);
        }
    }

    pub fn packet(&mut self, ctx: &Ctx, p: &Packet) -> bool {
        if p.key == VIEW {
            let Some(h) = self.login else { return true };
            let mut info = MsgInfo::default();
            let mut request = [0; 8];
            let mut quota = [Handle(0)];
            let result = sumi_rt::channel_read(h, &mut request, &mut quota, &mut info);
            let number = &request[..4];
            if result == Err(Error::ShouldWait) {
                return true;
            }
            if result.is_err() {
                self.login = None;
                close(&[h]);
                return true;
            }
            if info.handles == 1 && info.bytes == 8 && number != [0; 4] && self.started {
                // Only logind can send this request. The storage node
                // passes directly to nsd. Losing storage must not
                // prevent recovery through a fresh, stateless session.
                let uid = u32::from_le_bytes(request[4..].try_into().unwrap());
                // A derive gives its quota away, also when it fails.
                let again = sumi_rt::handle_duplicate(quota[0], sumi_rt::QUOTA_RIGHTS);
                // Both tries together take no longer than one may: the loop waits for them.
                let until = sumi_rt::deadline_after(STORAGE_WAIT_NS + VIEW_WAIT_NS);
                let mut view = desktop_view(ctx, uid, quota[0], until);
                if let Ok(quota) = again {
                    if view == Err(NOT_FOUND) {
                        // One was unbound since it was looked up.
                        view = desktop_view(ctx, uid, quota, until);
                    } else {
                        close(&[quota]);
                    }
                }
                match view {
                    Ok(v) => {
                        if sumi_rt::channel_write(h, number, &[v]).is_err() {
                            close(&[v])
                        }
                    }
                    Err(e) => {
                        ctx.log(format_args!(
                            "cannot supply desktop view {}",
                            sumi_rt::supervise::StatusName(e)
                        ));
                        let _ = sumi_rt::channel_write(h, number, &[]);
                    }
                }
            } else {
                close(&quota[..info.handles as usize]);
                let _ = sumi_rt::channel_write(h, number, &[]);
            }
            if wait_async(h, SIG_READABLE | SIG_PEER_CLOSED, ctx.port, VIEW).is_err() {
                self.login = None;
                close(&[h]);
            }
            return true;
        }
        if p.key == REQUEST {
            let Some(h) = self.waiting else { return true };
            let mut info = MsgInfo::default();
            let mut b = [0];
            match sumi_rt::channel_read(h, &mut b, &mut [], &mut info) {
                // A stale wake from the previous display instance.
                Err(Error::ShouldWait) => return true,
                Ok(()) if b == [1] && info.bytes == 1 && info.handles == 0 => {
                    self.started = true;
                    ctx.log(format_args!("desktop start requested"));
                    if let Some(c) = &mut self.group {
                        let _ = c.start_with(ctx, &mut self.inner);
                    }
                }
                _ => ctx.log(format_args!("desktop start cancelled")),
            }
            close(&[h]);
            self.waiting = None;
            return true;
        }
        if let Some(c) = &mut self.group
            && c.owns(p.key)
        {
            let _ = c.packet_with(ctx, p, &mut self.inner);
            return true;
        }
        false
    }
}

/// Derives `appd`'s view, for a session of the user `uid`, from what is bound now. `quota` is given
/// away whatever happens. Nothing waits past `until`.
fn desktop_view(ctx: &Ctx, uid: u32, quota: Handle, until: u64) -> Result<Handle, Status> {
    let store = sumi_rt::supervise::desktop_storage(ctx, uid, until)
        .ok()
        .map(|h| ("/var/private/appd", h));
    if store.is_none() {
        ctx.log(format_args!("desktop state unavailable"))
    }
    let until = sumi_rt::deadline_after(VIEW_WAIT_NS).min(until);
    // A service that is missing or down costs the session that service, not the view.
    let look = |dir: &str| sumi_rt::ns::names_in(ctx.view, dir, until);
    let (keep, missing, failed) = session_view::bound_or_all(session_view::DESKTOP_VIEW, look);
    for path in missing {
        ctx.log(format_args!("desktop view lacks {path} (not bound)"));
    }
    if let Some(e) = failed {
        ctx.log(format_args!(
            "desktop view: cannot look up what is bound: {}",
            sumi_rt::supervise::StatusName(e)
        ));
    }
    sumi_rt::ns::derive(ctx.view, &keep, store.as_slice(), quota, until)
}

impl<H: Hooks> Hooks for Startup<H> {
    fn before_start(
        &mut self,
        ctx: &Ctx,
        i: usize,
        node: &Node,
    ) -> Result<Vec<(&'static str, Handle)>, StartError> {
        let mut extra = self.inner.before_start(ctx, i, node)?;
        extra.extend(self.latch_for(ctx, node));
        if self.group.is_some() && sumi_supervise::latch::graphical_login(node) {
            self.graphical_login = true;
            let Ok((a, b)) = channel_create() else {
                return Ok(extra);
            };
            if wait_async(a, SIG_READABLE | SIG_PEER_CLOSED, ctx.port, VIEW).is_ok() {
                self.login = Some(a);
                extra.push(("desktop-view", b));
            } else {
                close(&[a, b]);
            }
        }
        if node.name == "dispd" && self.group.is_some() && !self.started {
            let name = if self.splash {
                "desk-splash"
            } else if self.mode == Some(Desktop::Boot) {
                "desk-boot"
            } else {
                "desk-f6"
            };
            // Failure here must never prevent display of the text consoles.
            if let Ok((a, b)) = channel_create() {
                if wait_async(a, SIG_READABLE | SIG_PEER_CLOSED, ctx.port, REQUEST).is_ok() {
                    self.waiting = Some(a);
                    extra.push((name, b));
                    ctx.log(format_args!("desktop waiting {name}"));
                    return Ok(extra);
                }
                close(&[a, b]);
            }
            ctx.log(format_args!("desktop start channel unavailable"));
        }
        Ok(extra)
    }
    fn started(&mut self, ctx: &Ctx, i: usize, node: &Node) {
        if self.splash
            && node
                .program
                .as_deref()
                .is_some_and(|p| p.starts_with("/boot/"))
            && self.expected.contains(&node.name)
            && self.complete.insert(node.name.clone())
            && let Some(h) = self.waiting
        {
            // Bounded, best-effort progress. Count each direct service
            // once, including those started before the framebuffer owner.
            let mut msg = [0; 4];
            msg[..2].copy_from_slice(&(self.complete.len() as u16).to_le_bytes());
            msg[2..].copy_from_slice(&self.total.to_le_bytes());
            let _ = sumi_rt::channel_write(h, &msg, &[]);
        }
        self.inner.started(ctx, i, node)
    }
    fn ended(&mut self, ctx: &Ctx, i: usize, node: &Node) {
        if node.name == "logind"
            && let Some(h) = self.login.take()
        {
            close(&[h]);
        }
        if node.name == "dispd"
            && let Some(h) = self.waiting.take()
        {
            close(&[h]);
        }
        self.inner.ended(ctx, i, node)
    }
}
