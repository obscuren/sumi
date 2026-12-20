//! Pool alerts (owner ruling 2026-12-19 (a)): the wait, the wake and the
//! alert carry no name and no count beyond the class's own suppressed
//! repeats; decoders accept reserved classes and refuse malformed bytes.
use super::*;
use crate::kura::alert::{DAMAGE, DEGRADED, MAX as ALERT_MAX, NOWAIT, READ_ONLY, STOPPED};

fn alert(class: u8) -> Alert {
    Alert {
        seq: 3,
        pool: 0,
        class,
        state: PoolState::Degraded,
        read_only: false,
        utc: 1_800_000_000_000_000_000,
        // Damage never carries a count (K-I4).
        suppressed: if class == DAMAGE { 0 } else { 2 },
    }
}

fn wake(alert: Option<Alert>) -> Wake {
    Wake {
        instance: 0x1234_5678_9abc_def0,
        latest: 5,
        notices: 9,
        lost: alert.is_some(),
        alert,
    }
}

/// Every prefix and one byte more fail, and the whole decodes.
fn bounded<T: PartialEq + core::fmt::Debug>(
    b: &[u8],
    n: usize,
    want: T,
    decode: fn(&[u8]) -> Result<T, Status>,
) {
    assert_eq!(decode(&b[..n]), Ok(want));
    for end in 0..n {
        assert_eq!(decode(&b[..end]), Err(BAD_MESSAGE), "prefix {end}");
    }
    assert_eq!(decode(&b[..=n]), Err(BAD_MESSAGE));
}

#[test]
fn waits_and_wakes_round_trip() {
    let mut b = [0; ALERT_MAX + 1];
    assert_eq!(ALERT, 0x1128);
    let q = Wait {
        instance: 7,
        after: 4,
        notices: 2,
        flags: 0,
    };
    let n = q.encode(&mut b).unwrap();
    assert_eq!(n, HEADER_LEN + 25);
    bounded(&b, n, q, Wait::decode);
    for class in [DEGRADED, STOPPED, READ_ONLY, DAMAGE] {
        let k = wake(Some(alert(class)));
        let n = k.encode(&mut b).unwrap();
        assert_eq!(n, ALERT_MAX);
        bounded(&b, n, k, Wake::decode);
    }
    let empty = wake(None);
    let n = empty.encode(&mut b).unwrap();
    assert_eq!(n, ALERT_MAX - 24);
    bounded(&b, n, empty, Wake::decode);
    // Registering carries nothing but the zero instance.
    let register = Wait::default();
    let n = register.encode(&mut b).unwrap();
    assert_eq!(Wait::decode(&b[..n]), Ok(register));
    // Another ordinal is another message.
    Header::new(NOTICE).encode(&mut b).unwrap();
    assert_eq!(Wait::decode(&b[..n]), Err(BAD_MESSAGE));
}

#[test]
fn nowait_is_the_only_flag() {
    let mut b = [0; ALERT_MAX];
    for instance in [0, 7] {
        let q = Wait {
            instance,
            flags: NOWAIT,
            ..Default::default()
        };
        let n = q.encode(&mut b).unwrap();
        assert_eq!(Wait::decode(&b[..n]), Ok(q));
        for flags in [2, 3, 0x80, u8::MAX] {
            let bad = Wait { flags, ..q };
            assert_eq!(bad.encode(&mut b), Err(BAD_MESSAGE), "{flags}");
            let mut raw = b;
            raw[n - 1] = flags;
            assert_eq!(Wait::decode(&raw[..n]), Err(BAD_MESSAGE), "{flags}");
        }
    }
    // Registering has no cursor to send.
    for bad in [
        Wait {
            after: 1,
            ..Default::default()
        },
        Wait {
            notices: 1,
            ..Default::default()
        },
    ] {
        assert_eq!(bad.encode(&mut b), Err(BAD_MESSAGE), "{bad:?}");
    }
}

#[test]
fn an_unknown_class_decodes_without_text() {
    let mut b = [0; ALERT_MAX];
    let texts: Vec<_> = [DEGRADED, STOPPED, READ_ONLY, DAMAGE]
        .iter()
        .map(|&c| alert(c).text().unwrap())
        .collect();
    assert_eq!(
        texts,
        [
            "Storage degraded",
            "Storage stopped",
            "Storage read-only",
            "Storage damage found"
        ]
    );
    for class in [0, 5, 6, 200, u8::MAX] {
        let k = wake(Some(alert(class)));
        let n = k.encode(&mut b).unwrap();
        let got = Wake::decode(&b[..n]).unwrap();
        assert_eq!(got, k);
        assert_eq!(got.alert.unwrap().text(), None, "class {class}");
    }
}

#[test]
fn a_bad_state_does_not_decode() {
    let mut b = [0; ALERT_MAX];
    let k = wake(Some(alert(DEGRADED)));
    let n = k.encode(&mut b).unwrap();
    // Alert bytes after the header: instance, latest, notices, lost, some.
    let at = HEADER_LEN + 26;
    let (state, warning) = (at + 10, at + 11);
    for (pos, value) in [
        (state, 0),
        (state, 6),
        (state, u8::MAX),
        (warning, 2),
        (HEADER_LEN + 24, 2), // lost is a boolean
        (HEADER_LEN + 25, 2), // so is the alert's presence
    ] {
        let mut bad = b;
        bad[pos] = value;
        assert_eq!(
            Wake::decode(&bad[..n]),
            Err(BAD_MESSAGE),
            "byte {pos}={value}"
        );
    }
    // A pool that refuses writes says so, as in the public state.
    for state in [
        PoolState::ReadOnly,
        PoolState::Stopped,
        PoolState::Unavailable,
    ] {
        let a = Alert {
            state,
            ..alert(STOPPED)
        };
        assert_eq!(wake(Some(a)).encode(&mut b), Err(BAD_MESSAGE), "{state:?}");
        let ok = wake(Some(Alert {
            read_only: true,
            ..a
        }));
        let n = ok.encode(&mut b).unwrap();
        assert_eq!(Wake::decode(&b[..n]), Ok(ok));
        b[warning] = 0;
        assert_eq!(Wake::decode(&b[..n]), Err(BAD_MESSAGE), "{state:?}");
    }
}

#[test]
fn sequence_zero_and_inconsistent_wakes_do_not_decode() {
    let mut b = [0; ALERT_MAX];
    let good = wake(Some(alert(DAMAGE)));
    let n = good.encode(&mut b).unwrap();
    let mut zero = b;
    zero[HEADER_LEN + 26..HEADER_LEN + 34].fill(0);
    assert_eq!(Wake::decode(&zero[..n]), Err(BAD_MESSAGE));
    for bad in [
        wake(Some(Alert {
            seq: 0,
            ..alert(DAMAGE)
        })),
        // An alert newer than the newest.
        Wake { latest: 2, ..good },
        // No instance.
        Wake {
            instance: 0,
            ..good
        },
        // Lost alerts without the one after them.
        Wake {
            lost: true,
            ..wake(None)
        },
    ] {
        assert_eq!(bad.encode(&mut b), Err(BAD_MESSAGE), "{bad:?}");
    }
    let mut lost = [0; ALERT_MAX];
    let m = wake(None).encode(&mut lost).unwrap();
    lost[HEADER_LEN + 24] = 1;
    assert_eq!(Wake::decode(&lost[..m]), Err(BAD_MESSAGE));
}

#[test]
fn sizes_are_fixed_and_hold_no_text() {
    let mut b = [0; ALERT_MAX];
    // Fixed fields only: no string, no list, no file or owner can ride.
    assert_eq!(ALERT_MAX, HEADER_LEN + 3 * 8 + 2 + 24);
    let k = wake(Some(Alert {
        seq: u64::MAX,
        pool: u8::MAX,
        utc: u64::MAX,
        suppressed: u32::MAX,
        ..alert(u8::MAX)
    }));
    let k = Wake {
        latest: u64::MAX,
        notices: u64::MAX,
        lost: false,
        ..k
    };
    assert_eq!(k.encode(&mut b), Ok(ALERT_MAX));
    assert_eq!(Wake::decode(&b), Ok(k));
    // Too small a buffer refuses; it never truncates.
    assert!(k.encode(&mut b[..ALERT_MAX - 1]).is_err());
    // A wake that says no alert but carries its bytes is malformed.
    let mut tail = b;
    tail[HEADER_LEN + 25] = 0;
    assert_eq!(Wake::decode(&tail), Err(BAD_MESSAGE));
}

#[test]
fn a_reply_status_other_than_ok_does_not_decode() {
    let mut b = [0; ALERT_MAX];
    let q = Wait {
        instance: 7,
        ..Default::default()
    };
    let nq = q.encode(&mut b).unwrap();
    let mut bad = b;
    bad[8..12].copy_from_slice(&BAD_MESSAGE.to_le_bytes());
    assert_eq!(Wait::decode(&bad[..nq]), Err(BAD_MESSAGE));
    for k in [wake(None), wake(Some(alert(DAMAGE)))] {
        let n = k.encode(&mut b).unwrap();
        assert_eq!(Wake::decode(&b[..n]), Ok(k));
        let mut bad = b;
        bad[8..12].copy_from_slice(&BAD_MESSAGE.to_le_bytes());
        assert_eq!(Wake::decode(&bad[..n]), Err(BAD_MESSAGE), "{k:?}");
    }
}

#[test]
fn a_damage_alert_with_a_count_does_not_decode() {
    let mut b = [0; ALERT_MAX];
    // The state classes and reserved ones may carry a count.
    for class in [DEGRADED, STOPPED, READ_ONLY, 0, 5, u8::MAX] {
        let k = wake(Some(Alert {
            state: PoolState::Stopped,
            read_only: true,
            suppressed: 9,
            ..alert(class)
        }));
        let n = k.encode(&mut b).unwrap();
        assert_eq!(Wake::decode(&b[..n]), Ok(k), "class {class}");
    }
    let good = wake(Some(alert(DAMAGE)));
    let n = good.encode(&mut b).unwrap();
    assert_eq!(Wake::decode(&b[..n]), Ok(good));
    for count in [1, 2, u32::MAX] {
        let bad = wake(Some(Alert {
            suppressed: count,
            ..alert(DAMAGE)
        }));
        assert_eq!(bad.encode(&mut b), Err(BAD_MESSAGE), "{count}");
        let mut raw = b;
        // Suppressed is the last four bytes of the alert.
        raw[n - 4..n].copy_from_slice(&count.to_le_bytes());
        assert_eq!(Wake::decode(&raw[..n]), Err(BAD_MESSAGE), "{count}");
    }
}
