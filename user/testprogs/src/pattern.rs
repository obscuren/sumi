//! The bytes the network tools' guest checks send each other (phase 11 milestone 4, Task 12):
//! what stands at each place is known without the other side, so a program that receives them
//! can say which byte was lost, doubled or changed. Text in lines of [`LINE`] bytes, so that a
//! shell can hold it too, and each line starts with its own number.
//!
//! No crate of its own: `httpfake` and `ncpeer` include it, and xtask, whose tests run it on the
//! host.

/// The bytes of a line, its end included.
const LINE: usize = 64;
/// The digits of a line's number, in hexadecimal.
const DIGITS: usize = 8;

/// The byte at `at`.
pub fn byte(at: usize) -> u8 {
    let (line, column) = (at / LINE, at % LINE);
    match column {
        // The mask leaves one digit: fits.
        0..DIGITS => b"0123456789abcdef"[(line >> (4 * (DIGITS - 1 - column))) & 0xf],
        c if c == LINE - 1 => b'\n',
        // Under 26: fits.
        c => b'a' + ((line + c) % 26) as u8,
    }
}

/// The first `len` bytes.
pub fn first(len: usize) -> impl Iterator<Item = u8> {
    (0..len).map(byte)
}

/// Where the first byte of `got` that is not the pattern's from `at` on stands.
// The web servers only send.
#[allow(dead_code)]
pub fn differs(at: usize, got: &[u8]) -> Option<usize> {
    (at..)
        .zip(got)
        .find(|&(i, &b)| b != byte(i))
        .map(|(i, _)| i)
}
