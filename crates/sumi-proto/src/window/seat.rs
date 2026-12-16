//! Negotiated desktop seats. The bootstrap connection is already restricted
//! to windowd. V1 keeps 0x840..0x844 exactly. The new attach transfers two
//! tightly packed CPU images followed by the authenticated seat channel.
//! All submission and feedback messages travel on that channel, without handles.
use super::*;

pub const VERSION: u16 = 2;
pub const SLOTS: usize = 2;
pub const SEPARATE_RELEASE: u32 = 1;
pub const COPY_CLOCK: u32 = 2;
pub const FEATURES: u32 = SEPARATE_RELEASE | COPY_CLOCK;

// Negotiate before giving away the quota. Only an unsupported query allows
// a legacy attach; a malformed success must terminate the handshake.
message!(Query,0x846,false,0,{min:u16,max:u16},v=>v.min!=0 && v.min<=v.max);
message!(Capabilities,0x846,false,0,{version:u16,slots:u8,features:u32},v=>
    v.version==VERSION && v.slots as usize==SLOTS && v.features==FEATURES);
message!(Attach,0x847,false,1,{version:u16,slots:u8},v=>
    v.version==VERSION && v.slots as usize==SLOTS);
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
