use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

thread_local! { static OBSERVER: RefCell<Option<Weak<Cell<bool>>>> = const { RefCell::new(None) }; }

pub(crate) fn track<T>(dirty: &Rc<Cell<bool>>, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<Weak<Cell<bool>>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            OBSERVER.set(self.0.take());
        }
    }
    let _guard = Restore(OBSERVER.replace(Some(Rc::downgrade(dirty))));
    f()
}
struct Inner<T> {
    value: RefCell<T>,
    listeners: RefCell<Vec<Weak<Cell<bool>>>>,
}
#[derive(Clone)]
pub struct State<T>(Rc<Inner<T>>);
#[derive(Clone)]
pub struct Binding<T>(pub(crate) State<T>);
impl<T: Clone> State<T> {
    pub fn new(value: T) -> Self {
        Self(Rc::new(Inner {
            value: RefCell::new(value),
            listeners: RefCell::default(),
        }))
    }
    pub fn binding(&self) -> Binding<T> {
        Binding(self.clone())
    }
    pub fn get(&self) -> T {
        OBSERVER.with_borrow(|slot| {
            if let Some(token) = slot {
                let mut list = self.0.listeners.borrow_mut();
                list.retain(|l| l.strong_count() > 0);
                if !list.iter().any(|l| l.ptr_eq(token)) {
                    list.push(token.clone())
                }
            }
        });
        self.0.value.borrow().clone()
    }
    pub fn set(&self, value: T)
    where
        T: PartialEq,
    {
        if *self.0.value.borrow() == value {
            return;
        }
        self.0.value.replace(value);
        self.0.listeners.borrow_mut().retain(|l| {
            if let Some(d) = l.upgrade() {
                d.set(true);
                true
            } else {
                false
            }
        });
    }
}
impl<T: Clone> Binding<T> {
    pub fn get(&self) -> T {
        self.0.get()
    }
    pub fn set(&self, value: T)
    where
        T: PartialEq,
    {
        self.0.set(value)
    }
    pub(crate) fn same(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0.0, &other.0.0)
    }
}
/// Whether two views have the same state, or both none.
pub(crate) fn same<T: Clone>(a: &Option<Binding<T>>, b: &Option<Binding<T>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.same(b),
        (None, None) => true,
        _ => false,
    }
}
