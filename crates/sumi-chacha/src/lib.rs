//! The ChaCha20 block function of RFC 8439 §2.3, for the kernel's random generator
//! (`kernel/src/random.rs`). `no_std`, no allocation, no unsafe code.
#![no_std]

/// The four constant words that begin every state: "expand 32-byte k", little-endian.
const CONSTANTS: [u32; 4] = [0x6170_7865, 0x3320_646e, 0x7962_2d32, 0x6b20_6574];

/// RFC 8439 §2.1: the quarter round on words `a`, `b`, `c`, `d` of `s`.
#[inline(always)]
fn quarter_round(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(12);
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(7);
}

/// The ChaCha20 block of `key`, block `counter` and `nonce`, written to `out` (RFC 8439
/// §2.3): 20 rounds (10 column and 10 diagonal rounds) over the state of the constants, the
/// key, the counter and the nonce, then the state added back in, serialised little-endian.
/// The words are as the RFC reads them from bytes: little-endian.
///
/// A caller that wants a 64-bit block counter (the original ChaCha's) passes its low half as
/// `counter` and its high half as `nonce[0]`: the state is the same.
pub fn block(key: &[u32; 8], counter: u32, nonce: &[u32; 3], out: &mut [u8; 64]) {
    let mut initial = [0u32; 16];
    initial[..4].copy_from_slice(&CONSTANTS);
    initial[4..12].copy_from_slice(key);
    initial[12] = counter;
    initial[13..].copy_from_slice(nonce);
    let mut s = initial;
    for _ in 0..10 {
        quarter_round(&mut s, 0, 4, 8, 12);
        quarter_round(&mut s, 1, 5, 9, 13);
        quarter_round(&mut s, 2, 6, 10, 14);
        quarter_round(&mut s, 3, 7, 11, 15);
        quarter_round(&mut s, 0, 5, 10, 15);
        quarter_round(&mut s, 1, 6, 11, 12);
        quarter_round(&mut s, 2, 7, 8, 13);
        quarter_round(&mut s, 3, 4, 9, 14);
    }
    let (words, _) = out.as_chunks_mut::<4>();
    for (i, word) in words.iter_mut().enumerate() {
        *word = s[i].wrapping_add(initial[i]).to_le_bytes();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Little-endian words of `bytes` (whose length is `4 * N`).
    fn words<const N: usize>(bytes: &[u8]) -> [u32; N] {
        assert_eq!(bytes.len(), 4 * N);
        core::array::from_fn(|i| u32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().unwrap()))
    }

    /// Bytes from hex digits, spaces ignored.
    fn hex<const N: usize>(text: &str) -> [u8; N] {
        let mut out = [0u8; N];
        let mut n = 0;
        for c in text.chars().filter(|c| !c.is_ascii_whitespace()) {
            let digit = c.to_digit(16).expect("a hex digit") as u8;
            out[n / 2] = out[n / 2] << 4 | digit;
            n += 1;
        }
        assert_eq!(n, 2 * N, "{N} bytes of hex");
        out
    }

    #[test]
    fn rfc8439_block_test_vector() {
        // RFC 8439 §2.3.2: key 00 01 … 1f, nonce 00 00 00 09 00 00 00 4a 00 00 00 00, block
        // count 1.
        let key_bytes: [u8; 32] = core::array::from_fn(|i| i as u8);
        let key: [u32; 8] = words(&key_bytes);
        let nonce: [u32; 3] = words(&hex::<12>("000000090000004a00000000"));
        let mut out = [0u8; 64];
        block(&key, 1, &nonce, &mut out);
        let expected = hex::<64>(
            "10f1e7e4d13b5915500fdd1fa32071c4 c7d1f4c733c068030422aa9ac3d46c4e
             d2826446079faa0914c2d705d98b02a2 b5129cd1de164eb9cbd083e8a2503c4e",
        );
        assert_eq!(out, expected);
    }

    #[test]
    fn rfc8439_zero_key_test_vector() {
        // RFC 8439 Appendix A.1, test vector #1: key, nonce and block count all zero.
        let mut out = [0u8; 64];
        block(&[0; 8], 0, &[0; 3], &mut out);
        let expected = hex::<64>(
            "76b8e0ada0f13d90405d6ae55386bd28 bdd219b8a08ded1aa836efcc8b770dc7
             da41597c5157488d7724e03fb8d84a37 6a43b8f41518a11cc387b669b2ee6586",
        );
        assert_eq!(out, expected);
    }
}
