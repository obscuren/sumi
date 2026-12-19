//! Parked `ALERT` waits, one per connection, for the service to answer
//! once [`Alerts`] has something new. Generic over the reply token the
//! service needs (a transaction id, say) and keyed by an opaque
//! connection id, so it is host-tested without a channel.
use super::{AlertAnswer, Alerts};
use alloc::vec::Vec;
use sumi_proto::kura::{Wait, Wake};

#[derive(Debug)]
struct Parked<T> {
    conn: u64,
    uid: u32,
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

#[derive(Debug)]
pub struct Waiters<T> {
    parked: Vec<Parked<T>>,
}

impl<T> Default for Waiters<T> {
    fn default() -> Self {
        Self { parked: Vec::new() }
    }
}

impl<T> Waiters<T> {
    /// Keep `wait` from `uid` on `conn` until it can be answered. A
    /// connection already waiting gets its token back: answer `BUSY`.
    pub fn park(&mut self, conn: u64, uid: u32, wait: Wait, token: T) -> Result<(), T> {
        if self.parked.iter().any(|p| p.conn == conn) {
            return Err(token);
        }
        self.parked.push(Parked {
            conn,
            uid,
            wait,
            token,
        });
        Ok(())
    }

    /// The connection closed: forget its wait, if any.
    pub fn close(&mut self, conn: u64) -> Option<T> {
        let i = self.parked.iter().position(|p| p.conn == conn)?;
        Some(self.parked.swap_remove(i).token)
    }

    pub fn len(&self) -> usize {
        self.parked.len()
    }

    pub fn is_empty(&self) -> bool {
        self.parked.is_empty()
    }

    /// Every wait `alerts` can answer now, removed, with its answer.
    /// Call it whenever [`Alerts::changes`] moved, checked after both the
    /// health turn (owner bumps) and [`Alerts::observe_state`] or
    /// [`Alerts::fail`] (alerts).
    pub fn ready(&mut self, alerts: &Alerts) -> Vec<Woken<T>> {
        let mut out = Vec::new();
        for p in core::mem::take(&mut self.parked) {
            match alerts.answer(&p.wait, p.uid) {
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
