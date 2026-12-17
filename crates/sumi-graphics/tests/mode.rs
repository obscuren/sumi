use std::{cell::Cell, rc::Rc};

use sumi_graphics::image::{CPU_WRITE, Format, Image, TRANSFER};
use sumi_graphics::mode::{Configuration, Mode, Output};
use sumi_graphics::present::Error;

const NORMAL: Mode = Mode {
    width: 1280,
    height: 800,
    refresh_millihz: None,
};
const SMALL: Mode = Mode {
    width: 640,
    height: 480,
    refresh_millihz: None,
};
const HD: Mode = Mode {
    width: 1920,
    height: 1200,
    refresh_millihz: None,
};
const MODES: &[Mode] = &[NORMAL, SMALL, HD];
const START: Configuration = Configuration {
    output: 0,
    connection: 9,
    generation: 1,
    mode: NORMAL,
};

#[test]
fn unplug_during_activation_invalidates_the_connection_and_preserves_the_other_head() {
    let primary = Output::new(START, ()).unwrap();
    let second = Configuration { output: 1, ..START };
    let mut display = Output::new(second, ()).unwrap();
    assert_eq!(display.test(second, SMALL, &[NORMAL]), Err(Error::Invalid));
    display.test(second, SMALL, MODES).unwrap();
    assert!(display.accepting());
    let change = display.prepare(second, SMALL, MODES, |_| Ok(())).unwrap();
    assert_eq!(display.commit(change), Err(Error::Invalid));
    display.drained(change).unwrap();
    assert_eq!(display.unplug(0, 9), Err(Error::Invalid));
    assert_eq!(display.unplug(1, 8), Err(Error::Invalid));
    display.unplug(1, 9).unwrap();
    assert_eq!(display.commit(change), Err(Error::Lost));
    assert_eq!(display.active(), None);
    assert!(!display.accepting());
    assert_eq!(primary.active(), Some((START, &())));
    assert!(primary.accepting());
    let reconnected = Configuration {
        connection: 10,
        ..second
    };
    let mut display = Output::new(reconnected, ()).unwrap();
    let next = display
        .prepare(reconnected, SMALL, MODES, |_| Ok(()))
        .unwrap();
    display.drained(next).unwrap();
    assert_eq!(display.commit(change), Err(Error::Invalid));
    display.commit(next).unwrap();
}

#[test]
fn exhausted_configuration_numbers_never_wrap_or_allocate() {
    let last = Configuration {
        generation: u64::MAX,
        ..START
    };
    let mut display = Output::new(last, ()).unwrap();
    assert_eq!(
        display.prepare(last, HD, MODES, |_| panic!()),
        Err(Error::Exhausted)
    );
    assert_eq!(display.active(), Some((last, &())));
    assert!(display.accepting());
}

#[test]
fn malformed_advertised_modes_cannot_freeze_or_allocate() {
    let mut display = Output::new(START, ()).unwrap();
    for bad in [
        Mode {
            height: 0,
            ..NORMAL
        },
        Mode {
            width: u32::MAX,
            ..NORMAL
        },
    ] {
        assert_eq!(
            display.prepare(START, bad, &[bad], |_| panic!()),
            Err(Error::Invalid)
        );
        assert!(display.accepting());
    }
}

// The fake device charges pages only once per backing. Queued handles,
// mappings and pins retain the charge independently of the creator.
#[derive(Default)]
struct Ledger {
    pages: Cell<u64>,
    allocations: Cell<usize>,
}

struct Backing<'a>(&'a Ledger, u64);
type Slot<'a> = [Rc<Backing<'a>>; 5];

impl Drop for Backing<'_> {
    fn drop(&mut self) {
        self.0.pages.set(self.0.pages.get() - self.1);
        self.0.allocations.set(self.0.allocations.get() - 1);
    }
}

impl Ledger {
    fn allocate(&self, mode: Mode, fail: usize) -> Result<Vec<Slot<'_>>, Error> {
        let pitch = if mode == HD { 2048 } else { mode.width };
        let image = Image::linear(
            mode.width,
            mode.height,
            pitch,
            Format::Bgrx,
            CPU_WRITE | TRANSFER,
        )
        .unwrap();
        let pages = image.linear_bytes().unwrap().div_ceil(4096);
        let mut slots = vec![];
        let mut operation = 0;
        let mut check = || {
            operation += 1;
            if operation == fail {
                Err(Error::Busy)
            } else {
                Ok(())
            }
        };
        for _ in 0..2 {
            check()?;
            let vmo = Rc::new(Backing(self, pages));
            self.pages.set(self.pages.get() + pages);
            self.allocations.set(self.allocations.get() + 1);
            check()?;
            let writer = Rc::clone(&vmo);
            check()?;
            let queued = writer;
            check()?;
            let mapping = Rc::clone(&queued);
            drop(queued);
            check()?;
            let import = Rc::clone(&vmo);
            check()?;
            let pin = Rc::clone(&import);
            check()?;
            let attached = Rc::clone(&pin);
            slots.push([attached, pin, import, mapping, vmo]);
        }
        Ok(slots)
    }
}

#[test]
fn allocation_failure_and_rejected_commit_keep_the_old_mode_usable() {
    let ledger = Ledger::default();
    let mut display = Output::new(START, ledger.allocate(NORMAL, usize::MAX).unwrap()).unwrap();
    for fail in 1..=14 {
        assert_eq!(
            display.prepare(START, HD, MODES, |_| ledger.allocate(HD, fail)),
            Err(Error::Busy)
        );
        assert_eq!(display.active().unwrap().0, START);
        assert!(display.accepting());
        assert_eq!(ledger.pages.get(), 2000);
        assert_eq!(ledger.allocations.get(), 2);
    }
    let failed = display
        .prepare(START, HD, MODES, |_| ledger.allocate(HD, usize::MAX))
        .unwrap();
    assert_eq!(ledger.pages.get(), 2000 + 4800);
    assert_eq!(failed.generation, START.generation + 15);
    for slot in display.drained(failed).unwrap() {
        assert_eq!(Rc::strong_count(&slot[0]), slot.len());
    }
    drop(display.rollback(failed).unwrap());
    assert_eq!(ledger.pages.get(), 2000);
    assert!(display.accepting());
    let next = display
        .prepare(START, HD, MODES, |_| ledger.allocate(HD, usize::MAX))
        .unwrap();
    display.drained(next).unwrap();
    assert_eq!(display.commit(failed), Err(Error::Invalid));
    display.commit(next).unwrap();
    assert_eq!(display.active().unwrap().0, next);
    assert!(!display.accepting());
    assert!(display.repainted(failed).is_err());
    assert_eq!(ledger.pages.get(), 6800);
    drop(display.repainted(next).unwrap());
    assert!(display.accepting());
    assert_eq!(ledger.pages.get(), 4800);
    drop(display);
    assert_eq!(ledger.allocations.get(), 0);
    assert_eq!(ledger.pages.get(), 0);
}

#[test]
fn repeated_resize_and_driver_loss_return_resources_to_baseline() {
    let ledger = Ledger::default();
    for connection in 1..=20 {
        let mut live = Configuration {
            connection,
            ..START
        };
        let mut display = Output::new(live, ledger.allocate(NORMAL, usize::MAX).unwrap()).unwrap();
        for mode in [SMALL, HD, NORMAL, HD, NORMAL] {
            let change = display
                .prepare(live, mode, MODES, |_| ledger.allocate(mode, usize::MAX))
                .unwrap();
            assert!(!display.accepting());
            assert_eq!(
                display.prepare(live, SMALL, MODES, |_| panic!()),
                Err(Error::Busy)
            );
            display.drained(change).unwrap();
            display.commit(change).unwrap();
            drop(display.repainted(change).unwrap());
            assert_eq!(
                display.prepare(live, SMALL, MODES, |_| panic!()),
                Err(Error::Invalid)
            );
            assert_eq!(ledger.allocations.get(), 2);
            live = change;
        }
        display.unplug(0, connection).unwrap();
        assert_eq!(ledger.pages.get(), 2000);
        // A separate reset acknowledgement lets the adapter drop the pool.
        drop(display);
        assert_eq!(ledger.pages.get(), 0);
        assert_eq!(ledger.allocations.get(), 0);
    }
}
