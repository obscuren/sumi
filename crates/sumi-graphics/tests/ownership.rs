use sumi_graphics::present::{Error, Frame, MAX_SLOTS, Outcome, Pool};

fn send(pool: &mut Pool<u64>, slot: u8) -> Frame {
    let frame = pool.acquire(slot).unwrap();
    pool.offer(frame, frame.submission).unwrap();
    pool.accept(frame).unwrap();
    frame
}

#[test]
fn send_failure_is_distinct_from_a_missing_reply() {
    assert!(Pool::<()>::new(0, 1).is_err());
    assert!(Pool::<()>::new(1, MAX_SLOTS + 1).is_err());
    let mut pool = Pool::new(1, 2).unwrap();
    assert_eq!(pool.next_slot(), None);
    pool.advance(1).unwrap();
    let writing = pool.acquire(0).unwrap();
    assert_eq!(pool.accept(writing), Err(Error::Invalid));
    assert_eq!(pool.refuse(writing), Ok(None));
    let offer = pool.acquire(0).unwrap();
    pool.offer(offer, 5).unwrap();
    assert_eq!(pool.release(offer), Err(Error::Invalid));
    assert_eq!(pool.refuse(offer), Ok(Some(5)));
    let owned = send(&mut pool, 0);
    assert_eq!(pool.refuse(owned), Err(Error::Invalid));
    pool.advance(2).unwrap();
    assert!(pool.latest().is_none());
    assert!(!pool.feedback(owned, Outcome::Skipped).unwrap().current);
    assert_eq!(pool.acquire(0), Err(Error::Busy));
    pool.release(owned).unwrap();
    assert!(pool.is_idle());
}

#[test]
fn device_loss_reports_waiters_once_and_quarantines_all_readers() {
    let mut pool = Pool::new(7, 3).unwrap();
    pool.advance(3).unwrap();
    let held = send(&mut pool, 0);
    let copied = send(&mut pool, 1);
    pool.release(copied).unwrap();
    let offered = pool.acquire(2).unwrap();
    pool.offer(offered, 3).unwrap();
    pool.feedback(held, Outcome::Committed).unwrap();
    let mut lost = vec![];
    pool.lose(|f, value| lost.push((f, value)));
    assert_eq!(lost, [(copied, 2), (offered, 3)]);
    pool.lose(|_, _| panic!("duplicate loss"));
    assert_eq!(pool.acquire(1), Err(Error::Lost));
    assert_eq!(pool.advance(4), Err(Error::Lost));
    pool.release(held).unwrap();
    assert!(!pool.is_idle());
    pool.release(offered).unwrap();
    assert!(pool.is_idle());
    let mut next = Pool::new(8, 2).unwrap();
    next.advance(3).unwrap();
    send(&mut next, 0);
    assert_eq!(next.release(held), Err(Error::Invalid));
    assert_eq!(next.feedback(held, Outcome::Committed), Err(Error::Invalid));
    assert!(!next.writable(0));
}

#[test]
fn disconnect_at_every_phase_resolves_each_obligation_once() {
    for phase in 0..=5 {
        let mut pool = Pool::new(1, 1).unwrap();
        pool.advance(1).unwrap();
        let frame = pool.acquire(0).unwrap();
        if phase >= 1 {
            pool.offer(frame, 7).unwrap();
        }
        if phase >= 2 {
            pool.accept(frame).unwrap();
        }
        if phase == 3 || phase == 5 {
            pool.release(frame).unwrap();
        }
        if phase >= 4 {
            pool.feedback(frame, Outcome::Committed).unwrap();
        }
        let mut notifications = vec![];
        pool.lose(|f, value| notifications.push((f, value)));
        pool.lose(|_, _| panic!("duplicate notification"));
        if (1..=3).contains(&phase) {
            assert_eq!(notifications, [(frame, 7)]);
        } else {
            assert!(notifications.is_empty());
        }
        assert_eq!(pool.next_slot(), None);
        if matches!(phase, 1 | 2 | 4) {
            assert!(!pool.is_idle());
            pool.release(frame).unwrap();
        }
        assert!(pool.is_idle());
    }
}

#[test]
fn compare_with_an_independent_reader_and_waiter_model() {
    for slots in 1..=MAX_SLOTS {
        let mut pool = Pool::new(3, slots).unwrap();
        let mut epoch = 1;
        pool.advance(epoch).unwrap();
        let mut readers = Vec::<Frame>::new();
        let mut waiters = Vec::<Frame>::new();
        let mut resolved = 0;
        let mut seed = 0xab183ef7_u32;
        for _ in 0..100_000 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let index = (seed >> 8) as usize;
            match seed & 15 {
                0 => {
                    epoch += 1;
                    pool.advance(epoch).unwrap();
                }
                1..=5 if !readers.is_empty() => {
                    let frame = readers.swap_remove(index % readers.len());
                    pool.release(frame).unwrap();
                    assert_eq!(pool.release(frame), Err(Error::Invalid));
                }
                6..=10 if !waiters.is_empty() => {
                    let frame = waiters.swap_remove(index % waiters.len());
                    let result = if seed & 128 == 0 {
                        Outcome::Skipped
                    } else {
                        Outcome::Committed
                    };
                    let event = pool.feedback(frame, result).unwrap();
                    assert_eq!(event.data, frame.submission);
                    assert_eq!(
                        event.current,
                        frame.epoch == epoch && frame.submission > resolved
                    );
                    if event.current {
                        resolved = frame.submission;
                    }
                    assert_eq!(pool.feedback(frame, result), Err(Error::Invalid));
                }
                _ => {
                    if let Some(slot) = pool.next_slot() {
                        let frame = send(&mut pool, slot);
                        readers.push(frame);
                        waiters.push(frame);
                    }
                }
            }
            let used = readers.len() + waiters.iter().filter(|f| !readers.contains(f)).count();
            assert!(used <= slots);
            assert_eq!(pool.is_idle(), used == 0);
            let free = |slot| used < slots && readers.iter().all(|f| f.slot != slot);
            assert_eq!(pool.next_slot(), (0..slots as u8).find(|s| free(*s)));
            for slot in 0..slots as u8 {
                assert_eq!(pool.writable(slot), free(slot));
            }
            let mut coming: Vec<_> = waiters
                .iter()
                .filter(|f| f.epoch == epoch && f.submission > resolved)
                .copied()
                .collect();
            coming.sort_by_key(|f| f.submission);
            let mut found: Vec<_> = pool.coming().map(|(f, _)| f).collect();
            found.sort_by_key(|f| f.submission);
            assert_eq!(found, coming);
            assert_eq!(pool.latest().map(|(f, _)| f), coming.last().copied());
        }
    }
}
