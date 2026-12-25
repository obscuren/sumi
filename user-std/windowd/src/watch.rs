//! Read only the target's committed client buffer. No compositor output,
//! decoration, overlays, child surfaces or protected pixels enter the copy.
use super::{Desk, Layer};
use sumi_proto::{BAD_MESSAGE, Status, UNAVAILABLE, window::watch::*};

impl Desk {
    pub(crate) fn watched_layer(
        &self,
        owner: u64,
        generation: u64,
        target: u64,
        epoch: u64,
        operation: u8,
    ) -> Result<Layer, Status> {
        let expected = Watch {
            generation,
            owner,
            target,
            operation,
        };
        if !self.accepts(epoch)
            || self.current.as_ref().and_then(|s| s.watch) != Some(expected)
            || !self.visible(target)
            || !self.on_desktop(owner)
        {
            return Err(UNAVAILABLE);
        }
        let scene = self.scene.as_ref().ok_or(UNAVAILABLE)?;
        let root = |id| {
            scene
                .layers
                .iter()
                .find(|l| {
                    l.image.surface == id
                        && l.image.geometry.role == 0
                        && l.image.geometry.relative.is_none()
                })
                .copied()
                .ok_or(UNAVAILABLE)
        };
        root(owner)?;
        let target_layer = root(target)?;
        // The store only retains the newest copy. Never substitute that
        // copy for the revision in the last successful, protected frame.
        let shown = self.presented.as_ref().ok_or(UNAVAILABLE)?;
        if !shown.layers.visible(target)
            || !shown.layers.iter().any(|l| l.image.surface == owner)
            || !shown.layers.iter().any(|l| *l == target_layer)
        {
            return Err(UNAVAILABLE);
        }
        Ok(target_layer)
    }
    pub fn tile(&self, owner: u64, generation: u64, q: &ReadTile) -> Result<Tile, Status> {
        let layer = self.watched_layer(owner, generation, q.target, q.epoch, CAPTURE)?;
        let revision = layer.image.commit;
        if q.revision != 0 && q.revision != revision {
            return Err(UNAVAILABLE);
        }
        let (w, h) = layer.source;
        let n =
            q.w.checked_mul(q.h)
                .filter(|v| (1..=1024).contains(v))
                .ok_or(BAD_MESSAGE)?;
        let bottom =
            q.y.checked_add(q.h)
                .filter(|v| *v <= h)
                .ok_or(BAD_MESSAGE)?;
        if q.x.checked_add(q.w).is_none_or(|v| v > w) {
            return Err(BAD_MESSAGE);
        }
        let image = self.store.get(&q.target).ok_or(UNAVAILABLE)?;
        let mut pixels = Vec::with_capacity(n as usize);
        for y in q.y..bottom {
            let start = y as usize * w as usize + q.x as usize;
            let row = image
                .pixels
                .get(start..start + q.w as usize)
                .ok_or(UNAVAILABLE)?;
            pixels.extend(
                row.iter()
                    .map(|&p| if layer.alpha { p } else { p | 0xff000000 }),
            );
        }
        Ok(Tile { revision, pixels })
    }
    pub fn synthetic(
        &self,
        owner: u64,
        generation: u64,
        q: &Perform,
        allowed: u32,
    ) -> Result<Synthetic, Status> {
        self.watched_layer(owner, generation, q.target, q.epoch, AUTOMATE)?;
        if q.command == 0 || q.command != allowed {
            return Err(UNAVAILABLE);
        }
        Ok(Synthetic {
            epoch: q.epoch,
            owner,
            command: q.command,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Geometry, Image};
    use sumi_proto::window::{AttachedDesktop, SeatState};
    fn layout() -> AttachedDesktop {
        AttachedDesktop {
            generation: 3,
            width: 1280,
            height: 800,
            stride: 1280,
            red_shift: 16,
            green_shift: 8,
            blue_shift: 0,
        }
    }
    fn pair() -> (Desk, SeatState, ReadTile) {
        pair_with(SeatState {
            epoch: 5,
            enabled: true,
            foreground: true,
            watch: Some(Watch {
                generation: 3,
                owner: 7,
                target: 8,
                operation: CAPTURE,
            }),
        })
    }
    fn pair_with(state: SeatState) -> (Desk, SeatState, ReadTile) {
        let l = layout();
        let mut d = Desk::with_pool(l.generation, 2).unwrap();
        d.state(state.clone()).unwrap();
        for id in [8, 7] {
            let mut geometry = Geometry::new((1280, 800), 240, 160).unwrap();
            geometry.content.x += if id == 7 { 120 } else { 0 };
            d.publish_format(
                &l,
                Image {
                    surface: id,
                    commit: 2,
                    geometry,
                },
                "private",
                vec![id as u32; 240 * 160],
                false,
            )
            .unwrap();
        }
        let epoch = state.epoch;
        (
            d,
            state,
            ReadTile {
                epoch,
                target: 8,
                revision: 0,
                x: 180,
                y: 40,
                w: 3,
                h: 2,
            },
        )
    }
    fn present(d: &mut Desk) {
        let f = d
            .paint(&layout(), &mut vec![0; 1280 * 800])
            .unwrap()
            .unwrap();
        d.shown(sumi_proto::window::SeatShown {
            submission: f.submission,
            presented: true,
            time_ns: 55,
        })
        .unwrap();
    }
    #[test]
    fn geometry_subscription_never_authorizes_pixels_and_ends_on_withdrawal() {
        use crate::observe::Observer;
        use sumi_proto::window::desktop::*;
        let (mut d, _, q) = pair_with(SeatState {
            epoch: 5,
            enabled: true,
            foreground: true,
            watch: None,
        });
        present(&mut d);
        let mut o = Observer::default();
        o.grants.fields = GEOMETRY;
        let sub = Observe {
            generation: 3,
            query: SUBSCRIBE,
            fields: GEOMETRY,
            x: 0,
            y: 0,
        };
        let snapshot = o.query(&d, 3, &sub).unwrap().unwrap();
        let item = snapshot.items.iter().find(|i| i.id == q.target).unwrap();
        assert_eq!(item.fields(), GEOMETRY);
        assert_eq!(d.tile(7, 3, &q), Err(UNAVAILABLE));
        o.query(
            &d,
            3,
            &Observe {
                query: UNSUBSCRIBE,
                ..sub
            },
        )
        .unwrap();
        d.remove_surface(q.target);
        assert_eq!(o.changes(&d, 3, true), Ok(None));
        let next = o.query(&d, 3, &sub).unwrap().unwrap();
        assert!(!next.items.iter().any(|i| i.id == q.target));
    }
    #[test]
    fn unpublished_replacement_cannot_be_read_through_the_last_presentation() {
        let (mut d, _, q) = pair();
        let l = layout();
        assert_eq!(d.tile(7, 3, &q), Err(UNAVAILABLE));
        present(&mut d);
        assert_eq!(d.tile(7, 3, &q).unwrap().revision, 2);
        d.publish(
            &l,
            Image {
                surface: 8,
                commit: 3,
                geometry: Geometry::new((1280, 800), 240, 160).unwrap(),
            },
            "private",
            vec![0xfeed; 240 * 160],
        )
        .unwrap();
        assert_eq!(d.tile(7, 3, &q), Err(UNAVAILABLE));
        present(&mut d);
        assert_eq!(d.tile(7, 3, &q).unwrap().revision, 3);
    }
    #[test]
    fn overlapped_content_never_reads_the_neighbour() {
        let (mut d, _, q) = pair();
        present(&mut d);
        assert_eq!(
            d.tile(7, 3, &q),
            Ok(Tile {
                revision: 2,
                pixels: vec![0xff000008; 6]
            })
        );
        for v in [
            ReadTile { revision: 1, ..q },
            ReadTile { x: u32::MAX, ..q },
            ReadTile { w: 1025, ..q },
            ReadTile { y: 159, ..q },
            ReadTile { target: 7, ..q },
            ReadTile { epoch: 4, ..q },
        ] {
            assert!(d.tile(7, 3, &v).is_err())
        }
        assert!(d.tile(6, 3, &q).is_err());
        assert!(d.tile(7, 4, &q).is_err());
    }
    #[test]
    fn authority_is_disjoint_and_cancelled_on_reset_or_exit() {
        let (mut d, mut s, q) = pair();
        let action = Perform {
            target: 8,
            epoch: 5,
            command: 42,
        };
        assert!(d.synthetic(7, 3, &action, 42).is_err());
        let old = d
            .paint(&layout(), &mut vec![0; 1280 * 800])
            .unwrap()
            .unwrap();
        s.epoch += 1;
        s.watch.as_mut().unwrap().operation = AUTOMATE;
        d.state(s.clone()).unwrap();
        let action = Perform { epoch: 6, ..action };
        assert!(
            !d.shown(sumi_proto::window::SeatShown {
                submission: old.submission,
                presented: true,
                time_ns: 777,
            })
            .unwrap()
        );
        assert!(d.synthetic(7, 3, &action, 42).is_err());
        present(&mut d);
        assert!(d.tile(7, 3, &ReadTile { epoch: 6, ..q }).is_err());
        assert!(d.synthetic(7, 3, &action, 0).is_err());
        assert_eq!(
            d.synthetic(7, 3, &action, 42),
            Ok(Synthetic {
                owner: 7,
                epoch: 6,
                command: 42
            })
        );
        d.remove_surface(8);
        assert!(d.synthetic(7, 3, &action, 42).is_err());
        let (mut d, mut s, q) = pair();
        s.epoch += 1;
        s.enabled = false;
        s.watch = None;
        d.state(s).unwrap();
        assert!(d.tile(7, 3, &q).is_err());
    }
    use dispd::{
        keys::usage,
        state::{Asked, Config, State},
    };
    use sumi_proto::{
        BUSY, OK,
        screen::login::{CAP, Kind, Message},
    };

    /// At `second`. What comes by itself takes no key in its first half second.
    fn chord(s: &mut State, second: u64, keys: &[u16]) {
        let mut keyboard = sumi_input::Keys::new();
        let at = second * 1_000_000_000;
        for &code in keys {
            s.input(&keyboard.event(code, true, at));
        }
        for &code in keys.iter().rev() {
            s.input(&keyboard.event(code, false, at));
        }
    }

    fn show_login(s: &mut State) {
        let phase = s.form().unwrap().phase;
        s.login_drawn();
        assert!(s.login_displayed(phase, 1));
    }

    fn signed_in() -> State {
        let mut s = State::new(Config {
            width: 1280,
            height: 770,
            full_height: 800,
            crash_key: false,
            log_frames: false,
        });
        s.require_login();
        s.register_desktop().unwrap();
        assert!(s.login_reply(Message::signal(Kind::Ready, 0)).unwrap());
        chord(&mut s, 1, &[usage::LEFT_CTRL, usage::LEFT_ALT, usage::F6]);
        show_login(&mut s);
        for key in [4, usage::ENTER, 5, usage::ENTER] {
            chord(&mut s, 2, &[key]);
        }
        assert!(s.login_message(&mut [0; CAP]).unwrap().is_some());
        let mut accepted = Message::signal(Kind::Accepted, 1);
        accepted.name = "a";
        accepted.ticket = [101; 16];
        assert!(s.login_reply(accepted).unwrap());
        s
    }

    fn request(operation: u8) -> ReviewWatch {
        ReviewWatch {
            session: 33,
            number: 4,
            watch: Watch {
                generation: 3,
                owner: 7,
                target: 8,
                operation,
            },
            requester: "org.sumi.reader".into(),
            destination: "org.sumi.editor".into(),
        }
    }

    #[test]
    fn protected_transitions_revoke_live_capture_and_automation() {
        enum Screen {
            Login,
            Lock,
            Admin,
        }
        for operation in [CAPTURE, AUTOMATE] {
            for screen in [Screen::Login, Screen::Lock, Screen::Admin] {
                let mut s = signed_in();
                s.review_watch(55, request(operation), (8, 16)).unwrap();
                s.review_view().unwrap().arm(5);
                chord(&mut s, 3, &[0x12]); // Allow once.
                let live = s.pending_state().unwrap();
                assert_eq!(live.watch, Some(request(operation).watch));
                s.sent_state();
                let (mut d, _, q) = pair_with(live);
                present(&mut d);
                let action = Perform {
                    target: q.target,
                    epoch: q.epoch,
                    command: 42,
                };
                if operation == CAPTURE {
                    assert_eq!(d.tile(7, 3, &q).unwrap().pixels, vec![0xff000008; 6]);
                } else {
                    d.synthetic(7, 3, &action, 42).unwrap();
                }
                chord(&mut s, 4, &[4]); // Queue ordinary input before the takeover.
                match screen {
                    Screen::Login => {
                        assert!(s.login_reply(Message::signal(Kind::Ended, 1)).unwrap());
                        assert!(!s.form().unwrap().locked);
                        show_login(&mut s);
                    }
                    Screen::Lock => {
                        chord(&mut s, 5, &[usage::LEFT_CTRL, usage::LEFT_ALT, 0x0f]);
                        let locking = s.pending_state().unwrap();
                        assert!(!locking.enabled && locking.watch.is_none());
                        d.state(locking).unwrap();
                        s.sent_state();
                        assert!(s.login_message(&mut [0; CAP]).unwrap().is_some());
                        assert!(s.login_reply(Message::signal(Kind::Locked, 2)).unwrap());
                        assert!(s.form().unwrap().locked);
                        show_login(&mut s);
                    }
                    Screen::Admin => {
                        assert_eq!(
                            s.prompt(
                                41,
                                &[101; 16],
                                Asked {
                                    program: "session 1".into(),
                                    user: "a".into(),
                                    action: "list processes".into()
                                }
                            ),
                            OK
                        );
                        assert!(s.shown_box(6).is_some());
                    }
                }
                let private = s.pending_state().unwrap();
                assert!(private.foreground && !private.enabled && private.watch.is_none());
                let epoch = private.epoch;
                d.state(private).unwrap();
                s.sent_state();
                chord(&mut s, 6, &[5]);
                assert!(s.take_input().is_none());
                for op in [CAPTURE, AUTOMATE] {
                    assert_eq!(s.review_watch(56, request(op), (8, 16)), Err(BUSY));
                }
                // Neither queued requests nor a client guessing the new epoch can proceed.
                for epoch in [q.epoch, epoch] {
                    assert_eq!(d.tile(7, 3, &ReadTile { epoch, ..q }), Err(UNAVAILABLE));
                    assert_eq!(
                        d.synthetic(7, 3, &Perform { epoch, ..action }, 42),
                        Err(UNAVAILABLE)
                    );
                }
            }
        }
    }
}
