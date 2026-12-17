//! Host fault injection across both real queue state machines and codecs.
//! Only the channel writes, deadline wakeup and memory mapping are simulated.
use dispd::{
    seat::Presentation,
    state::{Config, State},
};
use sumi_abi::Error;
use sumi_input::{Batch, Mouse, Nodes, PENDING_MAX};
use sumi_proto::{
    Header,
    input::{DeviceMessage, Events, InputReset},
    window::*,
};
use windowd::Desk;

fn run(overflow: bool) {
    let layout = AttachedDesktop {
        generation: 1,
        width: 100,
        height: 64,
        stride: 100,
        red_shift: 16,
        green_shift: 8,
        blue_shift: 0,
    };
    let mut pixels = vec![0; 6400];
    let mut desk = Desk::default();
    let mut state = State::new(Config {
        width: 100,
        height: 64,
        full_height: 94,
        log_frames: false,
        crash_key: false,
    });
    state.register_desktop().unwrap();
    let mut keyboard = sumi_input::Keys::new();
    for (code, down) in [(0xe3, true), (0x3f, true), (0x3f, false), (0xe3, false)] {
        state.input(&keyboard.event(code, down, 1));
    }
    let mut seat = Presentation::default();
    let mut nodes = Nodes::new(&["mouse"]);
    nodes.open(None, 2, "mouse", 0).unwrap();
    let mut mouse = Mouse::new();
    let mut generation = 0;
    let mut deliver = |nodes: &mut Nodes, now, block_seat: bool| {
        let mut buf = [0; 2048];
        nodes.flush(
            now,
            |_, batch| {
                let n = match batch {
                    Batch::Events(events) => Events {
                        events: events.to_vec(),
                    }
                    .encode(&mut buf),
                    Batch::Reset(generation) => InputReset { generation }.encode(&mut buf),
                }
                .unwrap();
                let message = DeviceMessage::decode(&buf[..n], &mut generation).unwrap();
                state.device_message(message, true);
                Ok(())
            },
            |_, _| panic!(),
        );
        let res = seat.flush(
            &mut state,
            &mut buf,
            |bytes| {
                if block_seat {
                    return Err(Error::ShouldWait);
                }
                match Header::decode(bytes).unwrap().ordinal {
                    SeatState::OP => desk.state(SeatState::decode(bytes).unwrap()).unwrap(),
                    SeatInput::OP => {
                        desk.seat_input(&layout, &SeatInput::decode(bytes).unwrap());
                    }
                    _ => panic!(),
                }
                Ok(())
            },
            || Error::Invalid,
        );
        assert_eq!(res.is_err(), block_seat);
        if let Some(frame) = desk.paint(&layout, &mut pixels).unwrap() {
            desk.shown(SeatShown {
                submission: frame.submission,
                presented: true,
                time_ns: 10,
            })
            .unwrap();
        }
        (pixels[3250], pixels[3251])
    };

    for e in mouse.events(0, 0, 0, 1, 1) {
        nodes.push(0, e);
    }
    assert_eq!(deliver(&mut nodes, 1, false).0, 0x262624);
    if overflow {
        for t in 0..PENDING_MAX {
            nodes.push(0, mouse.events(1, 0, 0, 1, t as u64).next().unwrap());
        }
    }
    for e in mouse.events(0, 0, 0, 0, 2000) {
        nodes.push(0, e);
    }
    if !overflow {
        nodes.flush(2000, |_, _| Err(Error::ShouldWait), |_, _| {});
    }
    let at = nodes.retry_at().expect("wakeup without another interrupt");
    // The device reaches dispd while windowd's channel is still full.
    assert_eq!(deliver(&mut nodes, at, true).0, 0x262624);
    assert_eq!(nodes.retry_at(), None);
    assert_eq!(deliver(&mut nodes, at + 20_000_000, false).0, 0xd8d7d2);
    for e in mouse.events(1, 0, 0, 0, 3000) {
        nodes.push(0, e);
    }
    assert_eq!(
        deliver(&mut nodes, at + 30_000_000, false),
        (0x8f8e89, 0xd8d7d2)
    );
    for e in mouse.events(0, 0, 0, 1, 4000) {
        nodes.push(0, e);
    }
    assert_eq!(deliver(&mut nodes, at + 40_000_000, false).1, 0x262624);
}

#[test]
fn pending_overflow_then_blocked_seat() {
    run(true);
}
#[test]
fn failed_write_then_blocked_seat() {
    run(false);
}
