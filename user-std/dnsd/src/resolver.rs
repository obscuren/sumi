//! The resolver (phase 11 spec §5.5; milestone 3 plan, Task 3 and decisions 5–9): a state
//! machine with no system calls. It takes events (a request, a reply on a query socket, the
//! time, `netd`'s server list, a client or `netd` gone) and returns [`Action`]s, which the
//! program (milestone 3 Task 4) carries out over `sumi-net`.
//!
//! A request is answered, in order, from: the name rules (`INVALID`), `localhost` and
//! dotted-quad names, `/etc/hosts`, the cache; then, with no server known, `UNAVAILABLE` at
//! once; past the app's or the total share of outstanding queries, `BUSY`; otherwise a query
//! goes out. Each try is its own socket ([`Action::Open`]: a fresh random source port in
//! `netd`, connected to its server) carrying a fresh random id from the resolver's own
//! xorshift64*. A try waits [`TRY_NS`]; the first [`SERVERS_MAX`] servers are tried in order,
//! [`ROUNDS`] times, so a query ends within 12 s or at the client's `timeout_ms`, whichever
//! is first, as `TIMED_OUT`. A reply is used only if it comes on the current try's socket from
//! that try's server and port 53 and passes [`wire::answer`] (NET9); anything else is dropped,
//! counted, and the query waits on. A reply for a try that has ended is dropped as late.
//!
//! Times are nanoseconds on the caller's monotonic clock.

use std::collections::{BTreeMap, HashMap};

use sumi_abi::Error;
use sumi_proto::dns::{Resolved, TIMEOUT_DEFAULT_MS, TIMEOUT_MAX_MS};
use sumi_proto::{NOT_FOUND, Status, UNAVAILABLE, from_error};

use crate::Ipv4;
use crate::cache::{CACHE_MAX, Cache, Cached, TTL_MAX_S, TTL_MIN_S, clamp_ttl};
use crate::hosts::Hosts;
use crate::limits::{Queries, QueryId};
use crate::name::{dotted_quad, is_localhost, normalize};
use crate::wire::{self, Answer};

/// How long one try waits for its reply.
pub const TRY_NS: u64 = 2_000_000_000;
/// The most servers used: the first ones `netd` reports.
pub const SERVERS_MAX: usize = 3;
/// How many times the servers are tried in order.
pub const ROUNDS: usize = 2;
/// How old the server list may be at a miss before `netd` is asked again (decision 8).
pub const SERVERS_STALE_NS: u64 = 5_000_000_000;
/// How often an empty server list is asked again: a list asked as `netd` starts is often empty
/// until its DHCP lease comes, moments later, so it is not kept for [`SERVERS_STALE_NS`].
pub const SERVERS_EMPTY_NS: u64 = 1_000_000_000;
/// The TTL given with `localhost` and dotted-quad answers, which never change.
pub const BUILTIN_TTL_S: u32 = TTL_MAX_S;
/// The TTL given with `/etc/hosts` answers: the shortest, as the file may change.
pub const HOSTS_TTL_S: u32 = TTL_MIN_S;

const NS_PER_MS: u64 = 1_000_000;
const LOCALHOST: Ipv4 = [127, 0, 0, 1];
/// Stands in for a zero seed, which xorshift would never leave.
const ZERO_SEED: u64 = 0x9e37_79b9_7f4a_7c15;

/// The request a query answers: the client's connection and the request's txid there. Chosen
/// by the program; the resolver only hands it back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ClientRef {
    pub conn: u64,
    pub txid: u32,
}

/// One try: one query socket. Never reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TryId(pub u64);

/// Why a reply was dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dropped {
    /// Its try has ended (answered, moved on, timed out, its client or `netd` gone).
    Late,
    /// From an address or port other than the try's server and 53.
    WrongPeer,
    /// Not this query's reply ([`wire::Rejected`]).
    Reply(wire::Rejected),
}

/// What [`Resolver::local`] made of a request.
#[derive(Debug)]
pub enum Local {
    /// Answered without a server: the one [`Action::Answer`].
    Answered(Vec<Action>),
    /// It needs a server: hand it to [`Resolver::query`].
    Miss(Miss),
}

/// A request that needs a server: its client and its name, normalized. Made only by
/// [`Resolver::local`].
#[derive(Debug)]
pub struct Miss {
    client: ClientRef,
    name: String,
}

/// What the program does for the resolver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Bind a new UDP socket on port 0 (a random ephemeral port), connect it to
    /// `server:53` and send `bytes`, the query with this try's id. Its replies come back
    /// through [`Resolver::reply`] with `try_id`.
    Open {
        try_id: TryId,
        server: Ipv4,
        bytes: Vec<u8>,
    },
    /// Close that try's socket.
    Close { try_id: TryId },
    /// Answer the request: `Resolved` on `OK`, or the status alone.
    Answer {
        client: ClientRef,
        result: Result<Resolved, Status>,
    },
    /// Ask `netd` for its status and hand the DNS servers to [`Resolver::servers`].
    AskServers,
    /// A reply was dropped (for the program's rate-limited log line); already counted.
    Dropped { why: Dropped },
}

#[derive(Debug)]
struct Try {
    id: TryId,
    server: Ipv4,
    dns_id: u16,
    ends: u64,
}

#[derive(Debug)]
struct Query {
    client: ClientRef,
    name: String,
    deadline: u64,
    /// The servers when the query started (1 to [`SERVERS_MAX`]).
    servers: Vec<Ipv4>,
    /// How many tries have ended.
    attempt: usize,
    current: Option<Try>,
    last_id: Option<u16>,
}

/// The resolver.
#[derive(Debug)]
pub struct Resolver {
    rng: u64,
    next_try: u64,
    servers: Vec<Ipv4>,
    /// When `netd` last reported its servers; `None` if never, or since `netd` went.
    servers_at: Option<u64>,
    /// When the resolver last asked for them.
    asked_at: Option<u64>,
    cache: Cache,
    limits: Queries,
    /// By id, so they are visited in the order they started.
    queries: BTreeMap<QueryId, Query>,
    tries: HashMap<TryId, QueryId>,
    dropped: u64,
}

impl Resolver {
    /// A resolver with no servers yet, its query ids drawn from `seed` (`random_get`, once).
    pub fn new(seed: u64) -> Resolver {
        Resolver {
            rng: if seed == 0 { ZERO_SEED } else { seed },
            next_try: 0,
            servers: Vec::new(),
            servers_at: None,
            asked_at: None,
            cache: Cache::new(CACHE_MAX),
            limits: Queries::new(),
            queries: BTreeMap::new(),
            tries: HashMap::new(),
            dropped: 0,
        }
    }

    /// A request from `app` (the stamp's) on `client` for `name`, waiting at most
    /// `timeout_ms` (0: 12 s), with `/etc/hosts` as it is now: [`Resolver::local`], then on a
    /// miss [`Resolver::query`].
    pub fn resolve(
        &mut self,
        app: u64,
        client: ClientRef,
        name: &str,
        timeout_ms: u32,
        hosts: &Hosts,
        now: u64,
    ) -> Vec<Action> {
        match self.local(client, name, hosts, now) {
            Local::Answered(acts) => acts,
            Local::Miss(miss) => self.query(app, miss, timeout_ms, now),
        }
    }

    /// The answer to a request on `client` for `name` that needs no server: from the name
    /// rules (`INVALID`), `localhost` and dotted-quad names, `/etc/hosts` as it is now, or the
    /// cache. Nothing here touches the server list, so the program asks `netd` for a fresh one
    /// ([`Resolver::take_servers_needed`]) only on a [`Local::Miss`], and a local answer never
    /// waits on `netd`.
    pub fn local(&mut self, client: ClientRef, name: &str, hosts: &Hosts, now: u64) -> Local {
        let answer = |result| Local::Answered(vec![Action::Answer { client, result }]);
        let found = |addrs: Vec<Ipv4>, ttl_s| answer(Ok(Resolved { ttl_s, addrs }));
        let name = match normalize(name) {
            Ok(name) => name,
            Err(status) => return answer(Err(status)),
        };
        if is_localhost(&name) {
            return found(vec![LOCALHOST], BUILTIN_TTL_S);
        }
        if let Some(addr) = dotted_quad(&name) {
            return found(vec![addr], BUILTIN_TTL_S);
        }
        if let Some(addrs) = hosts.lookup(&name) {
            return found(addrs, HOSTS_TTL_S);
        }
        match self.cache.get(&name, now) {
            Some(Cached::Found { addrs, ttl_s }) => found(addrs, ttl_s),
            Some(Cached::Missing) => answer(Err(NOT_FOUND)),
            None => Local::Miss(Miss { client, name }),
        }
    }

    /// A request [`Resolver::local`] could not answer, from `app` (the stamp's), waiting at
    /// most `timeout_ms` (0: 12 s): with no server known, `UNAVAILABLE` at once; past the
    /// app's or the total share of outstanding queries, `BUSY`; otherwise a query goes out.
    pub fn query(&mut self, app: u64, miss: Miss, timeout_ms: u32, now: u64) -> Vec<Action> {
        let Miss { client, name } = miss;
        let mut acts = Vec::new();
        self.ask_if_stale(now, &mut acts);
        if self.servers.is_empty() {
            acts.push(Action::Answer {
                client,
                result: Err(UNAVAILABLE),
            });
            return acts;
        }
        let qid = match self.limits.start(app) {
            Ok(qid) => qid,
            Err(status) => {
                acts.push(Action::Answer {
                    client,
                    result: Err(status),
                });
                return acts;
            }
        };
        let timeout_ms = match timeout_ms {
            0 => TIMEOUT_DEFAULT_MS,
            t => t.min(TIMEOUT_MAX_MS),
        };
        self.queries.insert(
            qid,
            Query {
                client,
                name,
                deadline: now.saturating_add(u64::from(timeout_ms) * NS_PER_MS),
                servers: self.servers.clone(),
                attempt: 0,
                current: None,
                last_id: None,
            },
        );
        self.start_try(qid, now, &mut acts);
        acts
    }

    /// `netd`'s DNS servers, interfaces in order; the first [`SERVERS_MAX`] are kept. Queries
    /// already going keep the list they started with.
    pub fn servers(&mut self, mut list: Vec<Ipv4>, now: u64) {
        list.truncate(SERVERS_MAX);
        self.servers = list;
        self.servers_at = Some(now);
    }

    /// `bytes` arrived on `try_id`'s socket from `from`.
    pub fn reply(
        &mut self,
        try_id: TryId,
        from: (Ipv4, u16),
        bytes: &[u8],
        now: u64,
    ) -> Vec<Action> {
        let mut acts = Vec::new();
        let found = self
            .tries
            .get(&try_id)
            .and_then(|qid| Some((*qid, self.queries.get(qid)?)))
            .and_then(|(qid, q)| Some((qid, q, q.current.as_ref().filter(|t| t.id == try_id)?)));
        let Some((qid, q, t)) = found else {
            self.drop_reply(Dropped::Late, &mut acts);
            return acts;
        };
        if from != (t.server, wire::PORT) {
            self.drop_reply(Dropped::WrongPeer, &mut acts);
            return acts;
        }
        match wire::answer(bytes, t.dns_id, &q.name) {
            Err(why) => self.drop_reply(Dropped::Reply(why), &mut acts),
            Ok(Answer::Found { addrs, ttl_s }) => {
                let ttl_s = clamp_ttl(ttl_s);
                let name = q.name.clone();
                self.cache.put_found(&name, addrs.clone(), ttl_s, now);
                self.finish(qid, Ok(Resolved { ttl_s, addrs }), &mut acts);
            }
            Ok(Answer::NoSuchName) => {
                let name = q.name.clone();
                self.cache.put_missing(&name, now);
                self.finish(qid, Err(NOT_FOUND), &mut acts);
            }
            Ok(Answer::Failed) => self.advance(qid, now, &mut acts),
        }
        acts
    }

    /// The client connection `conn` closed: its queries end, their sockets close and their
    /// slots are freed; no one is answered.
    pub fn client_gone(&mut self, conn: u64, _now: u64) -> Vec<Action> {
        let mut acts = Vec::new();
        let gone: Vec<QueryId> = self
            .queries
            .iter()
            .filter(|(_, q)| q.client.conn == conn)
            .map(|(qid, _)| *qid)
            .collect();
        for qid in gone {
            self.end_try(qid, &mut acts);
            self.queries.remove(&qid);
            self.limits.end(qid);
        }
        acts
    }

    /// The time is `now`: tries that ran out move on, queries past their deadline or out of
    /// tries end as `TIMED_OUT`.
    pub fn tick(&mut self, now: u64) -> Vec<Action> {
        let mut acts = Vec::new();
        let qids: Vec<QueryId> = self.queries.keys().copied().collect();
        for qid in qids {
            let Some(q) = self.queries.get(&qid) else {
                continue;
            };
            if now >= q.deadline {
                self.finish(qid, Err(from_error(Error::TimedOut)), &mut acts);
            } else if q.current.as_ref().is_none_or(|t| now >= t.ends) {
                self.advance(qid, now, &mut acts);
            }
        }
        acts
    }

    /// When [`Resolver::tick`] next has something to do.
    pub fn next_wake(&self) -> Option<u64> {
        self.queries
            .values()
            .map(|q| q.current.as_ref().map_or(q.deadline, |t| t.ends))
            .min()
    }

    /// `netd` is gone: every pending query ends `UNAVAILABLE` and the server list is
    /// forgotten until `netd` reports it again (decision 9).
    pub fn netd_gone(&mut self, _now: u64) -> Vec<Action> {
        let mut acts = Vec::new();
        let qids: Vec<QueryId> = self.queries.keys().copied().collect();
        for qid in qids {
            self.finish(qid, Err(UNAVAILABLE), &mut acts);
        }
        self.servers.clear();
        self.servers_at = None;
        self.asked_at = None;
        acts
    }

    /// Whether the program should ask `netd` for its servers now, before it hands the
    /// resolver a [`Local::Miss`] ([`Resolver::query`]), so that the request is answered from
    /// a fresh list: the list is unknown, empty and not asked or reported within
    /// [`SERVERS_EMPTY_NS`], or older than [`SERVERS_STALE_NS`]. When it says yes it counts as
    /// asked at `now`, so neither a second call nor the request's own [`Action::AskServers`]
    /// asks again; the program asks at once and hands the answer to [`Resolver::servers`].
    pub fn take_servers_needed(&mut self, now: u64) -> bool {
        if !self.servers_stale(now) {
            return false;
        }
        self.asked_at = Some(now);
        true
    }

    /// How many queries are outstanding.
    pub fn outstanding(&self) -> usize {
        self.queries.len()
    }

    /// How many replies have been dropped.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Whether the list should be asked again: not known; empty and neither reported nor
    /// asked within [`SERVERS_EMPTY_NS`]; or neither within [`SERVERS_STALE_NS`].
    fn servers_stale(&self, now: u64) -> bool {
        let wait = if self.servers.is_empty() {
            SERVERS_EMPTY_NS
        } else {
            SERVERS_STALE_NS
        };
        let last = self.servers_at.max(self.asked_at);
        last.is_none_or(|t| now.saturating_sub(t) >= wait)
    }

    /// Asks `netd` for its servers if the list is stale ([`Resolver::servers_stale`]).
    fn ask_if_stale(&mut self, now: u64, acts: &mut Vec<Action>) {
        if self.servers_stale(now) {
            self.asked_at = Some(now);
            acts.push(Action::AskServers);
        }
    }

    /// The next value of the xorshift64* generator.
    fn random(&mut self) -> u64 {
        let mut x = self.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// Opens the query's next try, or ends it `TIMED_OUT` if it has none left.
    fn start_try(&mut self, qid: QueryId, now: u64, acts: &mut Vec<Action>) {
        let Some(q) = self.queries.get(&qid) else {
            return;
        };
        if q.attempt >= ROUNDS * q.servers.len() || now >= q.deadline {
            self.finish(qid, Err(from_error(Error::TimedOut)), acts);
            return;
        }
        let last_id = q.last_id;
        let dns_id = loop {
            let id = (self.random() >> 48) as u16;
            if Some(id) != last_id {
                break id;
            }
        };
        self.next_try += 1;
        let try_id = TryId(self.next_try);
        let q = self.queries.get_mut(&qid).expect("looked up above");
        let server = q.servers[q.attempt % q.servers.len()];
        q.current = Some(Try {
            id: try_id,
            server,
            dns_id,
            ends: now.saturating_add(TRY_NS).min(q.deadline),
        });
        q.last_id = Some(dns_id);
        self.tries.insert(try_id, qid);
        acts.push(Action::Open {
            try_id,
            server,
            bytes: wire::query(dns_id, &q.name),
        });
    }

    /// The current try ended with no answer (it ran out, or the server failed): the next.
    fn advance(&mut self, qid: QueryId, now: u64, acts: &mut Vec<Action>) {
        self.end_try(qid, acts);
        let Some(q) = self.queries.get_mut(&qid) else {
            return;
        };
        q.attempt += 1;
        if q.attempt.is_multiple_of(q.servers.len()) {
            // A round with no answer: the list may have changed (decision 8).
            self.ask_if_stale(now, acts);
        }
        self.start_try(qid, now, acts);
    }

    /// Closes the query's current try's socket, if it has one.
    fn end_try(&mut self, qid: QueryId, acts: &mut Vec<Action>) {
        if let Some(t) = self.queries.get_mut(&qid).and_then(|q| q.current.take()) {
            self.tries.remove(&t.id);
            acts.push(Action::Close { try_id: t.id });
        }
    }

    /// Ends the query with `result`: its socket closed, its slot freed, its client answered.
    fn finish(&mut self, qid: QueryId, result: Result<Resolved, Status>, acts: &mut Vec<Action>) {
        self.end_try(qid, acts);
        if let Some(q) = self.queries.remove(&qid) {
            self.limits.end(qid);
            acts.push(Action::Answer {
                client: q.client,
                result,
            });
        }
    }

    fn drop_reply(&mut self, why: Dropped, acts: &mut Vec<Action>) {
        self.dropped += 1;
        acts.push(Action::Dropped { why });
    }
}
