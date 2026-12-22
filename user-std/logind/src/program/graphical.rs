//! F6 shares the asynchronous account clients with the consoles. Its
//! probe has a separate job, outside all five reserved text slots.
use super::*;
mod broker;
pub(super) use broker::{KEY_BROKER, KEY_END};
use logind::budget::Profile;
use logind::dialogue::{Account, DELAY_NS};
use logind::stage::{Chosen, Crossing, Stage, Stop};
use sumi_proto::{
    accounts::Verify,
    screen::login::{CAP, Kind, Message},
};
use sumi_rt::{JOB_NEW_APP, JobLimits, clock_get, deadline_after, job_create, job_kill};
pub(super) const KEY_VIEW: u64 = 7;
pub(super) const KEY: u64 = 4;
pub(super) const PROBE: u64 = 5;

struct Session {
    job: Handle,
    ticket: [u8; 16],
    number: u32,
    account: Account,
    probe: Option<Handle>,
    app: Option<u64>,
    locked: bool,
    broker: Option<broker::Broker>,
}
impl Drop for Session {
    fn drop(&mut self) {
        if let Some(h) = self.probe.take() {
            close(&[h]);
        }
        let _ = job_kill(self.job);
        close(&[self.job]);
    }
}
pub(super) struct Desktop {
    profile: Option<Profile>,
    shutdown: Option<std::os::sumi::handle::OwnedHandle>,
    committed: bool,
    power_until: u64,
    halted: bool,
    draining: Option<Session>,
    views: Option<Handle>,
    channel: Option<Handle>,
    serial: u64,
    session: Option<Session>,
    stage: Stage,
    retry: u64,
    until: u64,
    backoff: u64,
    tx: Option<u32>,
    /// Whether `dispd` was told the installation needs its first administrator (`Setup`
    /// instead of `Ready`, KuraFS 6M-3b-2), and not yet `Ready`.
    setup_shown: bool,
}
impl Desktop {
    pub(super) fn new(views: Option<Handle>, port: Handle) -> Self {
        let on = views
            .is_some_and(|h| wait_async(h, SIG_READABLE | SIG_PEER_CLOSED, port, KEY_VIEW).is_ok());
        Self {
            profile: views.map(|_| {
                if std::env::args().skip(1).any(|s| s == "--desktop-capacity") {
                    Profile::Desktop
                } else {
                    Profile::Fixture
                }
            }),
            shutdown: None,
            committed: false,
            power_until: WAIT_FOREVER,
            halted: false,
            draining: None,
            views,
            channel: None,
            serial: 0,
            session: None,
            stage: Stage::Idle,
            retry: if on { 0 } else { WAIT_FOREVER },
            until: WAIT_FOREVER,
            backoff: 0,
            tx: None,
            setup_shown: false,
        }
    }
    fn send(&self, m: Message<'_>) -> Result<(), ()> {
        let mut b = [0; CAP];
        let n = m.encode(&mut b).map_err(|_| ())?;
        channel_write(self.channel.ok_or(())?, &b[..n], &[]).map_err(|_| ())
    }
    /// Start a fresh protected login channel. The trial notice is
    /// informational and can only accompany a ready login. A fresh
    /// installation always needs setup on console 1 first.
    fn connect(
        &mut self,
        marks: Handle,
        port: Handle,
        setup: bool,
        trial_boot: bool,
    ) -> Result<(), ()> {
        let mut b = [0; CAP];
        let n = Message::signal(Kind::Attach, 0)
            .encode(&mut b)
            .map_err(|_| ())?;
        let (a, t) = channel_create().map_err(|_| ())?;
        if wait_async(a, SIG_READABLE | SIG_PEER_CLOSED, port, KEY).is_err()
            || channel_write(marks, &b[..n], &[t]).is_err()
        {
            close(&[a, t]);
            return Err(());
        }
        self.channel = Some(a);
        self.serial = 0;
        self.retry = WAIT_FOREVER;
        self.setup_shown = setup;
        let ready = if setup {
            Kind::Setup
        } else if trial_boot {
            Kind::TrialReady
        } else {
            Kind::Ready
        };
        self.send(Message::signal(ready, 0))
    }
    /// Resolve a live application by kernel membership. Handles for the
    /// privilege service are only in the terminal view. Application ids
    /// and the account name supplied by clients are never evidence.
    pub(super) fn session_of(&self, app: u64) -> Result<SessionReply, Status> {
        let s = self
            .session
            .as_ref()
            .or(self.draining.as_ref())
            .ok_or(NOT_FOUND)?;
        let mut pids = [0; logind::budget::DESKTOP.processes as usize];
        let count = sumi_rt::job_list(s.job, &mut pids).map_err(|_| UNAVAILABLE)?;
        let live = pids
            .get(..usize::try_from(count).map_err(|_| UNAVAILABLE)?)
            .ok_or(UNAVAILABLE)?;
        for &pid in live {
            let Ok(p) = sumi_rt::process_info(s.job, pid) else {
                continue;
            };
            if p.app != app {
                continue;
            }
            if self.stage != Stage::Open
                || s.locked
                || s.ticket == [0; 16]
                || p.uid != s.account.uid
                || p.state != sumi_abi::PROCESS_RUNNING
            {
                return Err(UNAVAILABLE);
            }
            return Ok(SessionReply {
                console: sumi_proto::sessions::GRAPHICAL,
                ticket: s.ticket,
                uid: s.account.uid,
                session: s.number,
            });
        }
        Err(NOT_FOUND)
    }
    pub(super) fn uid(&self) -> Option<u32> {
        self.session
            .as_ref()
            .or(self.draining.as_ref())
            .map(|s| s.account.uid)
    }
}
impl Logind {
    /// Whether the greeter is to point to console 1 (KuraFS 6M-3b-2): `None` while the setup
    /// state is not known, after asking it if no ask of `logind`'s own is out.
    fn desktop_setup(&mut self) -> Option<bool> {
        match self.known {
            Known::Established => Some(false),
            Known::Needed => Some(true),
            Known::Unknown => {
                if !self.setup_asks.values().any(|&id| id == 0) {
                    self.ask_setup(0);
                }
                None
            }
        }
    }
    /// The setup state is known now: a greeter not connected yet whose connect was put off
    /// for it is connected at the next turn of the loop, not a second later.
    pub(crate) fn desktop_setup_known(&mut self) {
        if self.desk.channel.is_none()
            && self.graphical_enabled()
            && self.desk.retry != WAIT_FOREVER
        {
            self.desk.retry = 0;
        }
    }
    /// The installation has its accounts: a greeter told `Setup` is told `Ready` (serial 0,
    /// as at the start: it made no request meanwhile).
    pub(crate) fn desktop_setup_done(&mut self) {
        if self.desk.setup_shown && self.desk.channel.is_some() {
            self.desk.setup_shown = false;
            if self.desk.send(Message::signal(Kind::Ready, 0)).is_err() {
                self.disconnected();
            }
        }
    }
    pub(crate) fn graphical_enabled(&self) -> bool {
        self.desk.profile.is_some()
    }
    pub(crate) fn console_pool(&self, cap: JobLimits) -> JobLimits {
        logind::budget::console_pool(cap, self.desk.profile)
    }
    fn drop_desktop(&mut self) {
        self.desk.power_until = WAIT_FOREVER;
        if !self.desk.committed {
            self.desk.shutdown = None;
        }
        if let Some(mut s) = self.desk.session.take() {
            s.broker = None;
            if let Some(h) = s.probe.take() {
                close(&[h]);
            }
            let _ = job_kill(s.job);
            self.desk.draining = Some(s);
        }
        self.desk.until = WAIT_FOREVER;
        self.desk.stage = Stage::Idle;
    }
    fn disconnected(&mut self) {
        self.drop_desktop();
        if let Some(h) = self.desk.channel.take() {
            close(&[h]);
        }
        self.desk.retry = deadline_after(SECOND);
    }
    fn notify_desktop(&mut self, kind: Kind) {
        let mut msg = Message::signal(kind, self.desk.serial);
        if kind == Kind::Accepted {
            let Some(s) = &self.desk.session else {
                return self.disconnected();
            };
            msg.name = &s.account.name;
            msg.ticket = s.ticket;
        }
        if self.desk.send(msg).is_err() {
            self.disconnected();
        }
    }
    pub(super) fn terminate_desktop(&mut self) {
        self.drop_desktop();
        if self.desk.draining.is_none() {
            self.notify_desktop(Kind::Ended);
        }
    }
    fn refused_desktop(&mut self) {
        self.desk.stage = Stage::Delay;
        self.desk.backoff = deadline_after(DELAY_NS);
        self.desk.until = self.desk.backoff;
    }
    pub(super) fn desktop_deadline(&mut self) -> u64 {
        let now = clock_get();
        // Keep the five console channels live while waiting for the
        // last kernel reference to disappear. Never overlap user jobs.
        if let Some(s) = &self.desk.draining {
            if !matches!(sumi_rt::job_usage(s.job),Ok(u) if u.frames==0&&u.kernel_bytes==0&&u.threads==0&&u.processes==0)
            {
                return now.saturating_add(20 * MS);
            }
            let n = s.number;
            self.desk.draining = None;
            if self.desk.committed {
                self.approve_stop();
            }
            self.say(format_args!("desktop session {n} ended, job empty"));
            if self.desk.channel.is_some() {
                self.notify_desktop(Kind::Ended);
            }
        }
        if self.desk.power_until <= now {
            self.desk.power_until = WAIT_FOREVER;
            self.desk.shutdown = None;
            if let Some(b) = self.desk.session.as_mut().and_then(|s| s.broker.as_mut()) {
                b.expire();
            }
            // As for a lock, the broker has 3 s to answer. Past them nobody could unlock.
            if self.desk.session.as_ref().is_some_and(|s| s.locked) {
                self.desk.until = deadline_after(3 * SECOND);
            }
            self.say(format_args!("desktop shutdown vote expired"));
        }
        if self.desk.retry <= now {
            self.desk.retry = deadline_after(SECOND);
            // KuraFS 6M-3b-2: what the greeter shows first waits for the setup state.
            if let Some(setup) = self.desktop_setup()
                && let Ok(h) = self.marks.connection(self.view, self.port)
                && self
                    .desk
                    .connect(h, self.port, setup, self.trial_boot)
                    .is_err()
            {
                self.disconnected();
            }
        }
        if self.desk.until <= now {
            self.desk.until = WAIT_FOREVER;
            match self.desk.stage {
                Stage::Delay => {
                    self.desk.stage = if self.desk.session.is_some() {
                        Stage::Locked
                    } else {
                        Stage::Idle
                    };
                    self.notify_desktop(Kind::Refused);
                }
                Stage::Checking => self.refused_desktop(),
                Stage::Ending => {
                    if let Some(s) = self.desk.session.as_mut()
                        && let Some(b) = s.broker.as_mut()
                    {
                        if b.waiting() {
                            self.notify_desktop(Kind::Waiting)
                        } else if b.committing() || (s.locked && b.withdrawing()) {
                            self.terminate_desktop()
                        }
                    }
                }
                Stage::Probe
                | Stage::Recheck
                | Stage::Starting
                | Stage::Linking
                | Stage::Locking
                | Stage::Unlocking => self.terminate_desktop(),
                _ => {}
            }
        }
        self.desk
            .retry
            .min(self.desk.until)
            .min(self.desk.power_until)
    }
    pub(super) fn desktop_packet(&mut self) {
        let Some(h) = self.desk.channel else { return };
        let mut b = Zeroizing::new(vec![0; CAP]);
        let mut info = MsgInfo::default();
        match channel_read(h, &mut b, &mut [], &mut info) {
            Err(Error::ShouldWait) => return,
            Ok(()) if info.handles == 0 => {
                let msg = &b[..info.bytes as usize];
                if sumi_proto::screen::Notice::decode(msg).is_ok_and(|n| n.message.is_empty()) {
                    if let Some(b) = self.desk.session.as_ref().and_then(|s| s.broker.as_ref()) {
                        b.countdown(msg);
                    }
                } else {
                    let Ok(m) = Message::decode(msg, 0) else {
                        return self.disconnected();
                    };
                    if self.desktop_command(m).is_err() {
                        return self.disconnected();
                    }
                }
            }
            _ => return self.disconnected(),
        }
        if self.desk.channel == Some(h)
            && wait_async(h, SIG_READABLE | SIG_PEER_CLOSED, self.port, KEY).is_err()
        {
            self.disconnected();
        }
    }
    fn desktop_command(&mut self, m: Message<'_>) -> Result<(), ()> {
        if self.desk.draining.is_some() || self.desk.halted {
            return Ok(());
        }
        if matches!(m.kind, Kind::Abort | Kind::Force) {
            if m.serial == self.desk.serial && self.desk.stage == Stage::Ending {
                let s = self.desk.session.as_mut().ok_or(())?;
                let b = s.broker.as_mut().ok_or(())?;
                // One left over from an earlier vote decides nothing in this one.
                if b.undecided() {
                    b.decide(m.kind == Kind::Force)?;
                    if b.committing() {
                        // Decided in time: the vote can no longer expire.
                        self.desk.power_until = WAIT_FOREVER;
                    }
                    if b.committing() || s.locked {
                        self.desk.until = deadline_after(3 * SECOND)
                    }
                }
            }
            return Ok(());
        }
        let crossing = self.desk.session.as_ref().and_then(|s| {
            let undecided = s.broker.as_ref().is_some_and(|b| b.undecided());
            self.desk.stage.crossing(Some(s.locked), m.kind, undecided)
        });
        if m.kind == Kind::Cancel {
            if m.serial < self.desk.serial {
                return Ok(());
            }
            if crossing.is_some() {
                self.desk.serial = m.serial;
                return Ok(());
            }
            if m.serial == self.desk.serial {
                if matches!(self.desk.stage, Stage::Open | Stage::Unlocking)
                    || self.desk.session.as_ref().is_some_and(|s| !s.locked)
                {
                    self.terminate_desktop();
                } else {
                    self.desk.stage = if self.desk.session.is_some() {
                        Stage::Locked
                    } else {
                        Stage::Idle
                    };
                    self.desk.until = WAIT_FOREVER;
                }
            }
            self.desk.serial = m.serial;
            return Ok(());
        }
        if m.serial <= self.desk.serial {
            return Err(());
        }
        self.desk.serial = m.serial;
        if let Some(crossing) = crossing {
            // `dispd` drops what carries an older serial than its own: say it again.
            let (answer, undecided) = match crossing {
                Crossing::Restate { undecided } => (Kind::Shutdown, undecided),
                _ => (Kind::Refused, crossing == Crossing::Remind),
            };
            self.notify_desktop(answer);
            if undecided {
                self.notify_desktop(Kind::Waiting);
            }
            return Ok(());
        }
        match (self.desk.stage, m.kind) {
            (Stage::Idle | Stage::Locked, Kind::Verify) => {
                if self.desk.tx.is_some()
                    || clock_get() < self.desk.backoff
                    || self
                        .desk
                        .session
                        .as_ref()
                        .is_some_and(|s| s.account.name != m.name)
                {
                    self.refused_desktop();
                    return Ok(());
                }
                let mut b = Zeroizing::new(vec![0; 4096]);
                let v = Verify {
                    name: m.name,
                    password: m.secret,
                };
                let tx = v
                    .encode(&mut b)
                    .ok()
                    .and_then(|n| self.verify(&mut b[..n]).ok());
                if let Some(tx) = tx {
                    self.desk.tx = Some(tx);
                    self.desk.stage = Stage::Checking;
                    self.desk.until = deadline_after(15 * SECOND);
                    self.checks.insert(
                        tx,
                        Check {
                            id: 0,
                            check: m.serial,
                            name: Zeroizing::new(m.name.to_owned()),
                        },
                    );
                } else {
                    self.refused_desktop();
                }
            }
            (Stage::Open, Kind::Link) => {
                let s = self.desk.session.as_ref().filter(|s| !s.locked).ok_or(())?;
                let n = m.name.as_bytes()[0] - b'0';
                let approval = if n == 0 {
                    None
                } else {
                    let Some(pair) = self
                        .consoles
                        .values()
                        .find(|c| c.n == n && c.ticket == m.ticket)
                        .and_then(|c| c.session.as_ref())
                        .and_then(|c| c.desktop_link(&s.account))
                    else {
                        self.notify_desktop(Kind::Refused);
                        return Ok(());
                    };
                    Some(pair)
                };
                s.broker.as_ref().ok_or(())?.link(m.serial, approval)?;
                self.desk.stage = Stage::Linking;
                self.desk.until = deadline_after(3 * SECOND);
            }
            (Stage::Open, Kind::Lock) => {
                if let Some(s) = self.desk.session.as_ref()
                    && let Ok(u) = sumi_rt::job_usage(s.job)
                {
                    self.say(format_args!(
                        "desktop session {} at lock uses {} frames and {} kernel bytes",
                        s.number, u.frames, u.kernel_bytes
                    ));
                }
                self.desk.session.as_mut().ok_or(())?.locked = true;
                self.desk.stage = Stage::Locking;
                self.desk.until = deadline_after(3 * SECOND);
                self.desk
                    .session
                    .as_ref()
                    .and_then(|s| s.broker.as_ref())
                    .ok_or(())?
                    .send(m)
                    .map_err(|_| ())?;
            }
            (Stage::Open, Kind::Logout) => {
                self.desk
                    .session
                    .as_mut()
                    .and_then(|s| s.broker.as_mut())
                    .ok_or(())?
                    .begin(false)?;
                self.desk.stage = Stage::Ending;
                self.desk.until = deadline_after(2 * SECOND);
            }
            _ => return Err(()),
        }
        Ok(())
    }
    pub(crate) fn desktop_verified(&mut self, check: Check, verdict: Verdict) {
        self.desk.tx = None;
        if check.check != self.desk.serial || self.desk.stage != Stage::Checking {
            return;
        }
        let Verdict::Accepted { account, .. } = verdict else {
            return self.refused_desktop();
        };
        if account.name != *check.name {
            return self.refused_desktop();
        }
        if let Some(s) = &self.desk.session {
            if !s.locked || s.account != account {
                return self.refused_desktop();
            }
            return self.check_desktop();
        }
        let Some(number) = self.sessions.checked_add(1) else {
            return self.refused_desktop();
        };
        let Some(profile) = self.desk.profile else {
            return self.refused_desktop();
        };
        let Ok(job) = job_create(self.job, &profile.limits(), JOB_NEW_APP) else {
            return self.refused_desktop();
        };
        let mut s = Session {
            job,
            ticket: [0; 16],
            number,
            account,
            app: None,
            probe: None,
            locked: false,
            broker: None,
        };
        let Ok(probe) = self.spawn_probe(job, &s.account) else {
            return self.refused_desktop();
        };
        s.probe = Some(probe);
        if wait_async(probe, SIG_READABLE | SIG_PEER_CLOSED, self.port, PROBE).is_err() {
            return self.refused_desktop();
        }
        self.sessions = number;
        self.desk.stage = Stage::Probe;
        self.desk.session = Some(s);
    }
    pub(super) fn desktop_probe(&mut self) {
        let Some(s) = &mut self.desk.session else {
            return;
        };
        let Some(h) = s.probe else { return };
        let mut info = MsgInfo::default();
        let mut b = [0];
        match channel_read(h, &mut b, &mut [], &mut info) {
            Err(Error::ShouldWait) => return,
            Ok(())
                if info.bytes == 1
                    && b == [1]
                    && info.handles == 0
                    && info.stamp.uid == s.account.uid
                    && info.stamp.app != 0 =>
            {
                s.probe = None;
                close(&[h]);
                s.app = Some(info.stamp.app);
                self.check_desktop();
            }
            _ => self.terminate_desktop(),
        }
    }
    fn check_desktop(&mut self) {
        let Some(s) = &self.desk.session else { return };
        let (number, uid) = (s.number, s.account.uid);
        self.desk.stage = Stage::Recheck;
        if !self.recheck(0, number, uid) {
            self.terminate_desktop()
        }
    }
    pub(super) fn desktop_rechecked(&mut self, number: u32, reply: &[u8]) {
        let Some(s) = &mut self.desk.session else {
            return;
        };
        if s.number != number {
            return;
        }
        if status_of(reply) != OK
            || !UserReply::decode(reply)
                .is_ok_and(|r| r.user.uid == s.account.uid && r.user.name == s.account.name)
        {
            return self.terminate_desktop();
        }
        if self.desk.stage != Stage::Recheck {
            return;
        }
        if sumi_rt::random_get(&mut s.ticket).is_err() || s.ticket == [0; 16] {
            return self.terminate_desktop();
        }
        if let Some(b) = &s.broker {
            let mut m = Message::signal(Kind::Resume, self.desk.serial);
            m.name = &s.account.name;
            self.desk.stage = Stage::Unlocking;
            self.desk.until = deadline_after(3 * SECOND);
            if b.send(m).is_err() {
                self.terminate_desktop();
            }
        } else if let Err(why) = self.request_view() {
            self.say(format_args!("cannot start desktop broker {why}"));
            self.terminate_desktop();
        }
    }
}
