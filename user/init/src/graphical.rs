//! Delay the optional graphical group without giving any client a
//! supervisor endpoint. Only dispd can request a start. Only logind
//! can request the fixed application service view for a new session.
//! Normal restart budgets apply after the first start.
use super::*;
use sumi_config::{Desktop, Node};
use sumi_rt::supervise::{Hooks, StartError};

const REQUEST: u64 = 5;
const VIEW: u64 = 6;
// Children::owns covers its timer and one key per configured service.
const GROUP: u64 = 1 << 32;

/// The paths of the fixed application service view `logind` asks for a new graphical
/// session. Like a console session's view ([`sumi_config::session_view::KEEP`]) it keeps
/// `/svc/net` (`netd`, phase 11: every session may open sockets) and `/svc/dns` (`dnsd`,
/// phase 11 milestone 3: every session may resolve names); [`NETWORK`] pins both lists.
const DESKTOP_VIEW: &[&str] = &[
    "/boot",
    "/bin",
    "/usr",
    "/applications",
    "/sys",
    "/tmp",
    "/etc",
    "/home",
    sumi_config::ACCOUNTS_NODE,
    "/svc/privilege",
    "/svc/net",
    "/svc/dns",
    "/admin/window/admission",
    "/admin/display/consent",
];

/// The network services every session's view keeps, graphical or console.
const NETWORK: &[&str] = &["/svc/net", "/svc/dns"];

const fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

const fn holds(list: &[&str], path: &str) -> bool {
    let mut i = 0;
    while i < list.len() {
        if same(list[i], path) {
            return true;
        }
        i += 1;
    }
    false
}

/// `init` has no host tests (a `no_std` binary, `test = false`), so this is checked when it
/// is built: the graphical session's view and the console session's keep the same network
/// services.
const _: () = {
    let mut i = 0;
    while i < NETWORK.len() {
        assert!(
            holds(DESKTOP_VIEW, NETWORK[i]),
            "the graphical session's view must keep every network service"
        );
        assert!(
            holds(sumi_config::session_view::KEEP, NETWORK[i]),
            "the console session's view must keep every network service"
        );
        i += 1;
    }
};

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
                let store = sumi_rt::supervise::desktop_storage(ctx, uid)
                    .ok()
                    .map(|h| ("/var/private/appd", h));
                if store.is_none() {
                    ctx.log(format_args!("desktop state unavailable"))
                }
                match sumi_rt::ns::derive(
                    ctx.view,
                    DESKTOP_VIEW,
                    store.as_slice(),
                    quota[0],
                    sumi_rt::deadline_after(2_000_000_000),
                ) {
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
impl<H: Hooks> Hooks for Startup<H> {
    fn before_start(
        &mut self,
        ctx: &Ctx,
        i: usize,
        node: &Node,
    ) -> Result<Vec<(&'static str, Handle)>, StartError> {
        let mut extra = self.inner.before_start(ctx, i, node)?;
        extra.extend(self.latch_for(ctx, node));
        if self.group.is_some()
            && node.name == "logind"
            && node.program.as_deref() == Some("/sys/services/logind")
            && (node.args == ["graphical"] || node.args == ["graphical", "--desktop-capacity"])
        {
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
