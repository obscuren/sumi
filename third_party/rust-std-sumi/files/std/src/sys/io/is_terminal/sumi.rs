//! `std::io::IsTerminal` on Sumi (phase 7.5b spec §5.1, invariant P7; mounted by patch
//! `0001-sumi-target.patch` in `sys/io/mod.rs`'s `is_terminal`): a standard stream is a
//! terminal when its starter marked it the console's and `std` keeps a connection to the
//! console job (`sys::pal::startup::is_terminal`). A `File` never is: a file connection is no
//! console stream.

use crate::fs::File;
use crate::io::{Stderr, StderrLock, Stdin, StdinLock, Stdout, StdoutLock};
use crate::sys::pal::startup;

/// What `IsTerminal` is asked about (upstream calls `is_terminal(self)` for each type that
/// implements it): which standard stream it is, if one.
pub trait Stream {
    fn standard(&self) -> Option<usize>;
}

impl Stream for File {
    fn standard(&self) -> Option<usize> {
        None
    }
}

macro_rules! standard {
    ($which:expr => $($t:ty),*) => {$(
        impl Stream for $t {
            fn standard(&self) -> Option<usize> {
                Some($which)
            }
        }
    )*};
}

standard!(startup::STDIN => Stdin, StdinLock<'_>);
standard!(startup::STDOUT => Stdout, StdoutLock<'_>);
standard!(startup::STDERR => Stderr, StderrLock<'_>);

pub fn is_terminal(stream: &impl Stream) -> bool {
    stream
        .standard()
        .is_some_and(|which| !startup::is_file(which) && startup::is_terminal(which))
}
