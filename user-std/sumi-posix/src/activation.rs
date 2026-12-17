//! No-std C clients accept only payload-free activations on appd's private endpoint.
use sumi_proto::{
    BAD_MESSAGE, Stamp, Status,
    app::{Event, Instance, Intent, Packet, Reply},
};

pub(crate) struct Activation {
    pub broker: Stamp,
    pub instance: Instance,
    last: u64,
}
impl Activation {
    pub fn start(broker: Stamp, p: Packet) -> Result<(Self, Intent), Status> {
        let Event::Context(reason @ (Intent::Launch | Intent::Reopen | Intent::Quit)) = p.event
        else {
            return Err(BAD_MESSAGE);
        };
        if broker.pid == 0 || p.request != p.instance.serial {
            return Err(BAD_MESSAGE);
        }
        Ok((
            Self {
                broker,
                instance: p.instance,
                last: p.request - 1,
            },
            reason,
        ))
    }

    pub fn ready(&self) -> Packet {
        Packet {
            instance: self.instance,
            request: 0,
            event: Event::Ready(Intent::Launch.bit() | Intent::Reopen.bit() | Intent::Quit.bit()),
        }
    }

    pub fn deliver(&mut self, sender: Stamp, p: Packet) -> Result<(Packet, bool), Status> {
        if sender != self.broker || p.instance != self.instance || p.request <= self.last {
            return Err(BAD_MESSAGE);
        }
        let Event::Deliver(intent) = p.event else {
            return Err(BAD_MESSAGE);
        };
        let reply = match intent {
            Intent::Launch | Intent::Reopen | Intent::Quit => Reply::Handled,
            _ => Reply::Unsupported,
        };
        self.last = p.request;
        Ok((
            Packet {
                event: Event::Complete(reply),
                ..p
            },
            intent == Intent::Quit,
        ))
    }
}

#[test]
fn broker_identity_and_delivery_sequence_are_bound_to_context() {
    let sender = Stamp {
        pid: 7,
        ..Default::default()
    };
    let mut p = Packet {
        instance: Instance {
            session: 11,
            serial: 5,
        },
        request: 5,
        event: Event::Context(Intent::Launch),
    };
    assert!(Activation::start(Stamp::default(), p).is_err());
    assert!(Activation::start(sender, Packet { request: 4, ..p }).is_err());
    let (mut a, _) = Activation::start(sender, p).unwrap();
    assert_eq!(a.ready().instance, p.instance);
    for intent in [Intent::Launch, Intent::Reopen, Intent::Quit] {
        p.event = Event::Deliver(intent);
        assert!(a.deliver(Stamp { pid: 8, ..sender }, p).is_err());
        assert!(
            a.deliver(
                sender,
                Packet {
                    instance: Instance {
                        session: 12,
                        ..p.instance
                    },
                    ..p
                }
            )
            .is_err()
        );
        assert_eq!(
            a.deliver(sender, p),
            Ok((
                Packet {
                    event: Event::Complete(Reply::Handled),
                    ..p
                },
                intent == Intent::Quit
            ))
        );
        assert!(a.deliver(sender, p).is_err());
        p.request += 1;
    }
}
