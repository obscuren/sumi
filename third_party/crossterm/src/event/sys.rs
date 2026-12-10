#[cfg(all(unix, feature = "event-stream"))]
pub(crate) use unix::waker::Waker;
#[cfg(all(windows, feature = "event-stream"))]
pub(crate) use windows::waker::Waker;

// Sumi: Unix's escape parser reads the console's key input too.
#[cfg(any(unix, target_os = "sumi"))]
pub(crate) mod unix;
#[cfg(windows)]
pub(crate) mod windows;
