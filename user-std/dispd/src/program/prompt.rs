//! The prompt connection (`prompt:/admin/display/prompt`, plan 7d Task 5): `privd` asks for
//! the admin box with `PROMPT`; the answer is written when the user presses Enter or Esc, or
//! never if the connection goes first. The box itself is the state's (`state/prompt.rs`) and
//! is drawn by `dispd::adminbox`.

use dispd::adminbox;
use dispd::state::{Answer, Asked};
use sumi_proto::header::{Header, set_txid};
use sumi_proto::screen::{ANSWER_CANCELLED, ANSWER_PASSWORD, PROMPT, Prompt, PromptReply};
use sumi_proto::{OK, UNSUPPORTED};
use sumi_rt::serve::{Reply, Server};
use zeroize::Zeroizing;

use super::Display;

/// The room a [`PromptReply`] takes: its header, the answer and the longest password.
const REPLY_MAX: usize = 512;

impl Display {
    /// A request on a prompt connection: `None` while the box is up (answered later).
    pub(super) fn prompt_request(
        &mut self,
        conn: u64,
        header: &Header,
        msg: &[u8],
    ) -> Option<Reply> {
        if header.ordinal != PROMPT {
            return Some(Reply::status(header, UNSUPPORTED));
        }
        let p = match Prompt::decode(msg) {
            Ok(p) => p,
            Err(status) => return Some(Reply::status(header, status)),
        };
        self.prompt_seq += 1;
        let id = self.prompt_seq;
        let asked = Asked {
            program: p.program.to_string(),
            user: p.user.to_string(),
            action: p.action.to_string(),
        };
        let status = self.state.prompt(id, &p.ticket, asked);
        if status != OK {
            return Some(Reply::status(header, status));
        }
        self.prompts.insert(id, (conn, header.txid));
        None
    }

    /// The prompt connection `conn` is gone: its boxes go with it.
    pub(super) fn prompts_gone(&mut self, conn: u64) {
        let ids: Vec<u64> = self
            .prompts
            .iter()
            .filter(|(_, (c, _))| *c == conn)
            .map(|(&id, _)| id)
            .collect();
        for id in ids {
            self.prompts.remove(&id);
            self.state.prompt_gone(id);
        }
    }

    /// Draws the admin box shown on `screen` over the screen area, and the rim.
    pub(super) fn draw_box(&mut self, screen: u8) {
        let Some(view) = self.state.shown_box(screen) else {
            return;
        };
        let stride = self.info.stride as usize;
        self.output.full();
        self.box_pending = self.state.prompt_id();
        // Phase 9.11 K1e: centred in the screen area clear of the row, which is below it by
        // default and above it on F6 with `dialog_row = top`.
        let area = if screen == dispd::state::DESKTOP {
            self.bands().area
        } else {
            0..self.height
        };
        adminbox::draw(
            &view,
            &mut self.text,
            self.format,
            &mut self.fb[area.start as usize * stride..],
            stride,
            self.width,
            area.end - area.start,
        );
        // Phase 9.11 K1 (decision 3): the rim around the whole output, over a console's
        // picture too (the row's band is the row's to draw).
        self.rim(area);
    }

    /// Writes the answer to box `id`, clearing the bytes that held the password.
    pub(super) fn answer(&mut self, server: &Server, id: u64, answer: Answer) {
        let Some((conn, txid)) = self.prompts.remove(&id) else {
            return;
        };
        let reply = match &answer {
            Answer::Cancelled => PromptReply {
                answer: ANSWER_CANCELLED,
                password: &[],
            },
            Answer::Password(p) => PromptReply {
                answer: ANSWER_PASSWORD,
                password: p.as_bytes(),
            },
        };
        let mut buf = Zeroizing::new(vec![0u8; REPLY_MAX]);
        let written = reply
            .encode(&mut buf)
            .and_then(|len| set_txid(&mut buf, txid).map(|()| len));
        let sent = match written {
            Ok(len) => server.send_event(conn, &buf[..len]),
            Err(_) => Err(sumi_rt::Error::Invalid),
        };
        if let Err(e) = sent {
            self.say(format_args!("the admin box's answer was not sent: {e:?}"));
        }
    }
}
