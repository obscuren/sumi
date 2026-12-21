//! The boot latch (KuraFS 6L-2b; invariant K-L2): which sealed system this boot's storage
//! service serves, kept across its restarts within the boot.
//!
//! `kurafsd` chooses the system once per boot: its first start consumes an armed trial and
//! serves it, else the record's default (`sumi_kurafs::Pool::system_to_serve`). The proof of
//! the consumed trial (`StartedTrial`) lives only in that process, and a restart
//! (`restart = always`; the Kura image restarts it on purpose, R62) must serve the same system
//! rather than drop back to the default or consume a trial armed for the next boot. So `init`
//! makes one memory object at boot, the latch, keeps it for the whole boot (it never closes
//! it), and lends a duplicate to each normal start of the storage service
//! (`sumi_config::DISK_HOLDER` without `rescue`) as the bootstrap handle [`BOOT_LATCH`]:
//! writable while the latch is still [`Latch::Empty`], read-only once it holds anything, so
//! after the first record no later start can change it. Nothing on disk changes (Q10).
//!
//! The latch is [`LATCH_LEN`] bytes at offset 0: all zero is [`Latch::Empty`] (a fresh
//! object, nothing chosen yet); `[1, 0 × 15, uuid × 16]` is [`Latch::System`]. A trial has tag 3 and a second marker at byte 1,
//! followed by fourteen zeroes and the same UUID field. Anything else
//! is [`Latch::Damaged`], which serves nothing (no guess). [`set`] is what `init` tests to
//! decide the rights: any byte not zero.

/// Private argument init adds to the login service on a trial boot.
/// This only requests a notice and never conveys selection authority.
pub const TRIAL_BOOT_ARG: &str = "--trial-boot";

/// The bootstrap handle name of the boot latch.
pub const BOOT_LATCH: &str = "boot_latch";
/// The latch's length, from offset 0 of its memory object.
pub const LATCH_LEN: usize = 32;
/// The tag of a recorded system (byte 0).
const SYSTEM: u8 = 1;
// One damaged tag byte must never turn a default into a trial or vice versa.
const TRIAL: u8 = 3;
const TRIAL_MARK: u8 = 0xa5;

/// What a latch holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Latch {
    /// Nothing recorded: no start of this boot has chosen a system yet.
    Empty,
    /// A start of this boot serves the sealed system with this volume uuid.
    System([u8; 16]),
    /// The initial start served a trial. Its UUID still selects the same
    /// system on restarts, even if an administrator has since kept it.
    Trial([u8; 16]),
    /// Bytes no start writes: refused, never read as a choice.
    Damaged,
}

/// The latch bytes recording `uuid`.
pub fn encode(uuid: [u8; 16]) -> [u8; LATCH_LEN] {
    let mut out = [0; LATCH_LEN];
    out[0] = SYSTEM;
    out[16..].copy_from_slice(&uuid);
    out
}

/// Record a trial that was actually selected. A consumed attempt that
/// fell back to the default must use [`encode`] instead.
pub fn encode_trial(uuid: [u8; 16]) -> [u8; LATCH_LEN] {
    let mut out = encode(uuid);
    out[0] = TRIAL;
    out[1] = TRIAL_MARK;
    out
}

/// What the latch bytes `bytes` hold.
pub fn decode(bytes: &[u8; LATCH_LEN]) -> Latch {
    let (head, uuid) = bytes.split_at(16);
    match head.split_first() {
        Some((&SYSTEM, pad)) if pad.iter().all(|&b| b == 0) => {
            let mut out = [0; 16];
            out.copy_from_slice(uuid);
            Latch::System(out)
        }
        Some((&TRIAL, [TRIAL_MARK, pad @ ..])) if pad.iter().all(|&b| b == 0) => {
            let mut out = [0; 16];
            out.copy_from_slice(uuid);
            Latch::Trial(out)
        }
        _ if bytes.iter().all(|&b| b == 0) => Latch::Empty,
        _ => Latch::Damaged,
    }
}

/// Whether the latch holds anything (`init` then lends it read-only).
pub fn set(bytes: &[u8; LATCH_LEN]) -> bool {
    bytes.iter().any(|&b| b != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_complete_trial_tag_reports_a_trial() {
        let id = [77; 16];
        let good = encode_trial(id);
        assert!(set(&good));
        assert_eq!(decode(&good), Latch::Trial(id));
        for offset in 0..16 {
            let mut torn = good;
            torn[offset] ^= 1;
            assert_eq!(decode(&torn), Latch::Damaged);
        }
        let mut ordinary = encode(id);
        ordinary[0] = good[0];
        assert_eq!(decode(&ordinary), Latch::Damaged);
    }

    #[test]
    fn a_recorded_system_round_trips_and_nothing_else_reads_as_one() {
        for uuid in [[0; 16], [0xa1; 16], core::array::from_fn(|i| i as u8)] {
            let bytes = encode(uuid);
            assert_eq!(decode(&bytes), Latch::System(uuid));
            assert!(set(&bytes));
        }
        let empty = [0; LATCH_LEN];
        assert_eq!(decode(&empty), Latch::Empty);
        assert!(!set(&empty));
        // Every single byte changed from a record, or set on an empty latch, is damage
        // unless it only changes the uuid.
        let good = encode([0xa1; 16]);
        for at in 0..LATCH_LEN {
            for value in [0u8, 2, 0xff] {
                let mut bytes = good;
                if bytes[at] == value {
                    continue;
                }
                bytes[at] = value;
                let got = decode(&bytes);
                if at >= 16 {
                    assert!(matches!(got, Latch::System(_)), "{at} {value}");
                } else {
                    assert_eq!(got, Latch::Damaged, "{at} {value}");
                }
            }
            let mut bytes = empty;
            bytes[at] = 1;
            let want = if at == 0 {
                Latch::System([0; 16])
            } else {
                Latch::Damaged
            };
            assert_eq!(decode(&bytes), want, "{at}");
            assert!(set(&bytes));
        }
    }
}
