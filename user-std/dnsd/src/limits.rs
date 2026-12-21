//! Outstanding queries (phase 11 spec §5.5; milestone 3 plan, decision 5): at most
//! [`QUERIES_PER_APP`] per app and [`QUERIES_TOTAL`] in all; past either, `BUSY`. Counted by
//! the stamp's app, never by uid. The total stays below `dnsd`'s own 64 sockets in `netd`, so
//! `dnsd`'s socket count is bounded by this limit, never by `netd`'s.

use std::collections::HashMap;

use sumi_proto::{BUSY, Status};

/// The most queries one app may have outstanding.
pub const QUERIES_PER_APP: usize = 8;
/// The most queries outstanding in all.
pub const QUERIES_TOTAL: usize = 32;

/// An outstanding query's id; never reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct QueryId(pub u64);

/// The outstanding queries and each app's count.
#[derive(Debug, Default)]
pub struct Queries {
    next: u64,
    queries: HashMap<QueryId, u64>,
    apps: HashMap<u64, usize>,
}

impl Queries {
    pub fn new() -> Queries {
        Queries::default()
    }

    /// Starts a query for `app`, or `BUSY` past its share or the total.
    pub fn start(&mut self, app: u64) -> Result<QueryId, Status> {
        let mine = self.apps.get(&app).copied().unwrap_or(0);
        if mine >= QUERIES_PER_APP || self.queries.len() >= QUERIES_TOTAL {
            return Err(BUSY);
        }
        self.next += 1;
        let id = QueryId(self.next);
        self.queries.insert(id, app);
        *self.apps.entry(app).or_insert(0) += 1;
        Ok(id)
    }

    /// Ends a query and frees its slot; an id already ended is ignored.
    pub fn end(&mut self, id: QueryId) {
        let Some(app) = self.queries.remove(&id) else {
            return;
        };
        if let Some(n) = self.apps.get_mut(&app) {
            *n -= 1;
            if *n == 0 {
                self.apps.remove(&app);
            }
        }
    }

    /// How many queries are outstanding.
    pub fn outstanding(&self) -> usize {
        self.queries.len()
    }
}
