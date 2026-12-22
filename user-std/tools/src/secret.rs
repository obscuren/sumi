//! Typed secrets read past `std`'s standard input buffer (final review M2): `std`'s stdin is a
//! `BufReader` of 8 KiB (`DEFAULT_BUF_SIZE`), whose buffer is never zeroed, so a password read
//! through it stays in freed memory. A read of at least that many bytes into an empty
//! `BufReader` goes past its buffer, straight into the one given: [`SecretBytes`] reads only so,
//! into one buffer of its own, zeroed when it is dropped; it keeps what was typed ahead (the
//! next line) for the next secret, so one is made per program and every secret is read from it.
//! `passwd` reads its passwords through it (`sumi_accounts::read_password_line`).

use std::io::{self, ErrorKind, Read, Write};
use std::process::ExitCode;

use sumi_accounts::{PASSWORD_MAX, PasswordLine, Zeroizing, new_password_ok, read_password_line};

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

    /// Print `prompt` and read one line into a buffer cleared on drop.
    /// The caller must disable terminal echo first. EOF before a line,
    /// read failure or an overlong line returns `None`.
    pub fn read_secret(&mut self, prompt: &str) -> Option<Zeroizing<Vec<u8>>> {
        print!("{prompt}");
        let _ = std::io::stdout().flush();
        // One buffer of the longest password and its line end, never grown: a growing one would
        // free earlier copies unzeroed (task 5 review M11, final re-review N5). Read past
        // `std`'s stdin buffer, which would keep a copy (final review M2).
        let read = read_password_line(self);
        // The newline was not echoed.
        println!();
        match read {
            Ok(PasswordLine::Line(line)) => Some(line),
            Ok(PasswordLine::TooLong) => {
                eprintln!("passwd: a password is at most {PASSWORD_MAX} bytes");
                None
            }
            Ok(PasswordLine::End) | Err(_) => None,
        }
    }

    /// Read and confirm a replacement password with the caller's echo
    /// guard held. Both `passwd` paths stop with exit status 1 on invalid
    /// input. Only the replacement is subject to the new-password policy.
    pub fn new_password(&mut self) -> Result<Zeroizing<Vec<u8>>, ExitCode> {
        let first = self
            .read_secret("New password: ")
            .ok_or(ExitCode::from(1))?;
        let again = self
            .read_secret("New password again: ")
            .ok_or(ExitCode::from(1))?;
        if !new_password_ok(&first) {
            eprintln!("passwd: a password must contain 1 to {PASSWORD_MAX} bytes");
            return Err(ExitCode::from(1));
        }
        if *first != *again {
            eprintln!("passwd: passwords differ. Nothing changed.");
            return Err(ExitCode::from(1));
        }
        Ok(first)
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

    /// Both password-change paths use the same two prompts. Refuse even
    /// matching out-of-range answers before constructing either RPC.
    #[test]
    fn passwd_only_accepts_matching_new_passwords_of_one_to_256_bytes() {
        use sumi_proto::accounts::{ChangeOwn, SetPassword};

        let longest = "é".repeat(128);
        for value in ["x", longest.as_str()] {
            let input = format!("{value}\r\n{value}\n");
            let mut reader = SecretBytes::new(input.as_bytes());
            let got = reader.new_password().expect("allowed length");
            assert!(got.as_slice() == value.as_bytes());
            // The same input must fit both request bodies, even when
            // the old password also fills its entire field.
            let mut bytes = Zeroizing::new([0; 1024]);
            let own = ChangeOwn {
                old: longest.as_bytes(),
                new: &got,
            };
            let n = own.encode(&mut bytes[..]).unwrap();
            assert_eq!(ChangeOwn::decode(&bytes[..n]).unwrap(), own);
            let other = SetPassword {
                name: "carol",
                new: &got,
            };
            let n = other.encode(&mut bytes[..]).unwrap();
            assert_eq!(SetPassword::decode(&bytes[..n]).unwrap(), other);
        }
        let over = format!("{longest}x");
        for (first, again) in [
            ("", ""),
            (over.as_str(), over.as_str()),
            (longest.as_str(), over.as_str()),
            ("x", "y"),
        ] {
            let input = format!("{first}\n{again}\n");
            let mut reader = SecretBytes::new(input.as_bytes());
            assert!(
                reader.new_password().is_err(),
                "{} then {} bytes",
                first.len(),
                again.len()
            );
        }
    }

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
