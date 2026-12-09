//! File descriptor utilities for Sumi: a process has only the standard streams it was started
//! with (`fd:0`–`fd:2`), which `std` keeps.

use crate::{ShellFd, openfiles};

/// Returns the shell's standard streams: on Sumi a process holds no other descriptors.
pub fn try_iter_open_fds() -> impl Iterator<Item = (ShellFd, openfiles::OpenFile)> {
    (0..=2).filter_map(|fd| try_get_file_for_open_fd(fd).map(|file| (fd, file)))
}

/// Returns the standard stream `fd` (0, 1 or 2); any other is none.
///
/// # Arguments
///
/// * `fd` - The file descriptor.
pub fn try_get_file_for_open_fd(fd: ShellFd) -> Option<openfiles::OpenFile> {
    match fd {
        0 => Some(std::io::stdin().into()),
        1 => Some(std::io::stdout().into()),
        2 => Some(std::io::stderr().into()),
        _ => None,
    }
}
