//! Authentication and timeout handling for the private consent node.
//! A review has exactly one caller and one answer. A lost connection,
//! input reset, expired timer or foreground switch cannot grant anything.
use super::*;
use sumi_proto::app::consent::{Answer, Choice, Review, Token};
pub(super) struct Pending {
    pub conn: u64,
    txid: u32,
    token: Token,
    pub until: u64,
}
impl Display {
    pub(super) fn ask_consent(&mut self, conn: u64, h: Header, msg: &[u8]) -> Result<(), Status> {
        if h.txid == 0 {
            return Err(BAD_MESSAGE);
        }
        if self.review.is_some() {
            return Err(sumi_proto::BUSY);
        }
        let q = Review::decode(msg)?;
        self.state.review(q, self.cache.cell_size())?;
        self.review = Some(Pending {
            conn,
            txid: h.txid,
            token: q.token,
            until: deadline_after(120 * SECOND),
        });
        Ok(())
    }
    pub(super) fn draw_review(&mut self) {
        let Some(view) = self.state.review_view() else {
            return;
        };
        if view.draw(&mut self.cache, self.fb, self.info.stride as usize) {
            view.arm(clock_get());
            self.say(format_args!("protected review shown"));
        }
    }
    pub(super) fn consent_reply(&mut self, server: &Server, token: Token, mut choice: Choice) {
        let Some(p) = self.review.take() else { return };
        if p.token != token {
            return;
        }
        if self.state.front() != dispd::state::DESKTOP
            || !self.state.has_desktop()
            || clock_get() >= p.until
        {
            choice = Choice::Cancel;
        }
        let mut b = [0; 64];
        if let Ok(n) = (Answer { token, choice }).encode(&mut b)
            && set_txid(&mut b, p.txid).is_ok()
        {
            let _ = server.send_event(p.conn, &b[..n]);
        }
    }
}
