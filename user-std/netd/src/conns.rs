//! Who may do what, by the connection a request arrives on (phase 11 spec §5.4; invariants
//! NET4 and NET5): never by the stamp's uid. The program keeps one [`Access`] per connection
//! ([`Conns`]) and hands every request to [`Conns::request`]; only what needs the server
//! (serving a new grant's channel, and asking `handle_info` its server end's id) or the files
//! (writing `/etc/net.conf` on `Save`) is left to it.
//!
//! - **A plain connection** (`/svc/net`): `Socket` (for the sender's app), `GetStatus`,
//!   `Sockets` listing that app's own sockets, and `Grants` listing that app's own live listen
//!   grants (each protocol and port once, at most `MAX_GRANTS`; plan decision 13).
//! - **The admin connection** (`/admin/net`, an open of `""` on the node): `Grant`,
//!   `Configure` and `Renew` for any interface, `Save`, `Sockets` listing every app's,
//!   `GetStatus`.
//! - **A listen grant** (made by `Grant { Listen { proto, port }, app }`): a channel `netd`
//!   serves and counts, but that is shown, not spoken on. Its holder passes the client end in
//!   a `Bind` on a socket of the grant's app (made on a plain connection); the table recognises
//!   it by the end's `handle_info` peer, which is the id of the server end recorded here as the
//!   grant is served ([`Conns::grant_served`], the table's
//!   [`crate::access::ListenGrants`]), lets the socket bind that protocol and port on 0.0.0.0
//!   or an interface's address ([`crate::access::may_bind`]) and hands the end back
//!   ([`crate::sockets`]). The grant is not used up: its holder may bind again with it (a
//!   server restarting its listener) until it closes it, and a socket bound with it lives as
//!   long as itself, the grant closed or not. On the grant channel itself only `GetStatus` is
//!   taken: `Socket` is `ACCESS_DENIED`.
//! - **A configure grant** (`Grant { Configure { iface }, app }`): `Configure` and `Renew`
//!   for that interface (another is `ACCESS_DENIED`, plan decision 14), `Save` (which writes
//!   every interface: one approval covers a change and its save, owner's answer), and
//!   `GetStatus`.
//!
//! A `Configure`, `Save` or `Renew` this allows is carried out by [`crate::configure`] (the
//! program writes the file for `Save`): on `lo` a change is `INVALID`, and on a name that is
//! no interface `netd` has (`net1` today, even through a grant made for it) `NOT_FOUND`.
//!
//! Anything an access does not allow among `Socket`, `Grant`, `Configure`, `Save`, `Renew`,
//! `Sockets` and `Grants` is `ACCESS_DENIED`; any other request `UNSUPPORTED`. Only a request is answered
//! ([`crate::serve::is_request`]), on every connection, grants included, and every handle a
//! request carries is closed unless a socket keeps it.
//!
//! (Until the owner's 2026-12-20 ruling added `handle_info`, a listen grant was a connection
//! that took `Socket`, since `netd` could not tell which channel a passed handle named; the
//! grant now travels in `Bind`.)
//!
//! **Grants are counted for the app that will hold them** (the one `Grant` names): at most
//! [`GRANTS_PER_APP`] each, `BUSY` past that; one goes when its connection closes. A listen
//! grant for port 0 is `INVALID`, and so is a configure grant for a name that is not `net`
//! followed by one or more decimal digits, at most 15 bytes ([`iface_name`]; `lo` included).
//! The name is not checked against the interfaces `netd` has: a configure grant for `net1` is
//! made, and a `Configure` on it is `NOT_FOUND`.

use std::collections::BTreeMap;

use sumi_abi::{Error, Handle};
use sumi_proto::header::{HEADER_LEN, Header, set_txid};
use sumi_proto::net::{
    self, Action, CONFIGURE, Configure, GRANT, GRANTS, Grant, GrantList, MAX_GRANTS, MAX_SOCKETS,
    RENEW, Renew, SAVE, SOCKET, SOCKETS, STATUS, Save, Socket, SocketList,
};
use sumi_proto::{BAD_MESSAGE, BUSY, NOT_FOUND, Status, UNSUPPORTED, from_error};

use crate::access::ListenGrant;
use crate::conf::iface_name;
use crate::configure::Settings;
use crate::iface::Stack;
use crate::serve::{get_status, is_request, status_reply};
use crate::sockets::Table;
use crate::sys::Sys;

/// The most grants counted for one app at once (module docs). A service has one per
/// configured port and a person's tools one each for what they asked `privd`; sixteen leaves
/// room for both and bounds what `netd` keeps per app.
pub const GRANTS_PER_APP: usize = 16;

/// What a connection may do (module docs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Access {
    /// `/svc/net`.
    Plain,
    /// The node `admin`, from the supervisor's `NODE` open: only opens come on it.
    AdminNode,
    /// `/admin/net`.
    Admin,
    /// A listen grant held by `app`, served on the end whose id is `end` (`handle_info`; 0
    /// until it is served, [`Conns::grant_served`]).
    Listen {
        app: u64,
        grant: ListenGrant,
        end: u64,
    },
    /// A configure grant for `iface` held by `app`.
    Configure { app: u64, iface: String },
}

impl Access {
    /// The app a grant counts for; `None` for a connection that is no grant.
    fn grant_app(&self) -> Option<u64> {
        match self {
            Access::Listen { app, .. } | Access::Configure { app, .. } => Some(*app),
            _ => None,
        }
    }
}

/// What the program does with a request ([`Conns::request`]).
#[derive(Debug, PartialEq, Eq)]
pub enum Answer {
    /// Nothing: it was no request.
    None,
    /// This reply, with no handles.
    Reply(Vec<u8>),
    /// A grant, already counted for `app`: the program makes a channel, learns its server
    /// end's id (`handle_info`), serves that end for `app` with `access` (`Server::adopt`, then
    /// [`Conns::grant_served`]) and answers `header` `OK` with the client end; if it cannot,
    /// [`Conns::grant_failed`] and the error.
    Grant {
        header: Header,
        app: u64,
        access: Access,
    },
    /// A `Configure` the connection may send: the program carries it out
    /// ([`crate::configure::configure`]) and answers `header`.
    Configure {
        header: Header,
        configure: Configure,
    },
    /// A `Save` the connection may send: the program writes the file
    /// ([`crate::configure::save`]) and answers `header`.
    Save { header: Header },
    /// A `Renew` of `iface` the connection may send: the program carries it out
    /// ([`crate::configure::renew`]) and answers `header`.
    Renew { header: Header, iface: String },
}

/// Every connection's [`Access`], and the grants counted per app.
#[derive(Debug, Default)]
pub struct Conns {
    access: BTreeMap<u64, Access>,
    grants: BTreeMap<u64, usize>,
}

fn denied() -> Status {
    from_error(Error::AccessDenied)
}

fn close_all(sys: &mut impl Sys, handles: &[Handle]) {
    for &h in handles {
        sys.close(h);
    }
}

impl Conns {
    pub fn new() -> Conns {
        Conns::default()
    }

    /// The access of a connection an open asks for: `from` the connection it came on (`None`
    /// for `outgoing`), with its `path`, whether it is a `NODE` open, and whether it came on
    /// someone's behalf. `/admin/net` is an open of `""` without `NODE` on the node (a `NODE`
    /// open of it is refused, as `devd` refuses one); nothing opens on a grant.
    pub fn open_access(
        &self,
        from: Option<u64>,
        path: &str,
        node: bool,
        on_behalf: bool,
    ) -> Result<Access, Status> {
        match (from, path, node) {
            (None, "", false) => Ok(Access::Plain),
            // Only its supervisor sends a `NODE` open on `outgoing`, and on its own behalf.
            (None, net::ADMIN_NODE, true) if !on_behalf => Ok(Access::AdminNode),
            (None, _, _) => Err(NOT_FOUND),
            (Some(from), path, node) => match self.access.get(&from) {
                Some(Access::AdminNode) if path.is_empty() && !node => Ok(Access::Admin),
                Some(Access::AdminNode) => Err(NOT_FOUND),
                _ => Err(UNSUPPORTED),
            },
        }
    }

    /// The connection `conn` was accepted with `access`.
    pub fn opened(&mut self, conn: u64, access: Access) {
        self.access.insert(conn, access);
    }

    /// The access of `conn`, if it is a connection.
    pub fn access(&self, conn: u64) -> Option<&Access> {
        self.access.get(&conn)
    }

    /// The connection `conn` closed: a grant's count goes, and a listen grant is no longer
    /// one the table recognises in a `Bind`.
    pub fn closed(&mut self, conn: u64, table: &mut Table) {
        let Some(access) = self.access.remove(&conn) else {
            return;
        };
        if let Access::Listen { end, .. } = access {
            table.listen_grants_mut().gone(end);
        }
        if let Some(app) = access.grant_app() {
            self.release(app);
        }
    }

    /// The grant [`Answer::Grant`] asked for is served as `conn`, on the server end whose id
    /// is `end` (`handle_info`): a listen grant is recorded with the table, so that a `Bind`
    /// showing its client end (whose peer is `end`) is recognised.
    pub fn grant_served(&mut self, conn: u64, mut access: Access, end: u64, table: &mut Table) {
        if let Access::Listen {
            app,
            grant,
            end: served,
        } = &mut access
        {
            *served = end;
            table.listen_grants_mut().served(end, *app, *grant);
        }
        self.access.insert(conn, access);
    }

    /// The grant [`Answer::Grant`] asked for `app` could not be served: its count goes.
    pub fn grant_failed(&mut self, app: u64) {
        self.release(app);
    }

    /// How many grants are counted for `app`.
    pub fn grants(&self, app: u64) -> usize {
        self.grants.get(&app).copied().unwrap_or(0)
    }

    fn release(&mut self, app: u64) {
        if let Some(n) = self.grants.get_mut(&app) {
            *n -= 1;
            if *n == 0 {
                self.grants.remove(&app);
            }
        }
    }

    /// The request `msg` on the connection `conn`, sent by `stamp_app` (the kernel's stamp)
    /// with `handles` (module docs). `settings` is what `Status` compares with the file.
    #[allow(clippy::too_many_arguments)]
    pub fn request(
        &mut self,
        conn: u64,
        msg: &[u8],
        stamp_app: u64,
        handles: &[Handle],
        stack: &Stack,
        settings: &Settings,
        table: &mut Table,
        sys: &mut impl Sys,
        now: u64,
    ) -> Answer {
        let header = match Header::decode(msg) {
            Ok(h) if is_request(&h) => h,
            _ => {
                close_all(sys, handles);
                return Answer::None;
            }
        };
        let Some(access) = self.access.get(&conn).cloned() else {
            close_all(sys, handles);
            return Answer::Reply(status_reply(&header, UNSUPPORTED));
        };
        if header.ordinal == SOCKET {
            let status = match &access {
                Access::Plain => socket(msg, stamp_app, handles, table, sys),
                _ => {
                    close_all(sys, handles);
                    denied()
                }
            };
            return Answer::Reply(status_reply(&header, status));
        }
        // Nothing else keeps a handle a client sends.
        close_all(sys, handles);
        let status = match (header.ordinal, &access) {
            (_, Access::AdminNode) => UNSUPPORTED,
            (STATUS, _) => return Answer::Reply(get_status(stack, settings, &header, msg, now)),
            (SOCKETS, Access::Plain) => {
                return Answer::Reply(rows(&header, msg, table, Some(stamp_app)));
            }
            (GRANTS, Access::Plain) => {
                return Answer::Reply(grant_rows(&header, msg, table, stamp_app));
            }
            (SOCKETS, Access::Admin) => return Answer::Reply(rows(&header, msg, table, None)),
            (GRANT, Access::Admin) => match self.grant(&header, msg) {
                Ok(answer) => return answer,
                Err(status) => status,
            },
            (CONFIGURE, Access::Admin | Access::Configure { .. }) => match Configure::decode(msg) {
                Ok(c) => match &access {
                    Access::Configure { iface, .. } if *iface != c.iface => denied(),
                    _ => {
                        return Answer::Configure {
                            header,
                            configure: c,
                        };
                    }
                },
                Err(status) => status,
            },
            (SAVE, Access::Admin | Access::Configure { .. }) => match Save::decode(msg) {
                Ok(_) => return Answer::Save { header },
                Err(status) => status,
            },
            (RENEW, Access::Admin | Access::Configure { .. }) => match Renew::decode(msg) {
                Ok(r) => match &access {
                    Access::Configure { iface, .. } if *iface != r.iface => denied(),
                    _ => {
                        return Answer::Renew {
                            header,
                            iface: r.iface,
                        };
                    }
                },
                Err(status) => status,
            },
            (SOCKETS | GRANT | CONFIGURE | SAVE | RENEW | GRANTS, _) => denied(),
            _ => UNSUPPORTED,
        };
        Answer::Reply(status_reply(&header, status))
    }

    /// `Grant` on the admin connection: checked and counted (module docs).
    fn grant(&mut self, header: &Header, msg: &[u8]) -> Result<Answer, Status> {
        let g = Grant::decode(msg)?;
        let access = match g.action {
            Action::Listen { port: 0, .. } => return Err(from_error(Error::Invalid)),
            Action::Listen { proto, port } => Access::Listen {
                app: g.app,
                grant: ListenGrant { proto, port },
                end: 0,
            },
            Action::Configure { iface } if iface_name(&iface) => {
                Access::Configure { app: g.app, iface }
            }
            Action::Configure { .. } => return Err(from_error(Error::Invalid)),
        };
        if self.grants(g.app) >= GRANTS_PER_APP {
            return Err(BUSY);
        }
        *self.grants.entry(g.app).or_default() += 1;
        Ok(Answer::Grant {
            header: *header,
            app: g.app,
            access,
        })
    }
}

/// `Socket` for `app` on a plain connection: its one handle becomes the socket's control
/// channel if the table takes it, and is closed otherwise.
fn socket(
    msg: &[u8],
    app: u64,
    handles: &[Handle],
    table: &mut Table,
    sys: &mut impl Sys,
) -> Status {
    let (Ok(m), [control]) = (Socket::decode(msg), handles) else {
        close_all(sys, handles);
        return BAD_MESSAGE;
    };
    match table.open(sys, app, m.kind, *control) {
        Ok(()) => sumi_proto::OK,
        Err(status) => {
            close_all(sys, handles);
            status
        }
    }
}

/// The `SocketList` reply to the `Sockets` request `msg`: `app`'s sockets, or every app's.
fn rows(header: &Header, msg: &[u8], table: &Table, app: Option<u64>) -> Vec<u8> {
    if net::Sockets::decode(msg).is_err() {
        return status_reply(header, BAD_MESSAGE);
    }
    let list = SocketList {
        sockets: table.rows(app),
    };
    // A row is at most 26 bytes.
    let mut bytes = vec![0u8; HEADER_LEN + 2 + MAX_SOCKETS * 26];
    match list.encode(&mut bytes) {
        Ok(n) => {
            bytes.truncate(n);
            let _ = set_txid(&mut bytes, header.txid);
            bytes
        }
        Err(s) => status_reply(header, s),
    }
}

/// The `GrantList` reply to the `Grants` request `msg`: `app`'s own live listen grants.
fn grant_rows(header: &Header, msg: &[u8], table: &Table, app: u64) -> Vec<u8> {
    if net::Grants::decode(msg).is_err() {
        return status_reply(header, BAD_MESSAGE);
    }
    let list = GrantList {
        grants: table.listen_grants().of_app(app),
    };
    // A row is 3 bytes.
    let mut bytes = vec![0u8; HEADER_LEN + 2 + MAX_GRANTS * 3];
    match list.encode(&mut bytes) {
        Ok(n) => {
            bytes.truncate(n);
            let _ = set_txid(&mut bytes, header.txid);
            bytes
        }
        Err(s) => status_reply(header, s),
    }
}
