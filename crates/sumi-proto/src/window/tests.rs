use super::*;
use crate::screen::Rect;
use alloc::vec;
fn damage() -> Damage {
    Damage {
        rects: vec![Rect {
            x: 1,
            y: 2,
            w: 3,
            h: 4,
        }],
    }
}

macro_rules! check{
    ($name:ident{$($body:tt)*},$op:expr,$tx:expr,$handles:expr,$gold:expr)=>{
        {
            let msg=$name{$($body)*};
            let mut b=[0;2048];
            let n=msg.encode(&mut b).unwrap();
            crate::header::set_txid(&mut b,$tx).unwrap();
            assert_eq!(Header::decode(&b).unwrap(),Header{txid:$tx,..Header::new($op)});
            assert_eq!($name::HANDLES,$handles);
            let gold:&[u8]=&$gold;
            assert_eq!(&b[16..n],gold);
            assert_eq!($name::decode(&b[..n]),Ok(msg));
            for len in (0..n).chain([n+1]){assert!($name::decode(&b[..len]).is_err());}
            for offset in [0,4,8,12] {b[offset]^=1;assert!($name::decode(&b[..n]).is_err());b[offset]^=1;}
        }
    }
}
#[test]
fn ordered_input_validates_each_edit_against_its_physical_key() {
    let mut hello = Hello {
        major: MAJOR,
        minor: MINOR,
        features: FEATURE_ORDERED,
    };
    assert_eq!(hello.negotiate(1).unwrap().features, 0);
    hello.features |= FEATURE_INPUT;
    assert_eq!(hello.negotiate(1).unwrap().features, hello.features);
    let mut b = [0; 4096];
    let mut m = OrderedInput {
        epoch: 3,
        events: vec![
            LocalInput {
                time_ns: 1,
                kind: KEY,
                code: 4,
                value: 1,
                mods: 0,
                position: None
            };
            MAX_INPUTS
        ],
        edits: (0..MAX_INPUTS)
            .map(|i| Edit {
                index: i as u8,
                kind: COMMIT_TEXT,
                text: "abcdefghijklmnop".into(),
            })
            .collect(),
    };
    let n = m.encode(&mut b).unwrap();
    assert_eq!(OrderedInput::decode(&b[..n]), Ok(m.clone()));
    assert!(OrderedInput::decode(&b[..n - 1]).is_err());
    m.events[5].value = 0;
    assert!(m.encode(&mut b).is_err());
    m.events[5].value = 1;
    m.events.pop();
    assert!(m.encode(&mut b).is_err());
}
#[test]
fn input_extensions_are_bounded_and_unambiguous() {
    check!(SetTextInput { enabled: true }, 0x1213, 1, 0, [1]);
    check!(SetPointer { mode: RELATIVE }, 0x1215, 1, 0, [2]);
    check!(PointerMode { mode: FREE_POINTER }, 0x1216, 0, 0, [0]);
    check!(
        TextInput {
            epoch: 1,
            edits: vec![Edit {
                index: 2,
                kind: COMMIT_TEXT,
                text: "é".into()
            }]
        },
        0x1214,
        0,
        0,
        [1, 0, 0, 0, 0, 0, 0, 0, 1, 2, 2, 2, 0, 0xc3, 0xa9]
    );
    let mut b = [0; 4096];
    let edit = Edit {
        index: 0,
        kind: COMMIT_TEXT,
        text: "a".into(),
    };
    for edits in [
        vec![],
        vec![edit.clone(), edit.clone()],
        vec![Edit {
            kind: CANCEL_TEXT,
            ..edit.clone()
        }],
        vec![Edit {
            text: "\n".into(),
            ..edit
        }],
    ] {
        assert!(TextInput { epoch: 1, edits }.encode(&mut b).is_err())
    }
    assert!(SetPointer { mode: 3 }.encode(&mut b).is_err());
    assert!(
        Activate {
            epoch: 1,
            serial: 1,
            target: 0
        }
        .encode(&mut b)
        .is_err()
    );
    assert!(
        Gesture {
            epoch: 0,
            serial: 1,
            expires: 1
        }
        .encode(&mut b)
        .is_err()
    );
}
#[test]
fn golden_fields_and_envelopes() {
    check!(AttachDesktop {}, 0x840, 1, 1, []);
    check!(
        AttachedDesktop {
            generation: 1,
            width: 2,
            height: 3,
            stride: 4,
            red_shift: 16,
            green_shift: 8,
            blue_shift: 0
        },
        0x840,
        1,
        2,
        [
            1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 4, 0, 0, 0, 16, 8, 0
        ]
    );
    check!(
        SeatState {
            watch: None,
            epoch: 1,
            foreground: true,
            enabled: false
        },
        0x841,
        0,
        0,
        [1, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0]
    );
    check!(
        SeatInput {
            epoch: 1,
            input: Input {
                events: vec![crate::screen::ScreenInput {
                    time_ns: 2,
                    kind: 1,
                    code: 4,
                    value: 1,
                    mods: 0
                }]
            }
        },
        0x842,
        0,
        0,
        [
            1, 0, 0, 0, 0, 0, 0, 0, 1, 2, 0, 0, 0, 0, 0, 0, 0, 1, 0, 4, 0, 1, 0, 0, 0, 0, 0
        ]
    );
    check!(
        SeatDamage {
            epoch: 1,
            submission: 2,
            damage: damage()
        },
        0x843,
        0,
        0,
        [
            1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 1, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0,
            4, 0, 0, 0
        ]
    );
    check!(
        SeatShown {
            submission: 1,
            presented: true,
            time_ns: 3
        },
        0x844,
        0,
        0,
        [1, 0, 0, 0, 0, 0, 0, 0, 1, 3, 0, 0, 0, 0, 0, 0, 0]
    );
    check!(
        Hello {
            major: 1,
            minor: 0,
            features: 3
        },
        0x1200,
        1,
        0,
        [1, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0]
    );
    check!(
        Welcome {
            major: 1,
            minor: 0,
            features: 0,
            rights: 1,
            generation: 5,
            max_width: 6,
            max_height: 7,
            max_buffers: 2
        },
        0x1200,
        1,
        0,
        [
            1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0, 6,
            0, 0, 0, 7, 0, 0, 0, 2
        ]
    );
    check!(
        CreateSurface {
            role: 1,
            width: 2,
            height: 3,
            title: "A".into()
        },
        0x1201,
        1,
        0,
        [1, 2, 0, 0, 0, 3, 0, 0, 0, 1, 0, 65]
    );
    check!(
        Created { surface: 1 },
        0x1201,
        1,
        1,
        [1, 0, 0, 0, 0, 0, 0, 0]
    );
    check!(
        Configure {
            serial: 1,
            width: 2,
            height: 3,
            scale: 1,
            state: 1
        },
        0x1202,
        0,
        0,
        [1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0, 1, 1]
    );
    check!(
        RegisterBuffer {
            width: 1,
            height: 2,
            format: 1
        },
        0x1203,
        1,
        1,
        [1, 0, 0, 0, 2, 0, 0, 0, 1]
    );
    check!(
        Registered {
            buffer: 1,
            stride_bytes: 8
        },
        0x1203,
        1,
        1,
        [1, 0, 0, 0, 0, 0, 0, 0, 8, 0, 0, 0]
    );
    check!(
        Commit {
            buffer: 1,
            serial: 2,
            commit: 3,
            damage: damage()
        },
        0x1204,
        1,
        0,
        [
            1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 1, 1, 0, 0, 0,
            2, 0, 0, 0, 3, 0, 0, 0, 4, 0, 0, 0
        ]
    );
    check!(
        Released {
            buffer: 1,
            commit: 2
        },
        0x1205,
        0,
        0,
        [1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0]
    );
    check!(
        FrameDone {
            commit: 1,
            time_ns: 2
        },
        0x1206,
        0,
        0,
        [1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0]
    );
    check!(
        Discarded {
            commit: 1,
            reason: 2
        },
        0x1207,
        0,
        0,
        [1, 0, 0, 0, 0, 0, 0, 0, 2]
    );
    check!(
        Unregister { buffer: 1 },
        0x1208,
        1,
        0,
        [1, 0, 0, 0, 0, 0, 0, 0]
    );
    check!(Destroy {}, 0x1209, 1, 0, []);
    check!(
        Focus {
            focused: false,
            reset: true,
            epoch: 3
        },
        0x120a,
        0,
        0,
        [0, 1, 3, 0, 0, 0, 0, 0, 0, 0]
    );
    check!(
        WindowInput {
            epoch: 1,
            events: vec![LocalInput {
                time_ns: 2,
                kind: 2,
                code: 0,
                value: 1,
                mods: 0,
                position: Some((-1, 3))
            }]
        },
        0x120b,
        0,
        0,
        [
            1, 0, 0, 0, 0, 0, 0, 0, 1, 2, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 0, 0, 255,
            255, 255, 255, 3, 0, 0, 0
        ]
    );
    check!(CloseRequested {}, 0x120c, 0, 0, []);
    check!(RequestFrame {}, 0x120d, 1, 0, []);
    check!(Redraw {}, 0x120e, 0, 0, []);
}
#[test]
fn reject_invalid_payloads() {
    let mut b = [0; 256];
    let mut d = damage();
    assert!(!contained(&d, 3, 6));
    d.rects[0].x = u32::MAX;
    assert!(!contained(&d, u32::MAX, 6));
    d.rects[0].w = 0;
    assert!(
        SeatDamage {
            epoch: 1,
            submission: 1,
            damage: d
        }
        .encode(&mut b)
        .is_err()
    );
    let n = CreateSurface {
        role: 1,
        width: 1,
        height: 2,
        title: "x".into(),
    }
    .encode(&mut b)
    .unwrap();
    crate::header::set_txid(&mut b, 1).unwrap();
    b[n - 1] = 0xff;
    assert!(CreateSurface::decode(&b[..n]).is_err());
    let mut h = Hello {
        major: 1,
        minor: 99,
        features: u64::MAX,
    };
    assert_eq!(h.negotiate(1).unwrap().features, FEATURES);
    h.features = 0;
    assert_eq!(h.negotiate(1).unwrap().features, 0);
    h.features = 1 << 63;
    assert_eq!(h.negotiate(1).unwrap().features, 0);
    for format in [0, XRGB8888, ARGB8888, 3, u8::MAX] {
        let msg = RegisterBuffer {
            width: 100,
            height: 100,
            format,
        };
        assert_eq!(msg.encode(&mut b).is_ok(), matches!(format, 1 | 2));
    }
    h.major = 2;
    assert_eq!(h.negotiate(1), Err(crate::UNSUPPORTED));
    assert!(!crate::screen::valid_screen(6));
    let mut seed = 472u32;
    for len in 16..=256 {
        for byte in &mut b[16..len] {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            *byte = (seed >> 24) as u8;
        }
        for op in [0x843, 0x842, 0x120b, 0x1201, 0x1204] {
            Header {
                txid: u32::from(matches!(op, 0x1201 | 0x1204)),
                ..Header::new(op)
            }
            .encode(&mut b)
            .unwrap();
            let slice = &b[..len];
            let _ = (
                SeatDamage::decode(slice),
                SeatInput::decode(slice),
                WindowInput::decode(slice),
                CreateSurface::decode(slice),
                Commit::decode(slice),
            );
        }
    }
}

#[test]
fn large_buffers_require_policy_negotiation_and_checked_scale() {
    let mut h = Hello {
        major: MAJOR,
        minor: MINOR,
        features: FEATURE_ALPHA,
    };
    let legacy = h.negotiate(1).unwrap();
    assert_eq!((legacy.max_width, legacy.max_height), (800, 600));
    let mut c = Configure {
        serial: 1,
        width: 960,
        height: 600,
        scale: 2,
        state: FULLSCREEN,
    };
    assert!(c.buffer_size(&legacy).is_err());
    h.features |= FEATURE_POLICY;
    let modern = h.negotiate(1).unwrap();
    assert_eq!(c.buffer_size(&modern), Ok((1920, 1200)));
    for w in [0, 961, u32::MAX] {
        c.width = w;
        assert!(c.buffer_size(&modern).is_err());
    }
    c.width = 640;
    for bad in [0, 3, 255] {
        c.scale = bad;
        assert!(c.buffer_size(&modern).is_err());
    }
    c.scale = 1;
    c.state = 255;
    assert!(c.buffer_size(&modern).is_err());
}

#[test]
fn role_and_modality_are_checked_before_admission() {
    let mut c = CreateChild {
        parent: 1,
        modal: false,
        role: HELPER,
        x: 0,
        y: 0,
        width: 300,
        height: 180,
        title: "Inspector".into(),
    };
    let mut bytes = [0; 512];
    for role in 0..=10 {
        c.role = role;
        for modal in [false, true] {
            c.modal = modal;
            assert_eq!(
                c.encode(&mut bytes).is_ok(),
                matches!(role, DIALOG | HELPER | POPUP | TOOLTIP) && (!modal || role == DIALOG)
            );
        }
    }
    c.role = DIALOG;
    for width in [0, 159, 481, u32::MAX] {
        c.width = width;
        assert!(c.encode(&mut bytes).is_err());
    }
}

#[test]
fn input_masks_are_bounded_and_unambiguous() {
    let mut q = SetShape {
        bare: true,
        whole: false,
        regions: vec![],
    };
    let mut b = [0; 160];
    assert!(q.encode(&mut b).is_ok());
    for n in 1..=5 {
        q.regions.push(crate::screen::Rect {
            x: 0,
            y: 0,
            w: 1,
            h: 1,
        });
        assert_eq!(q.encode(&mut b).is_ok(), n <= 4);
    }
    q.regions.truncate(1);
    q.whole = true;
    assert!(q.encode(&mut b).is_err());
    q.whole = false;
    q.regions[0].x = u32::MAX;
    assert!(q.encode(&mut b).is_err());
}

#[test]
fn application_activity_does_not_name_a_foreign_key_or_hidden_recipient() {
    let mut a = Activity {
        generation: 10,
        serial: 1,
        main: 1,
        key: 1,
        child: 0,
        main_visibility: VISIBLE,
        child_visibility: OFF_DESK,
    };
    let mut b = [0; 128];
    assert!(a.encode(&mut b).is_ok());
    a.key = 2;
    assert!(a.encode(&mut b).is_err());
    a.child = 2;
    assert!(a.encode(&mut b).is_err());
    a.child_visibility = VISIBLE;
    assert!(a.encode(&mut b).is_ok());
    a.child = 1;
    assert!(a.encode(&mut b).is_err());
}

#[test]
fn fullscreen_is_opt_in_and_requires_window_states() {
    let mut hello = Hello {
        major: MAJOR,
        minor: MINOR,
        features: FEATURE_FULLSCREEN,
    };
    assert_eq!(hello.negotiate(1).unwrap().features, 0);
    hello.features |= FEATURE_POLICY;
    assert_eq!(hello.negotiate(1).unwrap().features, hello.features);
    for enabled in [true, false] {
        let mut b = [0; 32];
        let r = RequestFullscreen { enabled };
        let n = r.encode(&mut b).unwrap();
        crate::header::set_txid(&mut b[..n], 12).unwrap();
        assert_eq!(RequestFullscreen::decode(&b[..n]), Ok(r));
        b[n - 1] = 2;
        assert!(RequestFullscreen::decode(&b[..n]).is_err());
    }
}

#[test]
fn title_updates_are_negotiated_and_bounded() {
    for features in [0, FEATURE_TITLE] {
        assert_eq!(
            Hello {
                major: MAJOR,
                minor: MINOR,
                features
            }
            .negotiate(1)
            .unwrap()
            .features,
            features
        );
    }
    let mut b = [0; 256];
    let q = SetTitle {
        title: "é".repeat(64),
    };
    let n = q.encode(&mut b).unwrap();
    crate::header::set_txid(&mut b, 1).unwrap();
    assert_eq!(SetTitle::decode(&b[..n]).unwrap(), q);
    b[n - 2..n].copy_from_slice(b"\nx");
    assert!(SetTitle::decode(&b[..n]).is_err());
    for title in ["é".repeat(65), "spoof\u{202e}".into()] {
        assert!(SetTitle { title }.encode(&mut b).is_err());
    }
}

#[test]
fn a_letter_is_whole_again_without_its_accent() {
    let texts = ['´', '`'].map(|accent| {
        ['e', 'U', 'x', ' ', '`'].map(|letter| {
            let text = accented(accent, letter);
            assert_eq!(unaccented(&text), String::from(letter));
            text
        })
    });
    assert_eq!(texts[0], ["é", "Ú", "´x", "´", "´`"]);
    assert_eq!(texts[1], ["è", "Ù", "`x", "`", "``"]);
    for letter in ["e", "x", "7", " "] {
        assert_eq!(unaccented(letter), letter);
    }
}
