//! The wire: the requests on each connection ([`Kurafsd`], the `sumi_rt::serve::Handler`).
//! What a connection reaches and as whom ([`Conn`]), and the opens that make one, are
//! `open.rs`'s (host-compiled, item 7). See the crate docs for the rules. Without a served pool
//! the handler is [`NoPool`] (R96; 6J-4a): the storage report on a storage connection, and
//! `IO` elsewhere except for the blank installer in rescue. In rescue mode with a pool it is [`Rescue`]
//! (6J-4b): the read-only view of `rescue.rs`.

use std::collections::BTreeMap;

use sumi_abi::VMO_SLICE_RIGHTS;
use sumi_kurafs_serve::health::Woken;
use sumi_kurafs_serve::{Ask, Fs, Node, STORAGE_PREFIX, SkelEntry};
use sumi_proto::dir::{self, Entry, Mkdir, ReadDir, ReadDirReply, Rename, SetMode, Unlink};
use sumi_proto::file::{
    self, GetSlice, GetSliceReply, GetSnapshot, GetSnapshotReply, READ_MAX, Read, ReadReply,
    SET_TIMES_NOW, SetSize, SetTimes, Stat, StatReply, Sync, Write, WriteReply,
};
use sumi_proto::header::{HEADER_LEN, Header, set_txid};
use sumi_proto::homes::{InstallState, MAKE_HOME, MakeHome, RECONCILE, REMOVE_HOME, RemoveHome};
use sumi_proto::kura;
use sumi_proto::storage::{
    OPEN_DESKTOP, OPEN_LIMITED, OPEN_STORAGE, OpenDesktop, OpenLimited, OpenStorage, REPORT_LEN,
    STARTUP_STATE, StorageReport,
};
use sumi_proto::{BAD_MESSAGE, NO_SPACE, OK, Status, UNSUPPORTED, from_error, kind};
use sumi_ramfs::{PAGE, Who, heap_room, needs_heap_room};
use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Error, Handle, MsgInfo, debug_format, freeze_image, handle_close, vmo_create_charged,
};

use crate::mount::{PoolDisk, now};
use crate::open::{At, Conn, OpenArgs, storage_node};
use crate::report::{Answer, Unmounted, mounted, startup_state};
use crate::versions::{VersionStore, fill};
pub mod recover;

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// The service's state between requests.
pub struct Kurafsd {
    pub log: Handle,
    pub recovery_task: Option<recover::Task>,
    pub fs: Fs<PoolDisk>,
    /// The skeleton a new home gets, read once at start: what `REMOVE_HOME` compares with.
    pub skel: Vec<SkelEntry>,
    /// A newly provisioned home needs its first scheduling pass after publication.
    pub home_created: bool,
    pub conns: BTreeMap<u64, Conn>,
    /// The code authority (snapshots); none: `GET_SNAPSHOT` and `GET_SLICE` are `UNSUPPORTED`.
    pub code: Option<Handle>,
    /// The shared frozen versions (`versions.rs`); none (no code authority, or no quota at
    /// start): every snapshot is the asker's copy and `GET_SLICE` is `UNSUPPORTED`.
    pub versions: Option<VersionStore>,
    /// The `SYNC`s waiting for the commit after the drain, and their headers.
    pub waiting: BTreeMap<u64, (Header, dir::watch::Request)>,
    /// The parked `ALERT` waits, at most one per connection (`alert.rs`, K-I4): answered by
    /// the loop's tick or its stop, dropped when their connection closes.
    pub alert_waiting: crate::alert::Parked,
    /// `Alerts::changes` when the parked waits were last asked (`alert::tick`).
    pub alert_seen: u64,
    /// Who gets Damage alerts: `privd`'s `kura.maintenance` rule, read at start (`admins.rs`).
    pub admins: crate::admins::Admins,
    pub syncs: Vec<(u64, Header)>,
    pub copies: crate::cloning::Copies,
    pub stages: BTreeMap<u64, (u64, dir::publish::Assembly)>,
    /// The storage ends an `OPEN_STORAGE` opened, waiting for the server to adopt them
    /// ([`Kurafsd::adopt_storage`], right after the request's packet).
    pub adopting: Vec<Adopting>,
    /// Validated wall time for the evidence reads leave: a verification they complete is
    /// dated with it, or marked as under an invalid clock (6I-4).
    pub wall: crate::maintenance::wall::Wall,
    /// The one `kura check` session, kept outside `fs`: a scan is not `Send` (6I-5, review
    /// D1). The loop's timer expires it, releasing its pin, once its client stops polling.
    pub checks: sumi_kurafs_serve::Checks,
    /// Health events, integrity checkpoints, owed acknowledgements and the in-memory
    /// read-only warning (6I-8): driven by the loop, read by `NOTICE`. It owns the run's pool
    /// alerts (K-I4), read by `ALERT`.
    pub health: sumi_kurafs_serve::health::Health,
    /// Shared with maintenance. Hold time starts inside the drain, as soon
    /// as an approval can defer a NOTICE acknowledgement (K-I2, K-I3).
    pub hold_budget: crate::maintenance::waiting::Waiting,
}

/// A storage end to serve (Task 11): the storage connection `conn` and the request's
/// `header` it answers, the end, the service's name and its volume's root.
pub struct Adopting {
    conn: u64,
    header: Header,
    end: Handle,
    name: String,
    node: Node,
}

/// A whole reply with the request's `txid`: `len` bytes at most, written by `encode`; a status
/// reply if it does not encode.
fn reply_with(
    header: &Header,
    len: usize,
    encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
) -> Reply {
    let mut bytes = vec![0u8; len];
    match encode(&mut bytes) {
        Ok(n) => {
            bytes.truncate(n);
            let _ = set_txid(&mut bytes, header.txid);
            Reply {
                bytes,
                handles: Vec::new(),
            }
        }
        Err(status) => Reply::status(header, status),
    }
}

fn status(header: &Header, result: Result<(), Status>) -> Reply {
    Reply::status(header, result.err().unwrap_or(OK))
}

fn denied() -> Status {
    from_error(Error::AccessDenied)
}

impl Kurafsd {
    fn approvals_changed(&mut self) {
        let mono = sumi_rt::clock_get();
        let permits = self.conns.values().filter_map(|c| c.permit.as_deref());
        self.hold_budget
            .set(crate::maintenance::hold(permits, mono), mono);
    }

    /// One waiter per stream. send_reply closes stalled connections.
    pub fn wake_watches(&mut self, server: &mut Server) {
        let ready = self
            .waiting
            .keys()
            .copied()
            .filter(|&key| self.fs.watch_ready(key))
            .collect::<Vec<_>>();
        for key in ready {
            let Some((header, q)) = self.waiting.remove(&key) else {
                continue;
            };
            let Some(c) = self.conns.get(&key) else {
                continue;
            };
            let At::Tree(node) = c.at else { continue };
            let reply = match self.fs.watch(key, node, &c.who, q) {
                Ok(Some(e)) => reply_with(&header, dir::watch::MAX, |b| e.encode(b)),
                Ok(None) => {
                    self.waiting.insert(key, (header, q));
                    continue;
                }
                Err(s) => Reply::status(&header, s),
            };
            server.send_reply(key, reply, self);
        }
    }

    /// Answers the parked `ALERT` waits the source answered (`alert::tick`, `alert::fail`).
    /// send_reply closes stalled connections.
    pub fn send_wakes(&mut self, server: &mut Server, woken: Vec<Woken<Header>>) {
        for w in woken {
            let reply = reply_with(&w.token, kura::alert::MAX, |b| w.wake.encode(b));
            server.send_reply(w.conn, reply, self);
        }
    }

    fn say(&self, args: std::fmt::Arguments) {
        let _ = debug_format(self.log, args);
    }

    fn publish(&mut self, node: Node, who: &Who, header: &Header, msg: &[u8]) -> Reply {
        let t = now();
        status(
            header,
            dir::publish::Publish::decode(msg).and_then(|q| {
                let mut nonce = [0u8; 16];
                sumi_rt::random_get(&mut nonce).map_err(from_error)?;
                let stage = format!(".publish-{:032x}", u128::from_le_bytes(nonce));
                self.fs
                    .with_room(t, |fs| fs.publish(node, q, &stage, who, t))?;
                self.fs.sync(t)
            }),
        )
    }
    // Each directory stream is private. Keep at most two incomplete
    // transfers for at most five seconds between chunks, reclaimed on
    // disconnect, protocol error, or when admitting the next chunk.
    fn stage(&mut self, conn: u64, node: Node, who: &Who, header: &Header, msg: &[u8]) -> Reply {
        use dir::publish::Part;
        let now = sumi_rt::clock_get();
        self.stages.retain(|_, (until, _)| *until > now);
        let mut a = self.stages.remove(&conn).map(|p| p.1).unwrap_or_default();
        if self.stages.len() >= 2 {
            return Reply::status(header, sumi_proto::BUSY);
        }
        let result = Part::decode(msg).and_then(|part| a.push(part));
        match result {
            Err(e) => Reply::status(header, e),
            Ok(None) => {
                self.stages
                    .insert(conn, (now.saturating_add(5_000_000_000), a));
                Reply::status(header, OK)
            }
            Ok(Some(bytes)) => self.publish(node, who, header, &bytes),
        }
    }

    /// A directory connection's request; every change goes through `with_room`.
    fn dir_request(&mut self, node: Node, who: &Who, header: &Header, msg: &[u8]) -> Reply {
        let t = now();
        let fs = &mut self.fs;
        match header.ordinal {
            dir::READ_DIR => match ReadDir::decode(msg) {
                Ok(r) => match fs.read_dir(node, who, r.cursor, dir::READ_DIR_MAX) {
                    Ok((names, next_cursor)) => {
                        let reply = ReadDirReply {
                            next_cursor,
                            entries: names
                                .iter()
                                .map(|(name, kind)| Entry {
                                    kind: *kind,
                                    name: name.as_str(),
                                })
                                .collect(),
                        };
                        reply_with(header, HEADER_LEN + 10 + dir::READ_DIR_MAX, |b| {
                            reply.encode(b)
                        })
                    }
                    Err(s) => Reply::status(header, s),
                },
                Err(s) => Reply::status(header, s),
            },
            dir::MKDIR => status(
                header,
                Mkdir::decode(msg).and_then(|m| {
                    fs.with_room(t, |fs| fs.mkdir(node, m.path, m.mode, who, t))
                        .map(drop)
                }),
            ),
            dir::UNLINK => status(
                header,
                Unlink::decode(msg)
                    .and_then(|m| fs.with_room(t, |fs| fs.unlink(node, m.path, who, t))),
            ),
            dir::publish::PUBLISH => self.publish(node, who, header, msg),
            dir::RENAME => status(
                header,
                Rename::decode(msg)
                    .and_then(|m| fs.with_room(t, |fs| fs.rename(node, m.from, m.to, who, t))),
            ),
            dir::SET_MODE => status(
                header,
                SetMode::decode(msg)
                    .and_then(|m| fs.with_room(t, |fs| fs.set_mode(node, m.path, m.mode, who, t))),
            ),
            file::STAT => self.stat(node, header, msg),
            _ => Reply::status(header, UNSUPPORTED),
        }
    }

    /// A homes connection's request (phase 7.6): decided by holding the connection, never by a
    /// uid (N10). Each logs one line.
    fn homes_request(&mut self, header: &Header, msg: &[u8]) -> Reply {
        let t = now();
        let done = match header.ordinal {
            MAKE_HOME => MakeHome::decode(msg).map(|m| {
                let (fs, skel) = (&mut self.fs, &self.skel);
                let made =
                    fs.with_room(t, |fs| fs.make_home(m.name, m.uid, m.gid, skel, m.again, t));
                match made {
                    Ok(()) => {
                        self.home_created = true;
                        self.say(format_args!("made /home/{} for uid {}", m.name, m.uid));
                    }
                    Err(s) => self.say(format_args!(
                        "/home/{} for uid {}: {}",
                        m.name,
                        m.uid,
                        StatusName(s)
                    )),
                }
                made
            }),
            REMOVE_HOME => Err(denied()),
            _ => Err(UNSUPPORTED),
        };
        status(header, done.and_then(|r| r))
    }

    /// A storage connection's request (Task 11): `STARTUP_STATE` (6J-4a: the report, no
    /// handles), `OPEN_STORAGE` with its one handle (closed on any refusal), anything else
    /// `UNSUPPORTED`. Holding the connection is the authority
    /// (N10). The volume `service/NAME` is made only if it is missing, a change through
    /// `with_room`; opening one that is there changes nothing (no commit comes of it). The end
    /// then waits in `adopting` for [`Kurafsd::adopt_storage`], which answers (`None` here).
    fn storage_request(
        &mut self,
        conn: u64,
        header: &Header,
        msg: &[u8],
        handles: &[Handle],
    ) -> Option<Reply> {
        // The storage report (6J-4a): how the start ended, here the served pool's state.
        if header.ordinal == STARTUP_STATE {
            close(handles);
            let report = mounted(self.fs.state());
            return Some(match startup_state(msg, handles.len(), report) {
                Ok(report) => report_reply(header, report),
                Err(s) => Reply::status(header, s),
            });
        }
        if header.ordinal == OPEN_DESKTOP {
            let (request, end) = match (OpenDesktop::decode(msg), handles) {
                (Ok(request), &[end]) => (request, end),
                _ => {
                    close(handles);
                    return Some(Reply::status(header, BAD_MESSAGE));
                }
            };
            return match self.fs.desktop_state(request.uid, now()) {
                Ok(node) => {
                    self.adopting.push(Adopting {
                        conn,
                        header: *header,
                        end,
                        name: "desktop".into(),
                        node,
                    });
                    None
                }
                Err(s) => {
                    close(&[end]);
                    Some(Reply::status(header, s))
                }
            };
        }
        if !matches!(header.ordinal, OPEN_STORAGE | OPEN_LIMITED) {
            close(handles);
            return Some(Reply::status(header, UNSUPPORTED));
        }
        let decoded = if header.ordinal == OPEN_LIMITED {
            OpenLimited::decode(msg).map(|r| (r.name, Some(r.limit)))
        } else {
            OpenStorage::decode(msg).map(|r| (r.name, None))
        };
        let ((name, limit), end) = match (decoded, handles) {
            (Ok(request), &[end]) => (request, end),
            (Err(s), _) => {
                close(handles);
                return Some(Reply::status(header, s));
            }
            (Ok(_), _) => {
                close(handles);
                return Some(Reply::status(header, BAD_MESSAGE));
            }
        };
        let t = now();
        let volume = format!("{STORAGE_PREFIX}{name}");
        let there = matches!(self.fs.pool_mut().volume(&volume), Ok(Some(_)));
        let opened = if there {
            self.fs.open_storage_limited(name, limit, t)
        } else {
            self.fs
                .with_room(t, |fs| fs.open_storage_limited(name, limit, t))
        };
        match opened {
            Ok(node) => {
                self.adopting.push(Adopting {
                    conn,
                    header: *header,
                    end,
                    name: name.to_string(),
                    node,
                });
                None
            }
            Err(s) => {
                close(&[end]);
                self.say(format_args!("storage for {name}: {}", StatusName(s)));
                Some(Reply::status(header, s))
            }
        }
    }

    /// Serves the storage ends the last packet's request opened (Task 11), each as a node
    /// connection on its volume's root (`Server::adopt_node`, counted for the storage
    /// connection's app: `init`'s), and answers each request: `storage for {name} opened`, or
    /// the adoption's status with the end closed.
    pub fn adopt_storage(&mut self, server: &mut Server) {
        for a in std::mem::take(&mut self.adopting) {
            let key = server.next_key();
            let status = match server.adopt_node(a.end, a.conn) {
                Ok(()) => {
                    let mut node = storage_node(a.node);
                    node.account = a.name == "accountd";
                    self.conns.insert(key, node);
                    self.say(format_args!("storage for {} opened", a.name));
                    OK
                }
                Err(s) => {
                    close(&[a.end]);
                    self.say(format_args!("storage for {}: {}", a.name, StatusName(s)));
                    s
                }
            };
            server.send_reply(a.conn, Reply::status(&a.header, status), self);
        }
    }

    fn stat(&mut self, node: Node, header: &Header, msg: &[u8]) -> Reply {
        match Stat::decode(msg).and_then(|_| self.fs.stat(node)) {
            Ok(st) => reply_with(header, StatReply::LEN, |b| {
                StatReply {
                    size: st.size,
                    kind: st.kind,
                    uid: st.uid,
                    gid: st.gid,
                    mode: st.mode,
                    mtime_ns: st.mtime_ns,
                    file_id: st.file_id,
                    service_id: st.service_id,
                }
                .encode(b)
            }),
            Err(s) => Reply::status(header, s),
        }
    }

    /// A file connection's request (`None`: a `SYNC`, answered after the drain's commit).
    fn file_request(&mut self, conn: u64, c: &Conn, header: &Header, msg: &[u8]) -> Option<Reply> {
        let Conn {
            at: At::Tree(node), ..
        } = *c
        else {
            return Some(Reply::status(header, UNSUPPORTED));
        };
        let t = now();
        let fs = &mut self.fs;
        Some(match header.ordinal {
            file::STAT => self.stat(node, header, msg),
            file::READ => match Read::decode(msg) {
                Ok(_) if !c.read => Reply::status(header, denied()),
                Ok(r) => match fs.read_at_time(
                    node,
                    r.offset,
                    (r.len as usize).min(READ_MAX),
                    self.wall.stamp(t),
                ) {
                    Ok(data) => reply_with(header, HEADER_LEN + 4 + data.len(), |b| {
                        ReadReply { bytes: &data }.encode(b)
                    }),
                    Err(s) => Reply::status(header, s),
                },
                Err(s) => Reply::status(header, s),
            },
            file::WRITE => match Write::decode(msg) {
                Ok(_) if !c.write => Reply::status(header, denied()),
                Ok(w) => match fs.with_room(t, |fs| fs.write(node, w.offset, w.bytes, t)) {
                    // At most WRITE_MAX (32 KiB): fits.
                    Ok(n) => reply_with(header, HEADER_LEN + 4, |b| {
                        WriteReply { written: n as u32 }.encode(b)
                    }),
                    Err(s) => Reply::status(header, s),
                },
                Err(s) => Reply::status(header, s),
            },
            file::SET_SIZE => match SetSize::decode(msg) {
                Ok(_) if !c.write => Reply::status(header, denied()),
                Ok(s) => status(header, fs.with_room(t, |fs| fs.set_size(node, s.size, t))),
                Err(s) => Reply::status(header, s),
            },
            // Linux's rule (`Fs::set_mtime`, invariant F1).
            file::SET_TIMES => status(
                header,
                SetTimes::decode(msg).and_then(|st| {
                    let when = (st.mtime_ns != SET_TIMES_NOW).then_some(st.mtime_ns);
                    fs.with_room(t, |fs| fs.set_mtime(node, &c.who, when, c.write, t))
                }),
            ),
            file::GET_SLICE => self.slice(c, header, msg),
            file::SYNC => match Sync::decode(msg) {
                Ok(_) => {
                    self.syncs.push((conn, *header));
                    return None;
                }
                Err(s) => Reply::status(header, s),
            },
            _ => Reply::status(header, UNSUPPORTED),
        })
    }

    /// A file connection's `GetSnapshot` with its `handles` (which must be exactly the quota;
    /// closed either way), only with execute permission: the file's shared frozen version,
    /// which `kurafsd` pays for (`versions.rs`, R88), and the asker's quota is charged
    /// nothing; when `kurafsd`'s budget has no room for it (`NO_SPACE`), `ramfsd`'s copy into
    /// a new memory object the asker's quota pays for, frozen with the code authority (R59).
    /// Kura has no per-user quota yet, so nothing is charged to the file's owner.
    fn snapshot(&mut self, c: &Conn, header: &Header, msg: &[u8], handles: &[Handle]) -> Reply {
        let quota = match (self.code, GetSnapshot::decode(msg), handles) {
            (None, _, _) => Err(UNSUPPORTED),
            (_, Err(s), _) => Err(s),
            (Some(code), Ok(_), &[quota]) => Ok((code, quota)),
            _ => Err(BAD_MESSAGE),
        };
        let made = match quota {
            Ok((code, quota)) => {
                let made = match self.shared_version(c, Ask::Snapshot) {
                    Err(NO_SPACE) => self.make_snapshot(c, code, quota),
                    made => made,
                };
                close(&[quota]);
                made
            }
            Err(s) => {
                close(handles);
                Err(s)
            }
        };
        let (object, size) = match made {
            Ok(made) => made,
            Err(s) => return Reply::status(header, s),
        };
        let mut reply = reply_with(header, HEADER_LEN + 8, |b| {
            GetSnapshotReply { size }.encode(b)
        });
        match object {
            Some(object) if reply.bytes.len() == HEADER_LEN + 8 => reply.handles.push(object),
            Some(object) => close(&[object]),
            None => {}
        }
        reply
    }

    /// A file connection's `GetSlice` (R89): the shared frozen version of a file of `sys` the
    /// asker may read, with `VMO_SLICE_RIGHTS`, and the file's size (no object for an empty
    /// file). Off `sys` or on a directory `UNSUPPORTED`, and so when `kurafsd`'s budget has no
    /// room for it: std then asks `GET_SNAPSHOT`.
    fn slice(&mut self, c: &Conn, header: &Header, msg: &[u8]) -> Reply {
        let got = GetSlice::decode(msg)
            .and_then(|_| self.shared_version(c, Ask::Slice))
            .map_err(|s| if s == NO_SPACE { UNSUPPORTED } else { s });
        let (object, size) = match got {
            Ok(got) => got,
            Err(s) => return Reply::status(header, s),
        };
        let mut reply = reply_with(header, HEADER_LEN + 8, |b| GetSliceReply { size }.encode(b));
        match object {
            Some(object) if reply.bytes.len() == HEADER_LEN + 8 => reply.handles.push(object),
            Some(object) => close(&[object]),
            None => {}
        }
        reply
    }

    /// The shared frozen version of the file `c` reaches for `ask` (`Fs::version_of`'s rule)
    /// as a new handle, and the file's size: `None` for an empty file. The handle has
    /// `VMO_FROZEN_RIGHTS` for a snapshot and `VMO_SLICE_RIGHTS` for a slice. `NO_SPACE` when
    /// there is no store or its budget has no room (`VersionStore::get`).
    fn shared_version(&mut self, c: &Conn, ask: Ask) -> Result<(Option<Handle>, u64), Status> {
        let At::Tree(node) = c.at else {
            return Err(UNSUPPORTED);
        };
        if !c.read {
            return Err(denied());
        }
        let v = self.fs.version_of(node, &c.who, ask)?;
        if v.size == 0 {
            return Ok((None, 0));
        }
        let utc = self.wall.stamp(now());
        let store = self.versions.as_mut().ok_or(NO_SPACE)?;
        let object = match ask {
            Ask::Snapshot => store.get(&mut self.fs, &v, node, utc),
            Ask::Slice => store.get_with(&mut self.fs, &v, node, VMO_SLICE_RIGHTS, utc),
        }?;
        Ok((Some(object), v.size))
    }

    /// The snapshot of the file `c` reaches, made against `quota` and frozen with `code`, and
    /// the file's size: `None` for an empty file. The quota stays the caller's to close.
    fn make_snapshot(
        &mut self,
        c: &Conn,
        code: Handle,
        quota: Handle,
    ) -> Result<(Option<Handle>, u64), Status> {
        let At::Tree(node) = c.at else {
            return Err(UNSUPPORTED);
        };
        if !c.read {
            return Err(denied());
        }
        let size = self.fs.snapshot_allowed(node, &c.who)?;
        if size == 0 {
            return Ok((None, 0));
        }
        let pages = size.div_ceil(PAGE as u64) * PAGE as u64;
        let vmo = vmo_create_charged(quota, pages).map_err(|e| match e {
            Error::NoMemory => NO_SPACE,
            e => from_error(e),
        })?;
        let utc = self.wall.stamp(now());
        let frozen = fill(&mut self.fs, node, vmo, size, utc).and_then(|()| {
            freeze_image(code, vmo, crate::versions::image_tag(&mut self.fs, node))
                .map_err(from_error)
        });
        close(&[vmo]);
        frozen.map(|frozen| (Some(frozen), size))
    }
}

impl Handler for Kurafsd {
    /// Every flag: it writes, makes and cuts files (the homes node ignores them).
    fn open_flags(&self) -> u32 {
        dir::OPEN_FLAGS
    }

    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        let args = OpenArgs {
            from: open.from,
            conn: open.conn,
            path: open.path,
            flags: open.flags,
            mode: open.mode,
            on_behalf_of: open.on_behalf_of,
        };
        crate::open::open(&mut self.fs, &mut self.conns, &args, now)
    }

    fn request(
        &mut self,
        conn: u64,
        msg: &[u8],
        info: &MsgInfo,
        handles: &[Handle],
    ) -> Option<Reply> {
        let header = match Header::decode(msg) {
            Ok(h) => h,
            Err(_) => {
                close(handles);
                return Some(Reply::status(&Header::new(0), BAD_MESSAGE));
            }
        };
        // Taken out while it is served, so the tree can be changed; put back after.
        let Some(mut c) = self.conns.remove(&conn) else {
            close(handles);
            return None;
        };
        if header.ordinal != dir::publish::STAGE {
            self.stages.remove(&conn);
        }
        let had_permit = c.permit.is_some();
        let tree = matches!(c.at, At::Tree(_));
        if tree {
            if let Some(code) = c.access.intercept(header, msg, handles.len()) {
                close(handles);
                self.conns.insert(conn, c);
                return Some(Reply::status(&header, code));
            }
        }
        // Only a file's `GetSnapshot` carries a handle (its quota), and a storage connection's
        // requests theirs (`OPEN_STORAGE`'s end); any other request's are closed unread.
        let snapshot = tree && c.kind == kind::FILE && header.ordinal == file::GET_SNAPSHOT;
        let storage = c.at == At::Storage;
        if !snapshot && !storage {
            close(handles);
        }
        // Requests that may grow the heap find room first (a heap that cannot grow answers
        // `NO_SPACE`, never an abort); the rest are served anyway, so room can be given back.
        let probed = match c.at {
            At::Audit(..) | At::Control | At::Approved => heap_room(),
            At::Tree(_)
                if matches!(
                    header.ordinal,
                    kura::MANAGE
                        | kura::VERSIONS
                        | kura::recovery::BROWSE
                        | kura::recovery::TRANSACT
                        | kura::NOTICE
                        | kura::ALERT
                        | kura::integrity::INTEGRITY
                        | dir::watch::WATCH
                        | dir::publish::PUBLISH
                        | dir::publish::STAGE
                        | dir::cloning::CLONE
                        | dir::cloning::CLONE_SOURCE
                ) || needs_heap_room(c.kind, header.ordinal) =>
            {
                heap_room()
            }
            // A slice's version may be added to the cache (`ramfsd` answers none).
            At::Tree(_) if c.kind == kind::FILE && header.ordinal == file::GET_SLICE => heap_room(),
            At::Homes if header.ordinal == MAKE_HOME => heap_room(),
            At::Storage if matches!(header.ordinal, OPEN_STORAGE | OPEN_LIMITED | OPEN_DESKTOP) => {
                heap_room()
            }
            _ => Ok(()),
        };
        let probed = probed.and_then(|()| {
            if c.account
                && let At::Tree(Node::In { vol, .. }) = c.at
            {
                self.fs
                    .pool_mut()
                    .storage_scope(Some(vol))
                    .map_err(sumi_kurafs_serve::status)?;
            }
            Ok(())
        });
        let reply = match (probed, c.at) {
            (Err(s), _) => {
                if snapshot || storage {
                    close(handles);
                }
                Some(Reply::status(&header, s))
            }
            (Ok(()), At::Homes) => Some(self.homes_request(&header, msg)),
            (Ok(()), At::Storage) => self.storage_request(conn, &header, msg, handles),
            (Ok(()), At::Audit(first, size)) => Some(match header.ordinal {
                file::STAT if Stat::decode(msg).is_ok() => {
                    reply_with(&header, StatReply::LEN, |b| {
                        StatReply {
                            kind: kind::FILE,
                            size,
                            mode: 0o400,
                            ..Default::default()
                        }
                        .encode(b)
                    })
                }
                file::READ => match Read::decode(msg).and_then(|r| {
                    self.fs
                        .pool()
                        .event_read(first, size, r.offset, (r.len as usize).min(READ_MAX))
                        .map_err(sumi_kurafs_serve::status)
                }) {
                    Ok(data) => reply_with(&header, HEADER_LEN + 4 + data.len(), |b| {
                        ReadReply { bytes: &data }.encode(b)
                    }),
                    Err(s) => Reply::status(&header, s),
                },
                _ => Reply::status(&header, denied()),
            }),
            (Ok(()), At::Control | At::Approved | At::Spent) => {
                let prior = core::mem::replace(&mut c.at, At::Spent);
                let r = (|| {
                    if !handles.is_empty() || header.txid == 0 || header.status != OK {
                        return Err(BAD_MESSAGE);
                    }
                    match (prior, header.ordinal) {
                        (At::Control, kura::PREPARE) => {
                            let grant = self.fs.prepare(
                                kura::Prepare::decode(msg)?,
                                now(),
                                sumi_rt::clock_get(),
                            )?;
                            let preview = grant.preview();
                            c.permit = Some(Box::new(grant));
                            c.at = At::Approved;
                            Ok(reply_with(&header, kura::MAX, |b| preview.encode(b)))
                        }
                        (At::Approved, kura::MANAGE) => {
                            let grant = c.permit.take().ok_or_else(denied)?;
                            let q = kura::Request::decode(msg)?;
                            let t = now();
                            let at = sumi_kurafs_serve::Clocks {
                                now: t,
                                wall: self.wall.stamp(t),
                                clock: sumi_rt::clock_get(),
                            };
                            let page = self.fs.consume_with(
                                *grant,
                                &info.stamp,
                                &q,
                                at,
                                Some(&mut self.checks),
                            )?;
                            Ok(reply_with(&header, kura::MAX, |b| page.encode(b)))
                        }
                        _ => Err(denied()),
                    }
                })();
                // A spent connection's approval can never be consumed: drop it, and its hold.
                if matches!(c.at, At::Spent) {
                    c.permit = None;
                }
                Some(r.unwrap_or_else(|s| Reply::status(&header, s)))
            }
            (Ok(()), At::Tree(node)) if header.ordinal == dir::watch::WATCH => {
                let result = (|| {
                    if !handles.is_empty()
                        || header.txid == 0
                        || info.stamp.pid == 0
                        || c.kind != kind::DIR
                        || c.access != dir::Access::Normal
                        || c.account
                        || Who::from_stamp(&info.stamp) != c.who
                    {
                        return Err(denied());
                    }
                    if self.waiting.contains_key(&conn) {
                        return Err(sumi_proto::BUSY);
                    }
                    let q = dir::watch::Request::decode(msg)?;
                    match self.fs.watch(conn, node, &c.who, q)? {
                        Some(e) => Ok(Some(reply_with(&header, dir::watch::MAX, |b| e.encode(b)))),
                        None => {
                            self.waiting.insert(conn, (header, q));
                            Ok(None)
                        }
                    }
                })();
                result.unwrap_or_else(|s| Some(Reply::status(&header, s)))
            }
            // On `NOTICE`'s connections, with its checks; a wait with nothing new is parked
            // (a deferred reply, as `WATCH`'s) until the loop answers it (K-I4).
            (Ok(()), At::Tree(_)) if header.ordinal == kura::ALERT => {
                let alerts = self.health.alerts();
                let parked = &mut self.alert_waiting;
                let r = crate::alert::request(
                    alerts,
                    parked,
                    &self.admins,
                    conn,
                    &c,
                    &header,
                    msg,
                    &info.stamp,
                    handles.len(),
                );
                match r {
                    Ok(Some(wake)) => {
                        Some(reply_with(&header, kura::alert::MAX, |b| wake.encode(b)))
                    }
                    Ok(None) => None,
                    Err(s) => Some(Reply::status(&header, s)),
                }
            }
            (Ok(()), At::Tree(node))
                if matches!(
                    header.ordinal,
                    kura::MANAGE
                        | kura::VERSIONS
                        | kura::recovery::BROWSE
                        | kura::recovery::TRANSACT
                        | kura::NOTICE
                        | kura::integrity::INTEGRITY
                ) =>
            {
                let r = (|| {
                    if !handles.is_empty() || header.txid == 0 || info.stamp.pid == 0 {
                        return Err(BAD_MESSAGE);
                    }
                    if header.ordinal == kura::integrity::INTEGRITY {
                        let q = kura::integrity::Request::decode(msg)?;
                        let page = c.integrity(&mut self.fs, &info.stamp, &q)?;
                        return Ok(reply_with(&header, kura::integrity::PAGE_MAX, |b| {
                            page.encode(b)
                        }));
                    }
                    if matches!(
                        header.ordinal,
                        kura::recovery::TRANSACT | kura::recovery::BROWSE
                    ) {
                        c.expire_recovery(sumi_rt::clock_get());
                    }
                    if header.ordinal == kura::recovery::TRANSACT {
                        use kura::recovery::{
                            APPLY, LINK, PLAN, RESULT, Report, Transaction, WIRE,
                        };
                        if c.access != dir::Access::Normal
                            || c.kind != kind::DIR
                            || Who::from_stamp(&info.stamp) != c.who
                            || c.opener != Some((info.stamp.pid, info.stamp.app))
                        {
                            return Err(denied());
                        }
                        let q = Transaction::decode(msg)?;
                        let mono = sumi_rt::clock_get();
                        let mut nonce = [0u8; 16];
                        if matches!(q.action, LINK | PLAN) {
                            sumi_rt::random_get(&mut nonce).map_err(from_error)?;
                        }
                        let report = match q.action {
                            LINK => {
                                c.link = Some((nonce, mono));
                                Report {
                                    op: nonce,
                                    ..Report::default()
                                }
                            }
                            RESULT => self.fs.restore_result(node, &c.who, &q.path, q.op)?,
                            PLAN | APPLY => {
                                let resolve = |token: [u8; 16]| -> Result<Option<Node>, Status> {
                                    if token == [0; 16] {
                                        return Ok(None);
                                    }
                                    let mut found = None;
                                    for conn in self.conns.values() {
                                        if conn.opener != c.opener
                                            || conn.who != c.who
                                            || conn.access != dir::Access::Normal
                                            || !conn.link.is_some_and(|(key, t)| {
                                                key == token
                                                    && mono.saturating_sub(t) < 120_000_000_000
                                            })
                                        {
                                            continue;
                                        }
                                        let At::Tree(n) = conn.at else {
                                            return Err(denied());
                                        };
                                        if found.replace(n).is_some() {
                                            return Err(denied());
                                        }
                                    }
                                    found.map(Some).ok_or(sumi_proto::BUSY)
                                };
                                let pin = c
                                    .recovery
                                    .as_ref()
                                    .filter(|h| {
                                        h.pid == info.stamp.pid
                                            && h.anchor == node
                                            && h.who == c.who
                                    })
                                    .ok_or(denied())?;
                                let destination = resolve(q.destination)?;
                                let home = resolve(q.home)? == Some(Node::Homes);
                                let prior = c.pending.take();
                                let token = if q.action == APPLY {
                                    let (plan, t) = prior.ok_or(sumi_proto::BUSY)?;
                                    if mono.saturating_sub(t) >= 120_000_000_000 {
                                        return Err(sumi_proto::BUSY);
                                    }
                                    Some(plan)
                                } else {
                                    None
                                };
                                self.recovery_task = Some(recover::Task {
                                    conn,
                                    header,
                                    pin: pin.clone(),
                                    home,
                                    destination,
                                    request: q,
                                    token,
                                    nonce,
                                });
                                // The outer handler defers the response to run_recovery.
                                return Ok(Reply::status(&header, OK));
                            }
                            _ => return Err(BAD_MESSAGE),
                        };
                        return Ok(reply_with(&header, WIRE, |b| report.encode(b)));
                    }
                    if header.ordinal == kura::recovery::BROWSE {
                        use kura::recovery::{Browse, SELECT, WIRE};
                        if c.access != dir::Access::Normal
                            || c.kind != kind::DIR
                            || Who::from_stamp(&info.stamp) != c.who
                            || c.opener != Some((info.stamp.pid, info.stamp.app))
                        {
                            return Err(denied());
                        }
                        let q = Browse::decode(msg)?;
                        let pid = info.stamp.pid;
                        if c.recovery.as_ref().is_some_and(|s| s.pid != pid) {
                            return Err(denied());
                        }
                        if q.action == SELECT {
                            let mut total = 0;
                            let mut own = 0;
                            for s in self.conns.values().filter_map(|c| c.recovery.as_ref()) {
                                total += 1;
                                own += usize::from(s.who.uid == c.who.uid);
                            }
                            if total >= 64 || own >= 8 {
                                return Err(sumi_proto::BUSY);
                            }
                        }
                        c.pending = None;
                        let response = self.fs.browse(node, &c.who, &q, &mut c.recovery)?;
                        if let Some(s) = c.recovery.as_mut() {
                            s.pid = pid;
                            s.touched = sumi_rt::clock_get();
                        }
                        return Ok(reply_with(&header, WIRE, |b| response.encode(b)));
                    }
                    if header.ordinal == kura::VERSIONS {
                        let q = kura::Versions::decode(msg)?;
                        let (version, next) = self.fs.versions(node, &q.name, &c.who, q.cursor)?;
                        let row = version.map_or(kura::Row::End, |v| kura::Row::Version {
                            name: v.directory,
                            guid: v.point.guid,
                            number: v.point.number,
                            identity: v.identity,
                            size: v.stat.size,
                            mtime: v.stat.mtime_ns,
                            ctime: v.stat.ctime_ns,
                        });
                        let reply = kura::VersionPage(kura::Page {
                            revision: self.fs.pool().last_commit(),
                            next,
                            row,
                        });
                        return Ok(reply_with(&header, kura::MAX, |b| reply.encode(b)));
                    }
                    if node != Node::Homes
                        || c.access != dir::Access::Normal
                        || Who::from_stamp(&info.stamp) != c.who
                    {
                        return Err(denied());
                    }
                    if header.ordinal == kura::NOTICE {
                        let q = kura::Notice::decode(msg)?;
                        if q.kind != 0 {
                            return Err(BAD_MESSAGE);
                        }
                        // A file notice names the file under the owner's rights; a
                        // health acknowledgement that must wait, as under a hold (any
                        // waiting approval, within the hold budget: K-I2, K-I3), is owed
                        // (6I-8). Query the shared budget at this packet's time,
                        // including expiry or refill since the preceding packet.
                        let t = now();
                        let mono = sumi_rt::clock_get();
                        let clocks = (t, self.wall.stamp(t), mono);
                        let permits = self.conns.values().chain([&c]);
                        let held = self.hold_budget.notice_hold(
                            crate::maintenance::hold(
                                permits.filter_map(|c| c.permit.as_deref()),
                                mono,
                            ),
                            mono,
                        );
                        let out =
                            self.fs
                                .notice_reply(&mut self.health, &c.who, q.id, clocks, held)?;
                        return Ok(reply_with(&header, 256, |b| out.encode(b)));
                    }
                    let q = kura::Request::decode(msg)?;
                    // A check advances only while its starter polls (6I-5).
                    let page = if q.op == kura::Op::Check {
                        let clock = sumi_rt::clock_get();
                        // A poll the starter made attaches the check here: closing this
                        // connection abandons it at once.
                        self.fs
                            .poll_check_on(&mut self.checks, conn, &info.stamp, &q, clock)?
                    } else {
                        self.fs.personal(c.who.uid, &q, now())?
                    };
                    Ok(reply_with(&header, kura::MAX, |b| page.encode(b)))
                })();
                Some(r.unwrap_or_else(|s| Reply::status(&header, s)))
            }
            (Ok(()), At::TreeNode(_) | At::AdminNode | At::ControlNode | At::StorageNode) => {
                Some(Reply::status(&header, UNSUPPORTED))
            }
            (Ok(()), At::Tree(_))
                if matches!(
                    header.ordinal,
                    dir::cloning::CLONE | dir::cloning::CLONE_SOURCE
                ) =>
            {
                let r = crate::cloning::Request {
                    conn,
                    current: &c,
                    others: &self.conns,
                    sender: &info.stamp,
                    monotonic: sumi_rt::clock_get(),
                    bytes: msg,
                    handles: handles.len(),
                };
                Some(status(
                    &header,
                    self.copies
                        .request(&mut self.fs, r, now(), dir::cloning::ENABLED),
                ))
            }
            // KuraFS 6M-3: the installation state and the completion evidence, for
            // `accountd`'s storage root alone (`install.rs`); `ACCESS_DENIED` elsewhere.
            (Ok(()), At::Tree(node)) if crate::install::handles(header.ordinal) => {
                let account_root = c.account
                    && matches!(
                        node,
                        Node::In {
                            obj: sumi_kurafs::ROOT_OBJ,
                            ..
                        }
                    );
                let r = heap_room().and_then(|()| {
                    crate::install::answer(
                        account_root,
                        &header,
                        msg,
                        handles.len(),
                        &mut self.fs,
                        &self.skel,
                        now(),
                    )
                });
                Some(match r {
                    Ok(crate::install::Answer::State(state)) => {
                        reply_with(&header, InstallState::LEN, |b| state.encode(b))
                    }
                    Ok(crate::install::Answer::Provisioned(done)) => {
                        // Logged once, by the request that made the mark.
                        if let Some(boundary) = done.marked {
                            self.say(format_args!(
                                "installation provisioned at commit {boundary}"
                            ));
                        }
                        if done.homes_missing > 0 {
                            self.say(format_args!(
                                "provisioning: {} homes could not be made (made at the next \
                                 start)",
                                done.homes_missing
                            ));
                        }
                        Reply::status(&header, OK)
                    }
                    Err(s) => Reply::status(&header, s),
                })
            }
            (
                Ok(()),
                At::Tree(Node::In {
                    obj: sumi_kurafs::ROOT_OBJ,
                    ..
                }),
            ) if c.account && matches!(header.ordinal, REMOVE_HOME | RECONCILE) => {
                let r = if !handles.is_empty()
                    || header.txid == 0
                    || header.flags != 0
                    || header.status != OK
                {
                    Err(BAD_MESSAGE)
                } else if header.ordinal == REMOVE_HOME {
                    heap_room()
                        .and_then(|()| RemoveHome::decode(msg))
                        .and_then(|m| {
                            self.fs
                                .prepare_removal(m.name, m.uid, m.recursive, &self.skel, now())
                        })
                } else if msg.len() == HEADER_LEN {
                    heap_room().and_then(|()| self.fs.reconcile_homes(now()).map(|_| ()))
                } else {
                    Err(BAD_MESSAGE)
                };
                Some(status(&header, r))
            }
            (Ok(()), At::Tree(node)) if c.kind == kind::DIR => {
                if header.ordinal == dir::publish::STAGE {
                    if !handles.is_empty() || header.txid == 0 {
                        self.stages.remove(&conn);
                        Some(Reply::status(&header, BAD_MESSAGE))
                    } else {
                        Some(self.stage(conn, node, &c.who, &header, msg))
                    }
                } else {
                    Some(self.dir_request(node, &c.who, &header, msg))
                }
            }
            (Ok(()), At::Tree(_)) if snapshot => Some(self.snapshot(&c, &header, msg, handles)),
            (Ok(()), At::Tree(_)) => self.file_request(conn, &c, &header, msg),
        };
        let _ = self.fs.pool_mut().storage_scope(None);
        let permit_changed = had_permit != c.permit.is_some();
        self.conns.insert(conn, c);
        if permit_changed {
            self.approvals_changed();
        }
        if self.recovery_task.is_some() {
            None
        } else {
            reply
        }
    }

    fn closed(&mut self, conn: u64) {
        // Its permit goes with it, and so does any hold it made.
        if self.conns.remove(&conn).is_some_and(|c| c.permit.is_some()) {
            self.approvals_changed();
        }
        self.checks.closed(conn);
        self.copies.closed(conn);
        self.waiting.remove(&conn);
        self.alert_waiting.close(conn);
        self.fs.unwatch(conn);
        self.stages.remove(&conn);
        // A sync whose connection went needs no answer.
        self.syncs.retain(|&(c, _)| c != conn);
    }
}

/// The handler of the no-pool state (R96) and the stopped state (6J-4a): the supervisor's
/// publish opens are accepted (`open::no_pool_open`), so the mounts stay bound; a storage
/// connection on the storage node answers `StartupState` with the report (`report.rs`); every
/// other open and request except the dedicated blank installer answers
/// `IO` at once (handles closed unread), so nothing
/// waits on the pool that is not served: `init`'s wait for `/sys/etc/services.conf` ends on
/// the first answer.
pub struct NoPool(pub Unmounted, pub crate::rescue::blank::Session);

impl Handler for NoPool {
    /// Every flag, as with a pool: a write open is answered `IO`, not refused for its flags.
    fn open_flags(&self) -> u32 {
        dir::OPEN_FLAGS
    }

    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        self.0.open(&OpenArgs {
            from: open.from,
            conn: open.conn,
            path: open.path,
            flags: open.flags,
            mode: open.mode,
            on_behalf_of: open.on_behalf_of,
        })
    }

    fn request(
        &mut self,
        conn: u64,
        msg: &[u8],
        info: &MsgInfo,
        handles: &[Handle],
    ) -> Option<Reply> {
        close(handles);
        let Ok(header) = Header::decode(msg) else {
            return Some(Reply::status(&Header::new(0), BAD_MESSAGE));
        };
        if self.0.installer(conn) {
            // Never execute in the channel callback. The serving loop
            // checks that the sender is still connected at first write.
            return self
                .1
                .enqueue(conn, info.stamp, header, msg, handles.len())
                .err()
                .map(|status| Reply::status(&header, status));
        }
        Some(match self.0.request(conn, &header, msg, handles.len()) {
            Answer::Report(report) => report_reply(&header, report),
            Answer::Status(status) => Reply::status(&header, status),
            Answer::Rescue(status) => reply_with(&header, kura::rescue::MAX, |b| status.encode(b)),
        })
    }

    fn closed(&mut self, conn: u64) {
        self.1.close(conn);
        self.0.closed(conn);
    }
}

/// A request held while the pool opens (6J-5b; `starting.rs`): its message, what the read
/// said about it and its handles, for the handler that serves next. Dropped unserved (its
/// connection closed), its handles are closed.
pub struct HeldRequest {
    pub msg: Vec<u8>,
    pub info: MsgInfo,
    pub handles: Vec<Handle>,
}

impl Drop for HeldRequest {
    fn drop(&mut self) {
        close(&self.handles);
    }
}

/// The handler of the start (6J-5b; `starting.rs`): while the pool opens, the supervisor's
/// publish opens and storage connections are taken and the published nodes held,
/// `StartupState` on a storage connection answers `Pending`, and the other requests there are
/// held with their handles; every other open and request answers `UNAVAILABLE` (handles closed
/// unread).
pub struct Early(pub crate::starting::Starting<HeldRequest>);

impl Handler for Early {
    /// Every flag, as with a pool: `Starting` decides (a write open on the storage node is
    /// refused as with a pool; opens below the held nodes wait for the next handler).
    fn open_flags(&self) -> u32 {
        dir::OPEN_FLAGS
    }

    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        self.0.open(&OpenArgs {
            from: open.from,
            conn: open.conn,
            path: open.path,
            flags: open.flags,
            mode: open.mode,
            on_behalf_of: open.on_behalf_of,
        })
    }

    fn request(
        &mut self,
        conn: u64,
        msg: &[u8],
        info: &MsgInfo,
        handles: &[Handle],
    ) -> Option<Reply> {
        let Ok(header) = Header::decode(msg) else {
            close(handles);
            return Some(Reply::status(&Header::new(0), BAD_MESSAGE));
        };
        let answer = self
            .0
            .request(conn, &header, msg, handles.len(), || HeldRequest {
                msg: msg.to_vec(),
                info: *info,
                handles: handles.to_vec(),
            })?;
        close(handles);
        Some(match answer {
            Answer::Report(report) => report_reply(&header, report),
            Answer::Status(status) => Reply::status(&header, status),
            Answer::Rescue(status) => reply_with(&header, kura::rescue::MAX, |b| status.encode(b)),
        })
    }

    fn closed(&mut self, conn: u64) {
        self.0.closed(conn);
    }

    fn holds(&self, conn: u64) -> bool {
        self.0.holds(conn)
    }
}

/// Recovery serves a read-only tree. Only the protected request path
/// accepts a password receiver. Close all other handles unread.
/// A confirmed change defers its reply until the serving loop has
/// retired this mount and reported the result of the exclusive action.
pub struct Rescue {
    /// None once a confirmed change has retired this entire mount.
    /// A rescan starts a new service and fresh authority.
    pub active: Option<crate::rescue::Served<crate::mount::RescuePoolDisk>>,
    /// The serving loop takes this after dispatch so it can also retire
    /// tree endpoints and check for a disconnected client.
    pub pending: Option<(u64, Header, Box<crate::rescue::actions::Confirmed>)>,
}

impl Handler for Rescue {
    /// No write flag: the server refuses an open that asks one with `ACCESS_DENIED`.
    fn open_flags(&self) -> u32 {
        crate::rescue::OPEN_FLAGS
    }

    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        self.active
            .as_mut()
            .ok_or(sumi_proto::UNAVAILABLE)?
            .open(&OpenArgs {
                from: open.from,
                conn: open.conn,
                path: open.path,
                flags: open.flags,
                mode: open.mode,
                on_behalf_of: open.on_behalf_of,
            })
    }

    fn request(
        &mut self,
        conn: u64,
        msg: &[u8],
        info: &MsgInfo,
        handles: &[Handle],
    ) -> Option<Reply> {
        let Ok(header) = Header::decode(msg) else {
            close(handles);
            return Some(Reply::status(&Header::new(0), BAD_MESSAGE));
        };
        let Some(served) = self.active.as_mut().filter(|_| self.pending.is_none()) else {
            close(handles);
            return Some(Reply::status(&header, sumi_proto::UNAVAILABLE));
        };
        // The menu's check and status report (6J-7): the asker's stamp, the validated wall
        // time and the monotonic clock.
        let t = now();
        let asker = crate::rescue::Asker {
            stamp: &info.stamp,
            wall: crate::maintenance::wall::Wall::default().stamp(t),
            clock: sumi_rt::clock_get(),
        };
        let bytes = if header.ordinal == sumi_proto::rescue::BEGIN_READ
            || (!handles.is_empty()
                && matches!(
                    header.ordinal,
                    kura::MANAGE
                        | kura::rescue::REWIND
                        | kura::rescue::EXPORT
                        | kura::rescue::ACTION
                )) {
            match served.password_request(conn, &header, msg, handles, asker) {
                crate::rescue::actions::Step::Answer(bytes) => bytes,
                crate::rescue::actions::Step::Transition(change) => {
                    self.pending = Some((conn, header, change));
                    return None;
                }
            }
        } else {
            close(handles);
            served.request(conn, &header, msg, handles.len(), asker)?
        };
        Some(Reply {
            bytes,
            handles: Vec::new(),
        })
    }

    fn closed(&mut self, conn: u64) {
        if let Some(served) = &mut self.active {
            served.closed(conn);
        }
    }
}

/// The reply that carries `report` under `header` (`StorageReport`, two bytes of body).
fn report_reply(header: &Header, report: StorageReport) -> Reply {
    reply_with(header, HEADER_LEN + REPORT_LEN, |b| report.encode(b))
}
