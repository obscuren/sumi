use super::*;
use crate::seen::Seen;

#[test]
fn only_the_time_on_the_screen_counts() {
    let mut s = Seen::default();
    assert!(!s.now());
    assert_eq!(s.total(5), 0);
    s.set(false, 6);
    s.set(true, 10);
    assert!(s.now());
    assert_eq!(s.total(10), 0);
    s.set(true, 15);
    assert_eq!(s.total(17), 7);
    s.set(false, 20);
    assert!(!s.now());
    s.set(false, 900);
    assert_eq!(s.total(1000), 10);
    s.set(true, 1000);
    assert_eq!(s.total(1003), 13);
    // A clock that goes back takes nothing away.
    assert_eq!(s.total(1), 10);
}

/// The lock, another console and a question of the system all come as a seat that is not enabled.
#[test]
fn a_seat_that_is_not_enabled_is_not_on_the_screen() {
    let mut desk = Desk::default();
    assert!(desk.unseen());
    for (epoch, foreground, enabled) in [
        (1, true, true),
        (2, false, false),
        (3, true, true),
        (4, true, false),
        (5, true, true),
    ] {
        let state = SeatState {
            epoch,
            foreground,
            enabled,
            watch: None,
        };
        desk.state(state).unwrap();
        assert_eq!(desk.unseen(), !enabled);
    }
}

/// The hub is built for Sumi only, so this reads its text.
#[test]
fn the_hub_answers_with_the_time_since_the_place_was_taken() {
    let words = |text: &str| {
        let code = text.lines().map(|line| line.split("//").next().unwrap());
        let words: Vec<_> = code.flat_map(str::split_whitespace).collect();
        words.join(" ")
    };
    let hub = words(include_str!("../program/hub.rs"));
    let look = "pub fn look(&mut self, desk: &Desk) { \
         if self.seen.now() == desk.unseen() { \
         self.seen.set(!desk.unseen(), sumi_rt::clock_get()); } }";
    assert!(hub.contains(look));
    let step = "state: &SeatState) { self.look(desk); desk.lease(self.sheet().is_some()); \
         self.apply(|c| {";
    assert!(hub.contains(step));
    // Both kinds of places.
    let from = "from: self.seen.total(sumi_rt::clock_get()),";
    assert_eq!(hub.matches(from).count(), 2);
    let ends = "EXIT | starting::LATE => { let i = self .slots .iter() \
         .position(|s| s.owner == conn && s.binding == b) .ok_or(NOT_FOUND)?; \
         let why = if h.ordinal == EXIT { \"ended by its broker\" } else { \
         \"no answer in time\" }; self.forget(i, why); b }";
    assert!(hub.contains(ends));
    let scope = words(include_str!("../program/hub/scope.rs"));
    let shown = "fn shown(&self, conn: u64, h: Header, b: &[u8], info: &MsgInfo) -> Result<Reply, Status> { \
         if h.txid == 0 || h.status != OK || h.flags != 0 || info.handles != 0 { \
         return Err(BAD_MESSAGE); } \
         let binding = Binding::decode(b)?; \
         if self.hub.brokers.get(&conn) != Some(&info.stamp) { \
         return Err(from_error(Error::AccessDenied)); } \
         let mut slots = self.hub.slots.iter(); \
         let slot = slots .find(|s| s.owner == conn && s.binding == binding && s.client.is_some()) \
         .ok_or(NOT_FOUND)?; \
         let seen = &self.hub.seen; \
         let shown = Shown { \
         time_ns: seen.total(sumi_rt::clock_get()).saturating_sub(slot.from), \
         now: seen.now(), }; \
         let mut reply = Reply::status(&h, OK); \
         reply.bytes = starting::encode(&h.reply(OK), shown)?.to_vec(); \
         Ok(reply) }";
    assert!(scope.contains(shown));
    let asked = "&& h.ordinal == starting::SHOWN { \
         for &end in handles { let _ = handle_close(end); } \
         return (h.txid != 0).then(|| { self.shown(conn, h, b, info) \
         .unwrap_or_else(|e| Reply::status(&h, e)) }); }";
    assert!(scope.contains(asked));
    // First of all, so that a place is taken by the clock of this moment.
    let request = "handles: &[Handle], ) -> Option<Reply> { self.hub.look(self.desk);";
    assert!(scope.contains(request));
}
