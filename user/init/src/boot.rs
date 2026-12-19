//! The boot decision's sequence (KuraFS 6J-5; the decision is `sumi_supervise::boot`,
//! host-tested, and the asks `rescue.rs`): [`Stages::decide`] runs the decision from the Shift
//! answer to the second stage's start, and [`Stages::go_rescue`] the switch to the rescue
//! stage, with its teardown. `init`'s loop calls [`Stages::go_rescue`] again when the account
//! storage is given up later. Guest-only: nothing here has run in a guest yet.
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
//! `boot: rescue for <cause>, access <access>`.

use alloc::vec::Vec;

use sumi_config::{Config, STARTUP_KEY_NODE};
use sumi_rt::clock_get;
use sumi_rt::supervise::{Children, Ctx, Hooks};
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
    /// Runs the decision (`sumi_supervise::boot`'s module docs) with the first stage `config`,
    /// whose text is `text`, from the Shift answer to the second stage's start or the rescue
    /// stage.
    pub fn decide(&mut self, config: &Config, text: &str) -> Decided {
        let (mut decision, mut next) = Decision::new(config.publishes(STARTUP_KEY_NODE));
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
                        text,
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
            let names = killed
                .iter()
                .filter_map(|&i| self.held.node(i))
                .map(|n| n.name.as_str());
            let (t, mut step) = Teardown::stopped(storage_exited(names), clock_get());
            let step = loop {
                match step {
                    Step::Probe(at) => {
                        if at > clock_get() {
                            system::pause(ctx, at);
                        }
                        step = t.probed(rescue::probe(ctx), clock_get());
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
                    self.hooks.no_system();
                    return None;
                }
                Step::InPlace(probe) => {
                    ctx.log(format_args!("boot: rescue in place ({})", probe.word()))
                }
                Step::Probe(_) => {}
            }
        }
        // The stopped storage service's connection is dead: the rescue one is opened afresh.
        if let Some(conn) = ctx.storage.take() {
            close(&[conn]);
        }
        self.hooks.no_system();
        let _ = self.rescue.start_with(ctx, self.hooks);
        let group = &*self.rescue;
        let kurafsd = group.index(sumi_config::DISK_HOLDER);
        let alive = || kurafsd.is_some_and(|i| group.alive(i));
        let storage = storage_after(rescue::ask_storage(ctx, "rescue", alive));
        let report = decision.rescue_report(storage);
        if let Some((cause, access)) = report {
            ctx.log(format_args!(
                "boot: rescue for {cause:?}, access {access:?}"
            ));
        }
        report
    }
}
