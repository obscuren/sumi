//! Parked `ALERT` waits, one per connection, for the service to answer
//! once [`Alerts`] has something new. Generic over the reply token the
//! service needs (a transaction id, say) and keyed by an opaque
//! connection id, so it is host-tested without a channel. A wait is
//! parked only by [`Waiters::wait`], which answers it first, so nothing
//! parks a wait that could have been answered.
use super::{AlertAnswer, Alerts, Audience};
use alloc::vec::Vec;
use sumi_proto::kura::{Wait, Wake};

#[derive(Debug)]
struct Parked<T> {
    conn: u64,
    uid: u32,
    audience: Audience,
    wait: Wait,
    token: T,
}

/// A wait [`Waiters::ready`] answered: send `wake` on `conn` with `token`.
#[derive(Debug, Eq, PartialEq)]
pub struct Woken<T> {
    pub conn: u64,
    pub token: T,
    pub wake: Wake,
}

/// What [`Waiters::wait`] did with a wait.
#[derive(Debug, Eq, PartialEq)]
pub enum Waited<T> {
    /// Answer now with `Wake`, using the token.
    Now(Wake, T),
    /// Nothing new: kept until [`Waiters::ready`] answers it.
    Parked,
    /// The connection already waits, or the uid has its cap parked:
    /// answer `BUSY` with the token.
    Busy(T),
}

#[derive(Debug)]
pub struct Waiters<T> {
    parked: Vec<Parked<T>>,
    per_uid: usize,
}

impl<T> Waiters<T> {
    /// At most one parked wait per connection and `per_uid` per uid.
    pub fn new(per_uid: usize) -> Self {
        Self {
            parked: Vec::new(),
            per_uid,
        }
    }

    /// `wait` from `uid` in `audience` on `conn`: answered now if
    /// `alerts` can, else parked, else busy.
    pub fn wait(
        &mut self,
        alerts: &Alerts,
        audience: Audience,
        conn: u64,
        uid: u32,
        wait: Wait,
        token: T,
    ) -> Waited<T> {
        if let AlertAnswer::Now(wake) = alerts.answer(&wait, uid, audience) {
            return Waited::Now(wake, token);
        }
        if self.parked.iter().any(|p| p.conn == conn) || self.parked_for(uid) >= self.per_uid {
            return Waited::Busy(token);
        }
        self.parked.push(Parked {
            conn,
            uid,
            audience,
            wait,
            token,
        });
        Waited::Parked
    }

    /// The connection closed: forget its wait, if any.
    pub fn close(&mut self, conn: u64) -> Option<T> {
        let i = self.parked.iter().position(|p| p.conn == conn)?;
        Some(self.parked.swap_remove(i).token)
    }

    /// How many waits `uid` has parked.
    pub fn parked_for(&self, uid: u32) -> usize {
        self.parked.iter().filter(|p| p.uid == uid).count()
    }

    pub fn len(&self) -> usize {
        self.parked.len()
    }

    pub fn is_empty(&self) -> bool {
        self.parked.is_empty()
    }

    /// Every wait `alerts` can answer now, removed, with its answer, each
    /// in its own audience. Call it whenever [`Alerts::changes`] moved,
    /// checked after both the health turn (owner bumps) and
    /// [`Alerts::observe_state`] or [`Alerts::fail`] (alerts).
    pub fn ready(&mut self, alerts: &Alerts) -> Vec<Woken<T>> {
        let mut out = Vec::new();
        for p in core::mem::take(&mut self.parked) {
            match alerts.answer(&p.wait, p.uid, p.audience) {
                AlertAnswer::Now(wake) => out.push(Woken {
                    conn: p.conn,
                    token: p.token,
                    wake,
                }),
                AlertAnswer::Park => self.parked.push(p),
            }
        }
        out
    }
}
