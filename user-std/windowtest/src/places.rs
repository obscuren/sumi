//! Where the windows beside the sheet are, and what is wrong with it.

/// The id, x, y, width and height of a window, sorted by the id.
pub type Place = [u64; 5];

/// `open` is the height of the open sheet. Without it each window is where it was.
pub fn wrong(before: &[Place], now: &[Place], open: Option<u32>) -> Option<&'static str> {
    if !before.iter().map(|p| p[0]).eq(now.iter().map(|p| p[0])) {
        return Some("a window is gone or new");
    }
    match open {
        Some(height) if now.iter().any(|p| p[2] < height.into()) => Some("a window made no room"),
        None if before != now => Some("a window is in another place"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const BEFORE: [Place; 2] = [[3, 96, 80, 488, 332], [5, 0, 0, 640, 770]];

    #[test]
    fn a_missing_window_is_not_a_moved_one() {
        let new = [BEFORE[0], BEFORE[1], [6, 0, 300, 100, 100]];
        let other = [BEFORE[0], [6, 0, 0, 640, 770]];
        let low = [[3, 96, 115, 488, 306], [5, 0, 60, 640, 710]];
        for (now, open, told) in [
            (&BEFORE[..], None, None),
            (&low, Some(60), None),
            (&BEFORE[..1], None, Some("gone or new")),
            (&new, None, Some("gone or new")),
            (&other, None, Some("gone or new")),
            (&low[..1], Some(60), Some("gone or new")),
            (&low, None, Some("another place")),
            (&BEFORE, Some(60), Some("no room")),
            (&low, Some(61), Some("no room")),
        ] {
            let found = wrong(&BEFORE, now, open);
            assert_eq!(found.is_some(), told.is_some(), "{now:?}");
            assert!(found.unwrap_or("").contains(told.unwrap_or("")), "{now:?}");
        }
    }
}
