use super::*;
fn state(epoch: u64, enabled: bool) -> SeatState {
    SeatState {
        epoch,
        foreground: enabled,
        enabled,
    }
}
fn layout() -> AttachedDesktop {
    AttachedDesktop {
        generation: 1,
        width: 3,
        height: 2,
        stride: 4,
        red_shift: 16,
        green_shift: 8,
        blue_shift: 0,
    }
}
#[test]
fn no_reuse_until_exact_ack_even_after_switch() {
    let mut d = Desk::default();
    let mut pixels = [123; 8];
    let l = layout();
    d.state(state(1, false)).unwrap();
    assert!(d.paint(&l, &mut pixels).unwrap().is_none());
    d.state(state(2, true)).unwrap();
    assert_eq!(d.paint(&l, &mut pixels).unwrap().unwrap().submission, 1);
    assert_eq!(&pixels[..4], &[0x8f8e89, 0x8f8e89, 0x8f8e89, 123]);
    d.state(state(3, false)).unwrap();
    d.state(state(4, true)).unwrap();
    assert!(!d.accepts(2));
    assert!(d.state(state(4, true)).is_err());
    let mut ack = SeatShown {
        submission: 2,
        presented: false,
        time_ns: 0,
    };
    assert!(d.shown(ack.clone()).is_err());
    assert!(d.paint(&l, &mut pixels).unwrap().is_none());
    ack.submission = 1;
    assert!(!d.shown(ack).unwrap());
    assert_eq!(d.paint(&l, &mut pixels).unwrap().unwrap().epoch, 4);
    assert!(
        d.shown(SeatShown {
            submission: 2,
            presented: true,
            time_ns: 7
        })
        .unwrap()
    );
    assert!(d.paint(&l, &mut pixels).unwrap().is_none());
}
#[test]
fn channels_and_quota() {
    let mut l = layout();
    l.red_shift = 0;
    l.blue_shift = 16;
    let mut d = Desk::default();
    d.state(state(1, true)).unwrap();
    let mut pixels = [123; 8];
    d.paint(&l, &mut pixels).unwrap();
    assert_eq!(pixels[0], 0x898e8f);
    assert_eq!(pixels[7], 123);
    l.width = 1920;
    l.stride = 1920;
    l.height = 1170;
    assert_eq!(mapping_len(&l).unwrap().div_ceil(4096), MAX_PAGES);
    l.height += 1;
    assert_eq!(mapping_len(&l), None);
    l.width = 1280;
    l.stride = 1280;
    l.height = 770;
    assert_eq!(mapping_len(&l).unwrap().div_ceil(4096), 963);
}
