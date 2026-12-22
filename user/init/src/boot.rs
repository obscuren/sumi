//! The boot decision's sequence (KuraFS 6J-5; the decision is `sumi_supervise::boot`,
//! host-tested, and the asks `rescue.rs`): [`Stages::decide`] runs the decision from the boot
//! module's entry request to the second stage's start. [`Stages::go_rescue`] switches to
//! the rescue stage, with a teardown if needed. `init`'s loop calls [`Stages::go_rescue`]
//! again when the account storage is given up later.
//!
//! While it asks, `init` handles no child's exit (each wait holds every packet but `/boot`'s
//! for the loop). So each ask also stops at once when the service it asks is not running
//! (`Children::alive`): a `dispd` that crashed counts as Shift not held, without the 40 s; a
//! `kurafsd` that crashed, or whose start failed, is a failed storage service
//! (`ServiceFailed`), and the boot goes to rescue as before 6J-5b, only sooner. Its restart
//! never runs: the teardown stops it.
//!
//! Lines (tag `init`), besides the asks': `boot: <warning>` (a degraded or read-only pool);
//! `boot: no second stage; the first stage alone runs` (a first stage without `/sys`);
//! `boot: decision input out of turn (<step>)` (a wiring bug: the decision stays as it was);
//! `boot: rescue (<cause>)`; `boot: stopping the normal start`; `boot: rescue in place
//! (<drained|no device>)` or `boot: restart holding Shift to open the recovery menu (<why>)`;
//! `boot: rescue for <cause>, access <access>`; `boot: rescue hand-off: <why>` when the console
//! cannot be told ([`Handoff`]).
//!
//! **The hand-off** (KuraFS 6J-6): [`Handoff`] wraps the hooks of every start of the rescue
//! stage, here and in `init`'s loop (a restart). Each start of `rescued`
//! (`sumi_config::RESCUE_LOGIN`) gets a new channel as its bootstrap handle `rescue`
//! (`RESCUE_HANDOFF`); `init` writes the cause and access on its end
//! (`sumi_proto::rescue::RescueBoot`) and closes it: at once when they are known (a restart),
//! else once the rescue storage service has reported ([`Handoff::deliver`]). A start whose
//! channel cannot be made gets none, and `rescued` shows that it was not told.

use alloc::vec::Vec;

use sumi_config::boot::Boot;
use sumi_config::{Node, RESCUE_HANDOFF, RESCUE_LOGIN, STARTUP_KEY_NODE};
use sumi_proto::rescue::RescueBoot;
use sumi_rt::supervise::{Children, Ctx, Hooks, StartError};
use sumi_rt::{Handle, channel_create, channel_write, clock_get};
use sumi_supervise::boot::{
    Access, Cause, Decision, Next, SecondStage, Step, Teardown, accounts_node, shift_of,
    storage_after, storage_exited,
};

use crate::{close, graphical, rescue, system};

/// The reason the teardown passes in each `STOP` (KuraFS 6J-5). The lifecycle wire has two
/// reasons, power-off and reboot (`sumi_proto::lifecycle::Stop` refuses any other), and none
/// says "switching to rescue"; reboot is the nearer. No service the teardown stops (the
/// desktop group, the second stage, `kurafsd`) shows or acts on the reason today: each only
/// finishes and exits. `dispd`, which shows reboot notices, is not stopped.
const TEARDOWN_REASON: u8 = sumi_proto::power::ACTION_REBOOT;

/// What the boot decision starts and stops: the first stage's started nodes (`first`, where
/// `dispd` runs), the held nodes (`kurafsd`), the rescue stage's and the second stage's
/// groups, and the hooks they start with.
pub struct Stages<'s, 'c, H: Hooks> {
    pub ctx: &'s Ctx<'c>,
    pub hooks: &'s mut graphical::Startup<H>,
    pub first: &'s Children,
    pub held: &'s mut Children,
    pub rescue: &'s mut Children,
    pub control: &'s mut crate::control::Console,
    pub verifier: &'s mut crate::verifier::Verifier,
    pub second: &'s mut Option<Children>,
}

/// Where the decision ended: the decision itself (kept by `init` for later inputs), the index
/// of the account service in the second stage (watched for a give-up), and the cause and
/// access the console is to show, once rescue reported.
pub struct Decided {
    pub decision: Decision,
    pub accounts: Option<usize>,
    pub rescue: Option<(Cause, Access)>,
}

impl<H: Hooks> Stages<'_, '_, H> {
    /// Begin with the boot module's checked entry mode. Only an ordinary
    /// image may ask for Shift or start the held storage service.
    pub fn decide(&mut self, boot: &Boot<'_>) -> Decided {
        let config = &boot.first;
        let (mut decision, mut next) =
            Decision::start(boot.entry, config.publishes(STARTUP_KEY_NODE));
        let mut accounts = None;
        let mut report = None;
        loop {
            next = match next {
                Next::AskShift => {
                    let first = self.first;
                    let dispd = (0..first.len()).find(|&i| {
                        first
                            .node(i)
                            .is_some_and(|n| n.publish.iter().any(|(_, p)| p == STARTUP_KEY_NODE))
                    });
                    // Not a direct child of `init` (a test configuration): asked as long as
                    // the deadline lets.
                    let alive = || dispd.is_none_or(|i| first.alive(i));
                    decision.shift(shift_of(rescue::ask_shift(self.ctx, alive)))
                }
                Next::StartStorage => {
                    let _ = self.held.start_with(self.ctx, self.hooks);
                    let held = &*self.held;
                    let kurafsd = held.index(sumi_config::DISK_HOLDER);
                    let alive = || kurafsd.is_some_and(|i| held.alive(i));
                    let storage = rescue::ask_storage(self.ctx, "normal", alive);
                    decision.storage(storage_after(storage))
                }
                Next::StartSecond => {
                    if let Some(warning) = decision.warning() {
                        self.ctx.log(format_args!("boot: {warning}"));
                    }
                    let held = &*self.held;
                    let kurafsd = held.index(sumi_config::DISK_HOLDER);
                    let alive = || kurafsd.is_some_and(|i| held.alive(i));
                    match system::second_stage(
                        self.ctx,
                        config,
                        boot.text,
                        self.ctx.log,
                        self.hooks,
                        alive,
                    ) {
                        Ok(Some(started)) => {
                            let direct: Vec<_> = (0..started.len())
                                .filter_map(|i| started.node(i).cloned())
                                .collect();
                            accounts = accounts_node(&direct);
                            *self.second = Some(started);
                            decision.second(SecondStage::Started)
                        }
                        Ok(None) => {
                            self.ctx.log(format_args!(
                                "boot: no second stage; the first stage alone runs"
                            ));
                            decision.without_second()
                        }
                        Err(failure) => decision.second_failed(failure),
                    }
                }
                Next::Run => break,
                Next::Stay => {
                    self.ctx
                        .log(format_args!("boot: decision input out of turn (start)"));
                    break;
                }
                Next::Rescue { cause, teardown } => {
                    report = self.go_rescue(&decision, cause, teardown);
                    break;
                }
            };
        }
        Decided {
            decision,
            accounts,
            rescue: report,
        }
    }

    /// Goes to rescue for `cause` (KuraFS 6J-5). With `teardown` the normal start's services
    /// run: they are stopped in order (the desktop group, the second stage, then the held
    /// nodes, each last started first), and the rescue stage starts in place only if the
    /// storage service exited within its `stop_wait` and the block driver confirms it drained
    /// (owner ruling Q6, `sumi_supervise::boot::Teardown`); otherwise `init` logs the "restart
    /// holding Shift" line and starts nothing more (`None`). Once the rescue storage service
    /// reports, logs the cause and access the console is to show and returns them (the
    /// console itself is 6J-6 and 6J-7).
    pub fn go_rescue(
        &mut self,
        decision: &Decision,
        cause: Cause,
        teardown: bool,
    ) -> Option<(Cause, Access)> {
        let ctx = self.ctx;
        ctx.log(format_args!("boot: rescue ({cause:?})"));
        if teardown {
            ctx.log(format_args!("boot: stopping the normal start"));
            self.hooks.stop(ctx, TEARDOWN_REASON);
            if let Some(mut group) = self.second.take() {
                let _ = group.stop_all(ctx, TEARDOWN_REASON);
            }
            let killed = self.held.stop_all(ctx, TEARDOWN_REASON);
            if !drained(ctx, self.held, &killed) {
                self.hooks.no_system();
                rescue::show_log(ctx);
                return None;
            }
        }
        self.start_rescue(decision)
    }

    /// Retire the entire recovery session including temporary files, jobs
    /// and storage connections. Re-admit read-only using the original boot
    /// decision, including any stricter normal refusal.
    pub fn rescan(&mut self, decision: &Decision) -> Option<(Cause, Access)> {
        let ctx = self.ctx;
        self.control.retire();
        let killed = self.rescue.stop_all_with(ctx, TEARDOWN_REASON, self.hooks);
        if !drained(ctx, self.rescue, &killed) {
            rescue::show_log(ctx);
            return None;
        }
        // A rescan takes fresh keys below the long-lived verifier.
        // Leave its exit and timer packets in a disjoint range.
        if let Err(e) = self.rescue.renew_after_stop(crate::VERIFY_KEY) {
            ctx.log(format_args!(
                "boot: cannot renew recovery ({e:?}), restart holding Shift"
            ));
            rescue::show_log(ctx);
            return None;
        }
        self.start_rescue(decision)
    }

    fn start_rescue(&mut self, decision: &Decision) -> Option<(Cause, Access)> {
        let ctx = self.ctx;
        // The stopped storage service's connection is dead: the rescue one is opened afresh.
        if let Some(conn) = ctx.storage.take() {
            close(&[conn]);
        }
        self.hooks.no_system();
        // `rescued` starts with the stage, before the report: its hand-off waits for it.
        let mut handoff = Handoff::new(&mut *self.hooks, self.control, None);
        let _ = self.rescue.start_with(ctx, &mut handoff);
        let group = &*self.rescue;
        let kurafsd = group.index(sumi_config::DISK_HOLDER);
        let alive = || kurafsd.is_some_and(|i| group.alive(i));
        let storage = storage_after(rescue::ask_storage(ctx, "rescue", alive));
        let report = decision.rescue_report(storage);
        sample_budget(ctx, group);
        if let Some((cause, access)) = report {
            ctx.log(format_args!(
                "boot: rescue for {}, access {}",
                cause.name(),
                access.name()
            ));
        }
        // Do not connect on a stop, absent report or ambiguous mount.
        // An automatic storage restart needs fresh admission via Rescan.
        if report.is_some_and(|(_, access)| access.no_read().is_none())
            && let Some(peer) = handoff.mount_peer.take()
        {
            self.verifier.connect(ctx, peer);
        }
        handoff.deliver(ctx, report);
        report
    }
}

/// Sample only at session boundaries, never per file or per keypress.
/// These are live counts including descendants, not peak measurements.
pub fn sample_budget(ctx: &Ctx, group: &Children) {
    for i in 0..group.len() {
        if let (Some(node), Some((used, caps))) = (group.node(i), group.budget(i)) {
            ctx.log(format_args!(
                "recovery {} frames {}/{}, reserved {} frames and {} kernel bytes",
                node.name, used.frames, caps.frames, caps.reserve_frames, caps.reserve_kernel_bytes
            ));
        }
    }
}

/// A rescan and a normal fallback both need a timely storage exit
/// and confirmation that no previous source client remains.
fn drained(ctx: &Ctx, group: &Children, killed: &[usize]) -> bool {
    let names = killed
        .iter()
        .filter_map(|&i| group.node(i))
        .map(|n| n.name.as_str());
    let (t, mut step) = Teardown::stopped(storage_exited(names), clock_get());
    let step = loop {
        match step {
            Step::Probe(at) => {
                if at > clock_get() {
                    system::pause(ctx, at);
                }
                step = t.probed(rescue::probe(ctx, t.deadline()), clock_get());
            }
            done => break done,
        }
    };
    match step {
        Step::Screen(why) => {
            ctx.log(format_args!(
                "boot: restart holding Shift to open the recovery menu ({})",
                why.word()
            ));
            return false;
        }
        Step::InPlace(probe) => ctx.log(format_args!("boot: rescue in place ({})", probe.word())),
        Step::Probe(_) => {}
    }
    true
}

/// The hooks of a start of the rescue stage (KuraFS 6J-6, the module docs): `inner`'s, and for
/// each start of `rescued` a hand-off channel. `told` is the cause and access once known; the
/// ends of the starts before that wait in `waiting` for [`Handoff::deliver`].
pub struct Handoff<'h, K: Hooks> {
    inner: &'h mut K,
    control: &'h mut crate::control::Console,
    told: Option<(Cause, Access)>,
    waiting: Vec<Handle>,
    mount_peer: Option<Handle>,
}

impl<'h, K: Hooks> Handoff<'h, K> {
    /// Wrap one launch or restart. A restart can reuse the storage
    /// report in `told`. A first launch queues handoff until [`Self::deliver`].
    pub fn new(
        inner: &'h mut K,
        control: &'h mut crate::control::Console,
        told: Option<(Cause, Access)>,
    ) -> Self {
        Handoff {
            inner,
            control,
            told,
            waiting: Vec::new(),
            mount_peer: None,
        }
    }

    /// The rescue storage service reported: `told` (`None`: nothing to tell) goes on every
    /// channel that waits, each closed after.
    pub fn deliver(&mut self, ctx: &Ctx, told: Option<(Cause, Access)>) {
        self.told = told;
        for end in core::mem::take(&mut self.waiting) {
            tell(ctx, end, told);
        }
    }
}

impl<K: Hooks> Drop for Handoff<'_, K> {
    /// An end nobody delivered on closes without a word: `rescued` shows it was not told.
    fn drop(&mut self) {
        if let Some(h) = self.mount_peer.take() {
            close(&[h]);
        }
        close(&core::mem::take(&mut self.waiting));
    }
}

/// Writes `told` on `end` (if any) and closes it. A write that fails is logged: the console
/// shows that it was not told. `PeerClosed` is not: the start that end was for has ended (a
/// `rescued` that died before the report), and its restart gets a channel of its own, told
/// at its start.
fn tell(ctx: &Ctx, end: Handle, told: Option<(Cause, Access)>) {
    if let Some((cause, access)) = told {
        let mut buf = [0u8; 32];
        let sent = RescueBoot {
            cause: cause.byte(),
            access: access.byte(),
        }
        .encode(&mut buf)
        .map_err(|_| sumi_rt::Error::Invalid)
        .and_then(|n| channel_write(end, &buf[..n], &[]));
        match sent {
            Ok(()) | Err(sumi_rt::Error::PeerClosed) => {}
            Err(e) => ctx.log(format_args!("boot: rescue hand-off: {e:?}")),
        }
    }
    close(&[end]);
}

impl<K: Hooks> Hooks for Handoff<'_, K> {
    fn before_start(
        &mut self,
        ctx: &Ctx,
        i: usize,
        node: &Node,
    ) -> Result<Vec<(&'static str, Handle)>, StartError> {
        let mut extra = self.inner.before_start(ctx, i, node)?;
        if node.name == sumi_config::DISK_HOLDER
            && node.program.as_deref() == Some("/boot/bin/kurafsd")
            && node.args == [sumi_config::RESCUE_ARG]
            && self.told.is_none()
            && let Ok((peer, end)) = channel_create()
        {
            if let Some(old) = self.mount_peer.replace(peer) {
                close(&[old]);
            }
            extra.push((sumi_proto::rescue::VERIFY_PORT, end));
        }
        if node.name != RESCUE_LOGIN {
            return Ok(extra);
        }
        match channel_create() {
            Ok((ours, theirs)) => {
                if self.told.is_some() {
                    tell(ctx, ours, self.told);
                } else {
                    self.waiting.push(ours);
                }
                extra.push((RESCUE_HANDOFF, theirs));
                if let Some(route) = self.control.start(ctx, node) {
                    extra.push(route);
                } else {
                    ctx.log(format_args!("boot: local recovery controls unavailable"));
                }
            }
            Err(e) => ctx.log(format_args!("boot: rescue hand-off: {e:?}")),
        }
        Ok(extra)
    }

    fn started(&mut self, ctx: &Ctx, i: usize, node: &Node) {
        self.inner.started(ctx, i, node);
    }

    fn ended(&mut self, ctx: &Ctx, i: usize, node: &Node) {
        if node.name == RESCUE_LOGIN {
            self.control.retire();
        }
        self.inner.ended(ctx, i, node);
    }
}
