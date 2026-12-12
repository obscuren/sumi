//! Typed secrets read past `std`'s standard input buffer (final review M2): `std`'s stdin is a
//! `BufReader` of 8 KiB (`DEFAULT_BUF_SIZE`), whose buffer is never zeroed, so a password read
//! through it stays in freed memory. A read of at least that many bytes into an empty
//! `BufReader` goes past its buffer, straight into the one given: [`SecretBytes`] reads only so,
//! into one buffer of its own, zeroed when it is dropped; it keeps what was typed ahead (the
//! next line) for the next secret, so one is made per program and every secret is read from it.
//! `passwd` reads its passwords through it (`sumi_accounts::read_password_line`).

use std::io::{self, ErrorKind, Read};

use sumi_accounts::Zeroizing;

/// The size of every read: `std`'s stdin buffer's (8 KiB), so that each goes past it.
pub const READ_SIZE: usize = 8 * 1024;

/// The bytes of `input`, read [`READ_SIZE`] at a time into one buffer zeroed when dropped.
pub struct SecretBytes<R> {
    input: R,
    buf: Zeroizing<Vec<u8>>,
    at: usize,
    end: usize,
}

impl<R: Read> SecretBytes<R> {
    pub fn new(input: R) -> SecretBytes<R> {
        SecretBytes {
            input,
            buf: Zeroizing::new(vec![0u8; READ_SIZE]),
            at: 0,
            end: 0,
        }
    }

    /// Where its buffer lies (tests: a read went straight into it).
    #[cfg(test)]
    fn buffer(&self) -> *const u8 {
        self.buf.as_ptr()
    }
}

impl<R: Read> Iterator for SecretBytes<R> {
    type Item = io::Result<u8>;

    fn next(&mut self) -> Option<io::Result<u8>> {
        while self.at == self.end {
            // What was read before is not kept past its use.
            self.buf[..self.end].fill(0);
            self.at = 0;
            self.end = 0;
            match self.input.read(&mut self.buf[..]) {
                Ok(0) => return None,
                Ok(n) => self.end = n,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Some(Err(e)),
            }
        }
        let byte = self.buf[self.at];
        self.at += 1;
        Some(Ok(byte))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::io::BufReader;
    use std::rc::Rc;
    use sumi_accounts::{PasswordLine, read_password_line};

    /// Hands out `text` a piece at a time and notes where each read was asked to go and how
    /// much room it had.
    struct Typed {
        pieces: Vec<&'static [u8]>,
        reads: Rc<RefCell<Vec<(*const u8, usize)>>>,
    }

    impl Read for Typed {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.reads.borrow_mut().push((buf.as_ptr(), buf.len()));
            if self.pieces.is_empty() {
                return Ok(0);
            }
            let piece = self.pieces.remove(0);
            buf[..piece.len()].copy_from_slice(piece);
            Ok(piece.len())
        }
    }

    fn line<R: Read>(bytes: &mut SecretBytes<R>) -> Vec<u8> {
        match read_password_line(bytes).unwrap() {
            PasswordLine::Line(l) => l.to_vec(),
            PasswordLine::TooLong => b"(too long)".to_vec(),
            PasswordLine::End => b"(end)".to_vec(),
        }
    }

    /// Final review M2: through a `BufReader` of `std`'s stdin's size, every read goes past
    /// its buffer, straight into the secret's own (zeroed when dropped), so no typed password
    /// is left in the `BufReader`'s.
    #[test]
    fn reads_go_past_the_stdin_buffer() {
        let reads = Rc::new(RefCell::new(Vec::new()));
        let typed = Typed {
            pieces: vec![b"old\n", b"new\nnew\n"],
            reads: reads.clone(),
        };
        let mut stdin = BufReader::with_capacity(8 * 1024, typed);
        let mut bytes = SecretBytes::new(&mut stdin);
        assert_eq!(line(&mut bytes), b"old");
        // Typed ahead in one read: the second line is kept for the next secret.
        assert_eq!(line(&mut bytes), b"new");
        assert_eq!(line(&mut bytes), b"new");
        assert_eq!(line(&mut bytes), b"(end)");
        let own = bytes.buffer();
        drop(bytes);
        assert!(stdin.buffer().is_empty());
        let reads = reads.borrow();
        assert_eq!(reads.len(), 3, "{reads:?}");
        for &(to, room) in reads.iter() {
            assert_eq!(to, own, "a read went into another buffer: {reads:?}");
            assert!(room >= 8 * 1024, "{reads:?}");
        }
    }
}
