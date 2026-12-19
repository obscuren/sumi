//! Negotiated desktop seats. The bootstrap connection is already restricted
//! to windowd. V1 keeps 0x840..0x844 exactly. The new attach transfers two
//! tightly packed CPU images followed by the authenticated seat channel.
//! All submission and feedback messages travel on that channel, without handles.
use super::*;

pub const VERSION: u16 = 2;
pub const DIRECT_VERSION: u16 = 3;
/// Optional cursor plane on the authenticated seat channel. A cursor
/// acknowledgement never retires an image or completes an app frame.
pub const POINTER_VERSION: u16 = 4;
const POINTER_PLANE: u32 = 16;
pub const DIRECT_CLOCK: u32 = 4;
const TEST_RESIZE: u32 = 8;
pub const SLOTS: usize = 2;
pub const SEPARATE_RELEASE: u32 = 1;
pub const COPY_CLOCK: u32 = 2;
pub const FEATURES: u32 = SEPARATE_RELEASE | COPY_CLOCK;

// Negotiate before giving away the quota. Only an unsupported query allows
// a legacy attach; a malformed success must terminate the handshake.
message!(Query,0x846,false,0,{min:u16,max:u16},v=>v.min!=0 && v.min<=v.max);
message!(Capabilities,0x846,false,0,{version:u16,slots:u8,features:u32},v=>
v.slots as usize==SLOTS && (
    v.version==VERSION && v.features==FEATURES ||
    v.version==DIRECT_VERSION && v.features & !TEST_RESIZE == (FEATURES | DIRECT_CLOCK) ||
    v.version==POINTER_VERSION && v.features & !TEST_RESIZE == (FEATURES | DIRECT_CLOCK | POINTER_PLANE)
));
message!(Attach,0x847,false,1,{version:u16,slots:u8},v=>
    matches!(v.version, VERSION | DIRECT_VERSION | POINTER_VERSION) && v.slots as usize==SLOTS);

impl Capabilities {
    /// F12 is a disposable fixture control. A two-image seat by itself
    /// says nothing about whether the server can decode Resize.
    pub fn test_resize(&self) -> bool {
        matches!(self.version, DIRECT_VERSION | POINTER_VERSION) && self.features & TEST_RESIZE != 0
    }
}

impl Query {
    pub fn negotiate(&self, test_resize: bool) -> Option<Capabilities> {
        self.negotiate_pointer(test_resize, false)
    }

    pub fn negotiate_pointer(&self, test_resize: bool, enabled: bool) -> Option<Capabilities> {
        let version = self.max.min(if enabled {
            POINTER_VERSION
        } else {
            DIRECT_VERSION
        });
        if self.min == 0 || self.min > version || version < VERSION {
            return None;
        }
        let features = if version >= DIRECT_VERSION {
            FEATURES
                | DIRECT_CLOCK
                | (if test_resize { TEST_RESIZE } else { 0 })
                | (if version == POINTER_VERSION {
                    POINTER_PLANE
                } else {
                    0
                })
        } else {
            FEATURES
        };
        Some(Capabilities {
            version,
            slots: SLOTS as u8,
            features,
        })
    }
}
message!(Attached,0x847,false,3,{
    generation:u64,width:u32,height:u32,pitch_bytes:u32,format:u32
},v=>v.generation!=0 && valid_size(v.width,v.height) && v.width<=MAX_WIDTH && v.height<=MAX_HEIGHT
  && v.width.checked_mul(4)==Some(v.pitch_bytes)
  && matches!(v.format,crate::scanout::BGRX|crate::scanout::RGBX));

impl Attached {
    pub fn from_layout(l: &AttachedDesktop) -> Result<Self, Status> {
        let format = match (l.red_shift, l.green_shift, l.blue_shift) {
            (16, 8, 0) => crate::scanout::BGRX,
            (0, 8, 16) => crate::scanout::RGBX,
            _ => return Err(crate::UNSUPPORTED),
        };
        let out = Self {
            generation: l.generation,
            width: l.width,
            height: l.height,
            pitch_bytes: l.stride.checked_mul(4).ok_or(BAD_MESSAGE)?,
            format,
        };
        out.validate()?;
        Ok(out)
    }
    pub fn layout(&self) -> Result<AttachedDesktop, Status> {
        self.validate()?;
        let (red_shift, blue_shift) = if self.format == crate::scanout::BGRX {
            (16, 0)
        } else {
            (0, 16)
        };
        Ok(AttachedDesktop {
            generation: self.generation,
            width: self.width,
            height: self.height,
            stride: self.pitch_bytes / 4,
            red_shift,
            green_shift: 8,
            blue_shift,
        })
    }
}

fn key(generation: u64, epoch: u64, submission: u64, slot: u8) -> bool {
    generation != 0 && epoch != 0 && submission != 0 && (slot as usize) < SLOTS
}

// The CPU producer publishes readiness by sending the message after its
// last write. Damage describes changes to the output, not stale slot pixels.
message!(Submit,0x848,true,0,{
    generation:u64,epoch:u64,submission:u64,slot:u8,damage:Damage
},v=>key(v.generation,v.epoch,v.submission,v.slot) && contained(&v.damage,MAX_WIDTH,MAX_HEIGHT));

// Backend completion can be a framebuffer copy or a device flush. Neither
// implies a physical vblank. Keep the two clock samples separate.
message!(Outcome,0x849,true,0,{
    generation:u64,epoch:u64,submission:u64,slot:u8,presented:bool,copy_ns:u64,backend_ns:u64
},v=>key(v.generation,v.epoch,v.submission,v.slot)
 && if v.presented {v.copy_ns>0 && v.backend_ns>=v.copy_ns}else{v.copy_ns==0 && v.backend_ns==0});

message!(Release,0x84a,true,0,{
    generation:u64,epoch:u64,submission:u64,slot:u8
},v=>key(v.generation,v.epoch,v.submission,v.slot));

// A v3 attachment permits both facts to share a packet when the last
// reader has already retired at success. It carries no CPU copy timestamp.
// Skips, copied frames and any future delayed release retain separate events.
message!(DirectDone,0x84d,true,0,{
    generation:u64,epoch:u64,submission:u64,slot:u8,ready_ns:u64,backend_ns:u64,released_ns:u64
},v=>key(v.generation,v.epoch,v.submission,v.slot)
 && v.ready_ns>0 && v.backend_ns>=v.ready_ns && v.released_ns>=v.backend_ns);

impl DirectDone {
    pub fn release(&self) -> Release {
        Release {
            generation: self.generation,
            epoch: self.epoch,
            submission: self.submission,
            slot: self.slot,
        }
    }
}

// One outstanding request. (x,y) is the hotspot in active output pixels,
// colours are 0x00RRGGBB. The server checks the current mode and epoch.
// A negative acknowledgement has no timings and requires software redraw.
message!(Pointer,0x84e,true,0,{
    generation:u64,epoch:u64,serial:u64,x:u32,y:u32,ink:u32,paper:u32,picking:bool
},v=>v.generation!=0 && v.epoch!=0 && v.serial!=0 && v.x<MAX_WIDTH && v.y<MAX_HEIGHT
 && v.ink<=0xffffff && v.paper<=0xffffff);
message!(PointerDone,0x84f,true,0,{
    generation:u64,epoch:u64,serial:u64,presented:bool,ready_ns:u64,backend_ns:u64
},v=>v.generation!=0 && v.epoch!=0 && v.serial!=0
 && if v.presented { v.ready_ns>0 && v.backend_ns>=v.ready_ns }
 else { v.ready_ns==0 && v.backend_ns==0 });

// When a v4 update has both credits available, deliver its two bodies in
// one packet. Keep the validation of each individual message and require a
// common lifetime. Feedback is still independent for each credit.
impl Field for Submit {
    fn put(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.write(w)
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, Status> {
        Self::read(&Header::new(Self::OP), r)
    }
}
impl Field for Pointer {
    fn put(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.write(w)
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, Status> {
        Self::read(&Header::new(Self::OP), r)
    }
}
message!(SubmitPointer,0x870,true,0,{frame:Submit,pointer:Pointer},v=>
    v.frame.generation==v.pointer.generation && v.frame.epoch==v.pointer.epoch);
impl SubmitPointer {
    pub fn new(frame: Submit, pointer: Pointer) -> Self {
        Self { frame, pointer }
    }
    pub fn parts(self) -> (Submit, Pointer) {
        (self.frame, self.pointer)
    }
}

// A successful Post can release the read loan and the matching pointer
// together. Negative outcomes and staggered completions stay independent.
message!(PostDone,0x871,true,0,{
    generation:u64,epoch:u64,submission:u64,slot:u8,serial:u64,ready_ns:u64,backend_ns:u64
},v=>key(v.generation,v.epoch,v.submission,v.slot)
 && v.serial!=0 && v.ready_ns>0 && v.backend_ns>=v.ready_ns);

impl PostDone {
    pub fn parts(&self) -> (DirectDone, PointerDone) {
        let Self {
            generation,
            epoch,
            submission,
            slot,
            serial,
            ready_ns,
            backend_ns,
        } = *self;
        (
            DirectDone {
                generation,
                epoch,
                submission,
                slot,
                ready_ns,
                backend_ns,
                released_ns: backend_ns,
            },
            PointerDone {
                generation,
                epoch,
                serial,
                presented: true,
                ready_ns,
                backend_ns,
            },
        )
    }
}

// Opt-in desktop fixture only. No ordinary application or legacy seat
// can cause mode changes. Reconfigure names the retiring seat.
message!(Resize,0x84b,true,0,{
    generation:u64,epoch:u64,width:u32,height:u32
},v=>v.generation!=0 && v.epoch!=0 && valid_size(v.width,v.height) && v.width<=MAX_WIDTH && v.height<=MAX_HEIGHT);
message!(Reconfigure,0x84c,true,0,{
    generation:u64,epoch:u64,width:u32,height:u32
},v=>v.generation!=0 && v.epoch!=0 && valid_size(v.width,v.height) && v.width<=MAX_WIDTH && v.height<=MAX_HEIGHT);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::header::set_txid;
    use crate::screen::Rect;

    #[test]
    fn exact_shape_and_message_direction() {
        macro_rules! roundtrip {
            ($t:ident,$v:expr,$request:expr,$handles:expr) => {{
                let value = $v;
                let mut b = [0u8; 2048];
                let len = value.encode(&mut b).unwrap();
                assert_eq!($t::HANDLES, $handles);
                if $request {
                    set_txid(&mut b, 8).unwrap();
                }
                assert_eq!($t::decode(&b[..len]), Ok(value));
                assert_eq!($t::decode(&b[..len + 1]), Err(BAD_MESSAGE));
                for cut in 0..len {
                    assert!($t::decode(&b[..cut]).is_err());
                }
                set_txid(&mut b, if $request { 0 } else { 7 }).unwrap();
                assert!($t::decode(&b[..len]).is_err());
            }};
        }
        roundtrip!(
            PostDone,
            PostDone {
                generation: 1,
                epoch: 2,
                submission: 3,
                slot: 0,
                serial: 9,
                ready_ns: 12,
                backend_ns: 13
            },
            false,
            0
        );
        let frame = Submit {
            generation: 1,
            epoch: 2,
            submission: 4,
            slot: 0,
            damage: Damage {
                rects: alloc::vec![
                    Rect {
                        x: 0,
                        y: 0,
                        w: 1,
                        h: 1
                    };
                    crate::screen::MAX_RECTS
                ],
            },
        };
        let pointer = Pointer {
            generation: 1,
            epoch: 2,
            serial: 3,
            x: 1,
            y: 0,
            ink: 1,
            paper: 2,
            picking: false,
        };
        roundtrip!(
            SubmitPointer,
            SubmitPointer::new(frame.clone(), pointer.clone()),
            false,
            0
        );
        for bad in [
            Pointer {
                generation: 2,
                ..pointer.clone()
            },
            Pointer {
                epoch: 3,
                ..pointer.clone()
            },
            Pointer {
                serial: 0,
                ..pointer
            },
        ] {
            assert!(
                SubmitPointer::new(frame.clone(), bad)
                    .encode(&mut [0; 2048])
                    .is_err()
            );
        }
        roundtrip!(
            Pointer,
            Pointer {
                generation: 1,
                epoch: 2,
                serial: 3,
                x: 1,
                y: 0,
                ink: 0xffffff,
                paper: 0,
                picking: true
            },
            false,
            0
        );
        roundtrip!(
            PointerDone,
            PointerDone {
                generation: 1,
                epoch: 2,
                serial: 3,
                presented: true,
                ready_ns: 1,
                backend_ns: 2
            },
            false,
            0
        );
        roundtrip!(
            Resize,
            Resize {
                generation: 1,
                epoch: 2,
                width: 640,
                height: 480
            },
            false,
            0
        );
        roundtrip!(
            Reconfigure,
            Reconfigure {
                generation: 1,
                epoch: 2,
                width: 640,
                height: 480
            },
            false,
            0
        );
        roundtrip!(Query, Query { min: 2, max: 2 }, true, 0);
        roundtrip!(
            Capabilities,
            Capabilities {
                version: 2,
                slots: 2,
                features: FEATURES
            },
            true,
            0
        );
        roundtrip!(
            Attach,
            Attach {
                version: 2,
                slots: 2
            },
            true,
            1
        );
        let a = Attached {
            generation: 7,
            width: 157,
            height: 91,
            pitch_bytes: 628,
            format: crate::scanout::RGBX,
        };
        assert_eq!(Attached::from_layout(&a.layout().unwrap()).unwrap(), a);
        roundtrip!(Attached, a, true, 3);
        roundtrip!(
            Submit,
            Submit {
                generation: 3,
                epoch: 7,
                submission: 12,
                slot: 1,
                damage: Damage {
                    rects: alloc::vec![Rect {
                        x: 2,
                        y: 3,
                        w: 1,
                        h: 1
                    }]
                }
            },
            false,
            0
        );
        roundtrip!(
            Outcome,
            Outcome {
                generation: 3,
                epoch: 7,
                submission: 12,
                slot: 1,
                presented: true,
                copy_ns: 101,
                backend_ns: 102
            },
            false,
            0
        );
        roundtrip!(
            DirectDone,
            DirectDone {
                generation: 1,
                epoch: 3,
                submission: 4,
                slot: 1,
                ready_ns: 5,
                backend_ns: 7,
                released_ns: 8
            },
            false,
            0
        );
        roundtrip!(
            Release,
            Release {
                generation: 3,
                epoch: 7,
                submission: 12,
                slot: 1
            },
            false,
            0
        );
    }

    #[test]
    fn two_images_do_not_enable_the_fixture_resize_key() {
        let mut wire = [0; 64];
        for max in [VERSION, DIRECT_VERSION] {
            for fixture in [false, true] {
                let caps = Query { min: VERSION, max }.negotiate(fixture).unwrap();
                let n = caps.encode(&mut wire).unwrap();
                set_txid(&mut wire, 1).unwrap();
                let received = Capabilities::decode(&wire[..n]).unwrap();
                assert_eq!(received.slots as usize, SLOTS);
                assert_eq!(received.test_resize(), fixture && max == DIRECT_VERSION);
            }
        }
        let v2 = Capabilities {
            version: VERSION,
            slots: 2,
            features: FEATURES | TEST_RESIZE,
        };
        assert!(!v2.test_resize());
        assert!(v2.encode(&mut wire).is_err());
    }

    #[test]
    fn cursor_is_explicit_and_never_uses_frame_or_handle_credit() {
        let q = Query {
            min: VERSION,
            max: POINTER_VERSION,
        };
        for resize in [false, true] {
            assert_eq!(q.negotiate_pointer(resize, false), q.negotiate(resize));
            for max in [VERSION, DIRECT_VERSION] {
                let older = Query { min: VERSION, max };
                assert_eq!(
                    older.negotiate_pointer(resize, true),
                    older.negotiate(resize)
                );
            }
            let caps = q.negotiate_pointer(resize, true).unwrap();
            assert_eq!(caps.version, POINTER_VERSION);
            assert_eq!(caps.test_resize(), resize);
            let mut buf = [0; 128];
            assert!(caps.encode(&mut buf).is_ok());
            for bad in [
                Capabilities {
                    version: DIRECT_VERSION,
                    ..caps.clone()
                },
                Capabilities {
                    features: caps.features ^ POINTER_PLANE,
                    ..caps.clone()
                },
                Capabilities {
                    features: caps.features | 128,
                    ..caps.clone()
                },
            ] {
                assert!(bad.encode(&mut buf).is_err());
            }
        }
        let p = Pointer {
            generation: 10,
            epoch: 9,
            serial: 1,
            x: 0,
            y: 0,
            ink: 0,
            paper: 0xffffff,
            picking: false,
        };
        let mut buf = [0; 128];
        for bad in [
            Pointer {
                generation: 0,
                ..p.clone()
            },
            Pointer {
                epoch: 0,
                ..p.clone()
            },
            Pointer {
                serial: 0,
                ..p.clone()
            },
            Pointer {
                x: MAX_WIDTH,
                ..p.clone()
            },
            Pointer {
                y: MAX_HEIGHT,
                ..p.clone()
            },
            Pointer {
                ink: 1 << 24,
                ..p.clone()
            },
            Pointer {
                paper: u32::MAX,
                ..p
            },
        ] {
            assert!(bad.encode(&mut buf).is_err());
        }
        let no = PointerDone {
            generation: 1,
            epoch: 1,
            serial: 1,
            presented: false,
            ready_ns: 0,
            backend_ns: 0,
        };
        assert!(no.encode(&mut buf).is_ok());
        for bad in [
            PointerDone {
                presented: true,
                ..no.clone()
            },
            PointerDone {
                ready_ns: 1,
                backend_ns: 1,
                ..no.clone()
            },
            PointerDone {
                presented: true,
                ready_ns: 2,
                backend_ns: 1,
                ..no
            },
        ] {
            assert!(bad.encode(&mut buf).is_err());
        }
    }

    #[test]
    fn direct_timing_requires_explicit_opt_in_and_ordered_release() {
        let v2 = Query {
            min: VERSION,
            max: VERSION,
        }
        .negotiate(false)
        .unwrap();
        assert_eq!((v2.version, v2.features), (VERSION, FEATURES));
        let v3 = Query {
            min: VERSION,
            max: DIRECT_VERSION,
        }
        .negotiate(false)
        .unwrap();
        assert_eq!(
            (v3.version, v3.features),
            (DIRECT_VERSION, FEATURES | DIRECT_CLOCK)
        );
        assert!(Query { min: 4, max: 5 }.negotiate(false).is_none());
        let mut bytes = [0; 128];
        assert!(
            Capabilities {
                version: VERSION,
                ..v3
            }
            .encode(&mut bytes)
            .is_err()
        );
        let done = DirectDone {
            generation: 1,
            epoch: 3,
            submission: 4,
            slot: 1,
            ready_ns: 5,
            backend_ns: 7,
            released_ns: 8,
        };
        for bad in [
            DirectDone {
                ready_ns: 0,
                ..done.clone()
            },
            DirectDone {
                backend_ns: 4,
                ..done.clone()
            },
            DirectDone {
                released_ns: 6,
                ..done.clone()
            },
        ] {
            assert!(bad.encode(&mut bytes).is_err());
        }
    }

    #[test]
    fn reject_invalid_layout_slot_flags_and_time() {
        let mut b = [0; 200];
        assert!(
            Capabilities {
                version: VERSION,
                slots: 2,
                features: FEATURES | 128
            }
            .encode(&mut b)
            .is_err()
        );
        assert!(
            Attach {
                version: 1,
                slots: 2
            }
            .encode(&mut b)
            .is_err()
        );
        assert!(
            Attached {
                generation: 7,
                width: 640,
                height: 480,
                pitch_bytes: 640,
                format: crate::scanout::BGRX
            }
            .layout()
            .is_err()
        );
        assert!(
            Release {
                generation: 1,
                epoch: 1,
                submission: 1,
                slot: 2
            }
            .encode(&mut b)
            .is_err()
        );
        assert!(
            Outcome {
                generation: 1,
                epoch: 1,
                submission: 1,
                slot: 0,
                presented: true,
                copy_ns: 7,
                backend_ns: 6
            }
            .encode(&mut b)
            .is_err()
        );
    }
}
