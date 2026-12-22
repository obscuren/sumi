//! Talking to `privd` and `netd`.

use std::thread::sleep;
use std::time::{Duration, Instant};

use sumi_abi::{SIG_PEER_CLOSED, SIG_READABLE};
use sumi_net::{ConfigureGrant, GrantList, Kernel, Net, SocketList, StatusReply, Sys};
use sumi_proto::privilege::{NET_CONFIGURE, NET_SOCKETS};
use sumi_rt::supervise::{KEEP_WAIT_NS, StatusName};
use sumi_rt::{Error, Handle, deadline_after, handle_close, ns, privilege};

use super::change::{Awaited, NetOps};
use super::parse::Change;
use super::refusal::{grant_refusal, no_answer, refusal};
use crate::sockets::{self, CALL_NS};

const SECOND: u64 = 1_000_000_000;
/// How long a grant may take: the person answers the admin box meanwhile.
const GRANT_NS: u64 = 300 * SECOND;
/// How long a `netd` that starts again may take until its status shows the change: with no
/// network card `init` waits `KEEP_WAIT_NS` (5 s) for `/dev/net0` before it starts `netd`
/// without it. The backoff before that is 100 ms the first time, but grows to 5 s for a `netd`
/// that keeps ending; the wait is then over first, and the tool says that it has no answer yet.
const RESTART: Duration = Duration::from_nanos(KEEP_WAIT_NS + 3 * SECOND);
/// How long a link may take. Short: a cable that is out stays out, and a driver that starts again
/// is back sooner.
const LINK: Duration = Duration::from_secs(3);
/// How long an address from DHCP may take. Short: a network without a DHCP server never
/// gives one, and the change is made either way.
const LEASE: Duration = Duration::from_secs(3);
/// How long to wait between two looks.
const PAUSE: Duration = Duration::from_millis(200);

/// `privd` and `netd`, through the program's view.
pub struct Client {
    view: Handle,
    /// The grant [`NetOps::grant`] got.
    grant: Option<ConfigureGrant<Sys>>,
    /// When [`NetOps::look_again`] gives up on each [`Awaited`], from its first call for it.
    restart_until: Option<Instant>,
    link_until: Option<Instant>,
    lease_until: Option<Instant>,
}

impl Client {
    /// # Errors
    ///
    /// The program has no namespace.
    pub fn new() -> Result<Client, String> {
        Ok(Client {
            view: ns::root().ok_or("no namespace")?,
            grant: None,
            restart_until: None,
            link_until: None,
            lease_until: None,
        })
    }

    /// A new connection to `/svc/net`: one made before `netd` started again is dead.
    fn netd(&self) -> Result<Net<Sys>, String> {
        sockets::net(self.view)
    }

    /// The sockets of this program's app.
    ///
    /// # Errors
    ///
    /// Why they could not be listed, for the person.
    pub fn sockets(&self) -> Result<SocketList, String> {
        self.netd()?
            .sockets(deadline_after(CALL_NS))
            .map_err(|e| no_answer(&e))
    }

    /// The listen grants of this program's app.
    ///
    /// # Errors
    ///
    /// Why they could not be listed, for the person.
    pub fn grants(&self) -> Result<GrantList, String> {
        self.netd()?
            .grants(deadline_after(CALL_NS))
            .map_err(|e| no_answer(&e))
    }

    /// Every app's sockets: the snapshot `privd` answers `net.sockets` with.
    ///
    /// # Errors
    ///
    /// Why there is none, for the person: refused, cancelled, or it could not be read.
    pub fn every_socket(&self) -> Result<SocketList, String> {
        let what = "list every program's network connections";
        let snapshot = self.ask_privd(NET_SOCKETS, "", what)?;
        let list = read_snapshot(snapshot);
        let _ = handle_close(snapshot);
        list
    }

    /// The grant of `action` on `target`; `what` is the action as the admin box words it.
    fn ask_privd(&self, action: &str, target: &str, what: &str) -> Result<Handle, String> {
        privilege::request(self.view, action, target, deadline_after(GRANT_NS)).map_err(|status| {
            grant_refusal(status, what).unwrap_or_else(|| format!("privd: {}", StatusName(status)))
        })
    }
}

/// The one `SocketList` on `snapshot`. `privd` wrote it before it answered and keeps its end
/// open until ours closes, so nothing after it is waited for.
fn read_snapshot(snapshot: Handle) -> Result<SocketList, String> {
    let deadline = deadline_after(CALL_NS);
    loop {
        match Sys.channel_read(snapshot) {
            Ok(message) => {
                for h in message.handles {
                    Sys.close(h);
                }
                return SocketList::decode(&message.bytes)
                    .map_err(|s| format!("privd: {}", StatusName(s)));
            }
            Err(Error::ShouldWait) => {
                Sys.wait_one(snapshot, SIG_READABLE | SIG_PEER_CLOSED, deadline)
                    .map_err(|e| format!("privd: {e:?}"))?;
            }
            Err(Error::PeerClosed) => return Err("privd: the list never came".into()),
            Err(e) => return Err(format!("privd: {e:?}")),
        }
    }
}

impl NetOps for Client {
    fn status(&mut self) -> Result<StatusReply, String> {
        self.netd()?
            .status(deadline_after(CALL_NS))
            .map_err(|e| no_answer(&e))
    }

    fn grant(&mut self, iface: &str) -> Result<(), String> {
        let what = format!("change the network settings of {iface}");
        let grant = self.ask_privd(NET_CONFIGURE, iface, &what)?;
        self.grant = Some(ConfigureGrant::from_handle(Sys, grant));
        Ok(())
    }

    fn send(&mut self, change: &Change) -> Result<(), String> {
        let grant = self.grant.as_ref().ok_or("no grant to send it on")?;
        let deadline = deadline_after(CALL_NS);
        match change {
            Change::Configure { iface, setting } => {
                grant.configure(iface, setting.clone(), deadline)
            }
            Change::Renew { iface } => grant.renew(iface, deadline),
            Change::Save => grant.save(deadline),
        }
        .map_err(|e| refusal(change, &e))
    }

    fn look_again(&mut self, awaited: Awaited) -> bool {
        let (until, wait) = match awaited {
            Awaited::Restart => (&mut self.restart_until, RESTART),
            Awaited::Link => (&mut self.link_until, LINK),
            Awaited::Lease => (&mut self.lease_until, LEASE),
        };
        let until = *until.get_or_insert_with(|| Instant::now() + wait);
        if Instant::now() >= until {
            return false;
        }
        sleep(PAUSE);
        true
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = handle_close(self.view);
    }
}
