//! Authentication and timeout handling for the private consent node.
//! A review has exactly one caller and one answer. A lost connection,
//! input reset, expired timer or foreground switch cannot grant anything.
use super::*;
use sumi_proto::app::consent::picker::{PICK, Pick, Selection};
use sumi_proto::app::consent::{Answer, Choice, Review, Token};
use sumi_proto::window::watch::ReviewWatch;
pub(super) struct Pending {
    picker: bool,
    pub conn: u64,
    watch: bool,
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
        let picker = h.ordinal == PICK;
        let token = if h.ordinal == ReviewWatch::OP {
            let q = ReviewWatch::decode(msg)?;
            let token = Token {
                session: q.session,
                number: q.number,
            };
            self.state.review_watch(conn, q, self.cache.cell_size())?;
            token
        } else if picker {
            let q = Pick::decode(msg)?;
            self.state.picker(q, self.cache.cell_size())?;
            q.token
        } else {
            let q = Review::decode(msg)?;
            self.state.review(q, self.cache.cell_size())?;
            q.token
        };
        self.review = Some(Pending {
            conn,
            txid: h.txid,
            watch: h.ordinal == ReviewWatch::OP,
            token,
            picker,
            until: deadline_after(120 * SECOND),
        });
        Ok(())
    }
    pub(super) fn draw_review(&mut self) {
        // Phase 9.11 K1e: with `dialog_row = top` the sheet is placed below the row, in the
        // same rows it would take above the row by default.
        let top = if self.row_on_top() {
            self.info.height - self.height
        } else {
            0
        };
        let Some(view) = self.state.review_view() else {
            return;
        };
        let stride = self.info.stride as usize;
        let size = (self.width, self.info.height - top);
        if view.draw(
            &mut self.text,
            self.format,
            &mut self.fb[top as usize * stride..],
            stride,
            size,
        ) {
            self.output.full();
            if view.needs_arm() {
                self.review_pending = self.state.desktop_state().map(|s| s.epoch);
            }
        }
    }
    pub(super) fn consent_reply(&mut self, server: &Server, token: Token, mut choice: Choice) {
        let Some(p) = self.review.take_if(|p| p.token == token) else {
            return;
        };
        if self.state.front() != dispd::state::DESKTOP
            || !self.state.has_desktop()
            || clock_get() >= p.until
        {
            choice = Choice::Cancel;
        }
        if p.watch && (choice != Choice::Once || self.state.watch().is_none()) {
            self.state.stop_owner(p.conn);
            if choice == Choice::Once {
                choice = Choice::Cancel
            }
        }
        let mut b = [0; 64];
        let result = if p.picker {
            let selection = match choice {
                Choice::Once => Selection::First,
                Choice::Remember => Selection::Second,
                Choice::Deny => Selection::Next,
                _ => Selection::Cancel,
            };
            selection.encode(token, &mut b)
        } else {
            (Answer { token, choice }).encode(&mut b)
        };
        if let Ok(n) = result
            && set_txid(&mut b, p.txid).is_ok()
            && server.send_event(p.conn, &b[..n]).is_ok()
        {
            return;
        }
        if p.watch {
            self.state.stop_owner(p.conn)
        }
    }
}
