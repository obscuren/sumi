//! A stalled client cannot block the seat loop. A failed transfer still
//! owns the handle until a successful retry or teardown of this connection.
use std::collections::VecDeque;
use sumi_abi::Error;

const MAX: usize = 12;
const RETRY_NS: u64 = 20_000_000;
const LIMIT_NS: u64 = 2_000_000_000;
pub(super) struct Outbox<H> {
    pending: VecDeque<(Vec<u8>, Option<H>)>,
    blocked: Option<(u64, u64)>,
}
impl<H> Outbox<H> {
    pub fn new() -> Self {
        Self {
            pending: VecDeque::new(),
            blocked: None,
        }
    }
    #[cfg(target_os = "sumi")]
    pub fn usage(&self) -> (usize, usize) {
        (
            self.pending.len(),
            self.pending.iter().filter(|(_, h)| h.is_some()).count(),
        )
    }
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
    pub fn can_input(&self) -> bool {
        self.pending.len() < 4
    }
    pub fn can_admit(&self) -> bool {
        self.pending.len() < MAX - 5
    }
    pub fn deadline(&self) -> Option<u64> {
        self.blocked.map(|(_, d)| d)
    }
    pub fn push(&mut self, bytes: Vec<u8>, handle: Option<H>) -> Result<(), Error> {
        if self.pending.len() >= MAX {
            return Err(Error::NoMemory);
        }
        self.pending.push_back((bytes, handle));
        Ok(())
    }
    /// A successful send moves the handle into the receiving channel.
    pub fn flush(
        &mut self,
        now: u64,
        mut send: impl FnMut(&[u8], Option<&H>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        if self.deadline().is_some_and(|at| now < at) {
            return Ok(());
        }
        while let Some((bytes, h)) = self.pending.front() {
            match send(bytes, h.as_ref()) {
                Ok(()) => {
                    if let Some((_, Some(h))) = self.pending.pop_front() {
                        std::mem::forget(h);
                    }
                    self.blocked = None;
                }
                Err(Error::ShouldWait | Error::NoMemory) => {
                    let since = self.blocked.map_or(now, |v| v.0);
                    if now.saturating_sub(since) >= LIMIT_NS {
                        return Err(Error::TimedOut);
                    }
                    self.blocked = Some((since, now.saturating_add(RETRY_NS)));
                    return Ok(());
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    struct Token<'a>(&'a Cell<u32>);
    impl Drop for Token<'_> {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }
    #[test]
    fn blocked_transfer_retries_in_order_without_closing_moved_handle() {
        let closed = Cell::new(0);
        let mut q = Outbox::new();
        q.push(vec![1], Some(Token(&closed))).unwrap();
        q.push(vec![2], None).unwrap();
        q.flush(1, |_, _| Err(Error::ShouldWait)).unwrap();
        q.flush(RETRY_NS, |_, _| panic!()).unwrap();
        let mut order = vec![];
        q.flush(RETRY_NS + 1, |b, h| {
            order.push((b[0], h.is_some()));
            Ok(())
        })
        .unwrap();
        assert_eq!(order, [(1, true), (2, false)]);
        assert!(q.is_empty() && q.deadline().is_none());
        drop(q);
        assert_eq!(closed.get(), 0);
    }
    #[test]
    fn blocked_or_disconnected_peer_drops_all_unsent_handles() {
        for e in [Error::PeerClosed, Error::NoMemory] {
            let closed = Cell::new(0);
            let mut q = Outbox::new();
            for i in 0..MAX {
                assert_eq!(q.can_input(), i < 4);
                assert_eq!(q.can_admit(), i < 7);
                q.push(vec![], Some(Token(&closed))).unwrap();
            }
            assert_eq!(q.push(vec![], Some(Token(&closed))), Err(Error::NoMemory));
            assert_eq!(closed.get(), 1);
            if e == Error::NoMemory {
                q.flush(0, |_, _| Err(e)).unwrap();
                assert_eq!(q.flush(LIMIT_NS, |_, _| Err(e)), Err(Error::TimedOut));
            } else {
                assert_eq!(q.flush(0, |_, _| Err(e)), Err(e));
            }
            drop(q);
            assert_eq!(closed.get(), MAX as u32 + 1);
        }
    }
}
