//! Typed, thread-local observations. The owner keeps the subscription.
//! The centre itself owns neither the target nor a strong callback.
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::{Rc, Weak},
};
const LIMIT: usize = 64;
type Handler<T> = dyn Fn(&T, &Center<T>);
#[must_use = "dropping the subscription removes it"]
pub struct Subscription<T> {
    _listener: Rc<Handler<T>>,
}
pub struct Center<T> {
    listeners: RefCell<Vec<Weak<Handler<T>>>>,
    pending: RefCell<VecDeque<T>>,
    delivering: Cell<bool>,
    replaceable: bool,
}
impl<T> Default for Center<T> {
    fn default() -> Self {
        Self {
            listeners: Default::default(),
            pending: Default::default(),
            delivering: Cell::new(false),
            replaceable: false,
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
pub struct Full;
impl<T: 'static> Center<T> {
    /// Only for snapshots where the newest value fully replaces older values.
    pub fn latest() -> Self {
        Self {
            replaceable: true,
            ..Self::default()
        }
    }
    pub fn observe<U: 'static>(
        &self,
        target: &Rc<U>,
        callback: impl Fn(&U, &T, &Self) + 'static,
    ) -> Result<Subscription<T>, Full> {
        let mut list = self.listeners.borrow_mut();
        list.retain(|w| w.strong_count() != 0);
        if list.len() >= LIMIT {
            return Err(Full);
        }
        let target = Rc::downgrade(target);
        let listener: Rc<Handler<T>> = Rc::new(move |value, center| {
            if let Some(target) = target.upgrade() {
                callback(&target, value, center)
            }
        });
        list.push(Rc::downgrade(&listener));
        Ok(Subscription {
            _listener: listener,
        })
    }
    pub fn post(&self, value: T) -> Result<(), T> {
        let mut pending = self.pending.borrow_mut();
        if pending.len() >= LIMIT {
            return Err(value);
        }
        let replaced = if self.replaceable {
            pending.pop_back()
        } else {
            None
        };
        pending.push_back(value);
        drop(pending);
        drop(replaced);
        Ok(())
    }
    pub fn deliver_one(&self) -> bool {
        if self.delivering.replace(true) {
            return false;
        }
        struct Guard<'a>(&'a Cell<bool>);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.0.set(false)
            }
        }
        let _guard = Guard(&self.delivering);
        let Some(value) = self.pending.borrow_mut().pop_front() else {
            return false;
        };
        let list = self.listeners.borrow().clone();
        for entry in list {
            if let Some(callback) = entry.upgrade() {
                callback(&value, self)
            }
        }
        true
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn remove_add_and_repost_during_delivery() {
        #[derive(Default)]
        struct Target {
            seen: RefCell<Vec<i32>>,
            later: RefCell<Option<Subscription<i32>>>,
        }
        let c = Center::default();
        let state = Rc::new(Target::default());
        let _first = c
            .observe(&state, |s, v, c| {
                s.seen.borrow_mut().push(*v);
                if *v == 1 {
                    s.later.borrow_mut().take();
                    c.post(2).unwrap();
                    assert!(!c.deliver_one());
                }
            })
            .unwrap();
        let target = Rc::downgrade(&state);
        let _install = c
            .observe(&state, move |s, v, c| {
                if *v == 1 {
                    let target = target.upgrade().unwrap();
                    *s.later.borrow_mut() = Some(
                        c.observe(&target, |s, v, _| s.seen.borrow_mut().push(10 + *v))
                            .unwrap(),
                    );
                }
            })
            .unwrap();
        *state.later.borrow_mut() = Some(c.observe(&state, |_, _, _| panic!("removed")).unwrap());
        c.post(1).unwrap();
        assert!(c.deliver_one());
        assert_eq!(*state.seen.borrow(), [1]);
        assert!(c.deliver_one());
        assert_eq!(*state.seen.borrow(), [1, 2, 12]);
        assert!(!c.deliver_one());
    }
    #[test]
    fn targets_are_weak_and_queues_are_bounded() {
        let c = Center::default();
        let t = Rc::new(());
        let mut tokens = Vec::new();
        for i in 0..LIMIT {
            tokens.push(c.observe(&t, |_, _, _| panic!("target died")).unwrap());
            c.post(i).unwrap();
        }
        assert!(c.observe(&t, |_, _, _| {}).is_err());
        assert_eq!(c.post(777), Err(777));
        drop(t);
        assert!(c.deliver_one());
        drop(tokens);
        let new = Rc::new(Cell::new(0));
        let _observer = c.observe(&new, |s, v, _| s.set(*v)).unwrap();
        assert!(c.deliver_one());
        assert_eq!(new.get(), 1);
    }
    #[test]
    fn replaceable_state_keeps_only_the_last_snapshot() {
        let c = Center::latest();
        let seen = Rc::new(Cell::new(0));
        let _observer = c.observe(&seen, |s, v, _| s.set(*v)).unwrap();
        for n in 0..500 {
            c.post(n).unwrap()
        }
        assert!(c.deliver_one() && !c.deliver_one());
        assert_eq!(seen.get(), 499);
    }
}
