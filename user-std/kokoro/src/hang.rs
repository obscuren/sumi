//! For `cargo xtask starter-check` alone: a Kokoro that never answers. The desktop has to do without it.

/// It returns only if something is wrong with the clock of the guest, and then the check fails.
pub fn hang() {
    let day = std::time::Duration::from_secs(24 * 3600);
    std::thread::sleep(day);
}
