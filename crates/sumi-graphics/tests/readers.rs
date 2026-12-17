use sumi_graphics::image::Coherency;
use sumi_graphics::present::{Error, MAX_SLOTS, Outcome, Pool};
use sumi_graphics::timeline::{Point, Readers, Timeline};

#[test]
fn delayed_writes_precede_cache_handoff_and_every_reader_precedes_release() {
    let mut time = Timeline::new(23).unwrap();
    let ready = time.issue().unwrap();
    let mut lease = Readers::new(&time, Some(ready), Coherency::Explicit).unwrap();
    assert_eq!(lease.read(&mut time, || panic!()), Err(Error::Busy));
    time.complete(ready).unwrap();
    assert_eq!(lease.read(&mut time, || Err(Error::Lost)), Err(Error::Lost));
    let mut syncs = vec![];
    let copy = lease
        .read(&mut time, || {
            syncs.push("publish");
            Ok(())
        })
        .unwrap();
    let display = lease
        .read(&mut time, || panic!("duplicate handoff"))
        .unwrap();
    assert_eq!(copy.value, ready.value + 1);
    time.complete(display).unwrap();
    assert_eq!(lease.retire(&time, || panic!()), Err(Error::Busy));
    assert_eq!(lease.read(&mut time, || panic!()), Err(Error::Invalid));
    time.complete(copy).unwrap();
    assert_eq!(lease.retire(&time, || Err(Error::Lost)), Err(Error::Lost));
    lease
        .retire(&time, || {
            syncs.push("reclaim");
            Ok(())
        })
        .unwrap();
    assert_eq!(syncs, ["publish", "reclaim"]);
    assert_eq!(lease.retire(&time, || panic!()), Err(Error::Invalid));
}

#[test]
fn no_self_or_future_dependencies_and_no_cross_generation_waits() {
    let mut time = Timeline::new(2).unwrap();
    let ready = time.issue().unwrap();
    for bad in [
        Point { value: 0, ..ready },
        Point { value: 2, ..ready },
        Point { value: 3, ..ready },
        Point {
            generation: 1,
            ..ready
        },
    ] {
        assert!(matches!(
            Readers::new(&time, Some(bad), Coherency::Coherent),
            Err(Error::Invalid)
        ));
    }
    let mut cancelled = Readers::new(&time, Some(ready), Coherency::Explicit).unwrap();
    assert_eq!(cancelled.retire(&time, || panic!()), Err(Error::Busy));
    time.complete(ready).unwrap();
    let mut stale = Timeline::new(1).unwrap();
    assert_eq!(cancelled.retire(&stale, || panic!()), Err(Error::Invalid));
    cancelled
        .retire(&time, || panic!("no cache handoff on cancellation"))
        .unwrap();
    let mut immediate = Readers::new(&time, None, Coherency::Inaccessible).unwrap();
    assert_eq!(immediate.read(&mut stale, || panic!()), Err(Error::Invalid));
    let device_read = immediate.read(&mut time, || panic!("device-only")).unwrap();
    time.complete(device_read).unwrap();
    immediate.retire(&time, || panic!("device-only")).unwrap();
}

#[test]
fn a_full_timeline_defers_the_cache_handoff_until_credit_returns() {
    let mut time = Timeline::new(1).unwrap();
    let mut readers = Readers::new(&time, None, Coherency::Explicit).unwrap();
    let first = time.issue().unwrap();
    for _ in 1..64 {
        let next = time.issue().unwrap();
        time.complete(next).unwrap();
    }
    assert_eq!(
        readers.read(&mut time, || panic!("no credit")),
        Err(Error::Busy)
    );
    time.complete(first).unwrap();
    let read = readers.read(&mut time, || Ok(())).unwrap();
    assert_eq!(read.value, 65);
    time.complete(read).unwrap();
    readers.retire(&time, || Ok(())).unwrap();
}

#[test]
fn timeout_and_disconnect_quarantine_a_missing_fence() {
    const DEADLINE: u64 = 2_000_000_000;
    let mut pool = Pool::new(17, 2).unwrap();
    pool.advance(1).unwrap();
    let mut time = Timeline::new(71).unwrap();
    let mut active = Vec::new();
    for slot in 0..2 {
        let frame = pool.acquire(slot).unwrap();
        pool.offer(frame, slot).unwrap();
        pool.accept(frame).unwrap();
        let mut readers = Readers::new(&time, None, Coherency::Coherent).unwrap();
        let fence = readers.read(&mut time, || panic!()).unwrap();
        active.push((frame, readers, fence));
    }
    time.complete(active[1].2).unwrap();
    pool.advance(2).unwrap();
    let old = pool.feedback(active[1].0, Outcome::Committed).unwrap();
    assert!(!old.current);
    let mut lost = vec![];
    for now in [1, DEADLINE - 1, DEADLINE, DEADLINE + 1] {
        if now >= DEADLINE {
            pool.lose(|f, _| lost.push(f));
        }
        for (_, readers, _) in &mut active {
            assert_eq!(readers.retire(&time, || panic!()), Err(Error::Busy));
        }
        assert_eq!(pool.next_slot(), None);
        assert!(!pool.is_idle());
    }
    assert_eq!(lost, [active[0].0]);
    // Only confirmed device teardown can retire these old references.
    for (frame, _, _) in active {
        pool.release(frame).unwrap();
    }
    assert!(pool.is_idle());
    assert_eq!(pool.next_slot(), None);
}

fn permute(order: &mut [usize], offset: usize, visit: &mut impl FnMut(&[usize])) {
    if offset == order.len() {
        visit(order);
    }
    for i in offset..order.len() {
        order.swap(offset, i);
        permute(order, offset + 1, visit);
        order.swap(offset, i);
    }
}

#[test]
fn all_reader_and_feedback_orders_with_a_switch_at_every_cut() {
    for slots in 1..=MAX_SLOTS {
        let mut order: Vec<_> = (0..2 * slots).collect();
        permute(&mut order, 0, &mut |order| {
            for cut in 0..=order.len() {
                let mut time = Timeline::new(1).unwrap();
                let mut pool = Pool::new(2, slots).unwrap();
                pool.advance(1).unwrap();
                let mut frames = vec![];
                for slot in 0..slots as u8 {
                    let frame = pool.acquire(slot).unwrap();
                    pool.offer(frame, slot).unwrap();
                    pool.accept(frame).unwrap();
                    assert_eq!(pool.accept(frame), Err(Error::Invalid));
                    let mut lease = Readers::new(&time, None, Coherency::Coherent).unwrap();
                    let fence = lease.read(&mut time, || panic!()).unwrap();
                    frames.push((frame, lease, fence));
                }
                let mut done = [false; MAX_SLOTS];
                let mut latest = 0;
                let mut released = 0;
                for (i, &event) in order.iter().enumerate() {
                    if i == cut {
                        pool.advance(2).unwrap();
                    }
                    let slot = event / 2;
                    let (frame, _, point) = frames[slot];
                    if event % 2 == 0 {
                        time.complete(point).unwrap();
                        assert_eq!(time.complete(point), Err(Error::Invalid));
                        done[slot] = true;
                    } else {
                        let event = pool.feedback(frame, Outcome::Committed).unwrap();
                        assert_eq!(event.data, slot as u8);
                        assert_eq!(event.current, i < cut && frame.submission > latest);
                        latest = latest.max(frame.submission);
                        assert_eq!(
                            pool.feedback(frame, Outcome::Committed),
                            Err(Error::Invalid)
                        );
                    }
                    for (n, (frame, lease, _)) in frames.iter_mut().enumerate().skip(released) {
                        if !done[..=n].iter().all(|d| *d) {
                            assert_eq!(lease.retire(&time, || panic!()), Err(Error::Busy));
                            assert!(!pool.writable(frame.slot));
                            continue;
                        }
                        lease.retire(&time, || panic!()).unwrap();
                        pool.release(*frame).unwrap();
                        assert_eq!(pool.release(*frame), Err(Error::Invalid));
                        released += 1;
                    }
                }
                assert!(pool.is_idle());
                assert_eq!(pool.next_slot(), Some(0));
            }
        });
    }
}
