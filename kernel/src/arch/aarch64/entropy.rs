//! FEAT_RNG. Both instructions set Z on failure. A successful zero is valid.
use core::arch::asm;

pub const SEED_NAME: &str = "RNDRRS";
pub const RANDOM_NAME: &str = "RNDR";

pub fn seed_word() -> Option<u64> {
    read(true)
}
pub fn random_word() -> Option<u64> {
    read(false)
}

fn read(reseed: bool) -> Option<u64> {
    let features: u64;
    // SAFETY: privileged ID register read at EL1. Never issue an RNG
    // instruction when ID_AA64ISAR0_EL1.RNDR is absent or reserved.
    unsafe { asm!("mrs {}, id_aa64isar0_el1", out(reg) features, options(nostack, nomem)) };
    if features >> 60 != 1 {
        return None;
    }
    for _ in 0..10 {
        let value: u64;
        let ok: u32;
        // SAFETY: FEAT_RNG was checked on this CPU. Capture NZCV immediately.
        unsafe {
            if reseed {
                asm!("mrs {}, S3_3_C2_C4_1", "cset {:w}, ne", out(reg) value, out(reg) ok, options(nostack));
            } else {
                asm!("mrs {}, S3_3_C2_C4_0", "cset {:w}, ne", out(reg) value, out(reg) ok, options(nostack));
            }
        }
        if ok != 0 {
            return Some(value);
        }
    }
    None
}
