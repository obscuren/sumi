//! How long the desktop has been on the screen, all in all. `appd` gives a
//! program that starts a time of this clock, not of the one on the wall.
#[derive(Default)]
pub struct Seen {
    before: u64,
    since: Option<u64>,
}
impl Seen {
    pub fn now(&self) -> bool {
        self.since.is_some()
    }
    /// The desktop is on the screen from `now` on, or is not any more. Saying the
    /// same again changes nothing.
    pub fn set(&mut self, on: bool, now: u64) {
        match self.since {
            None if on => self.since = Some(now),
            Some(_) if !on => {
                self.before = self.total(now);
                self.since = None;
            }
            _ => (),
        }
    }
    pub fn total(&self, now: u64) -> u64 {
        let current = self.since.map_or(0, |since| now.saturating_sub(since));
        self.before.saturating_add(current)
    }
}
