//! The startup-key connection (`startup-key:/admin/display/startup-key`, KuraFS 6J-3): `init`
//! asks whether Shift was held at startup (`STARTUP_KEY`) and is answered once the latch
//! (`dispd::shift`) has decided. On terminal recovery failure init can also
//! request the log screen. Only this connection accepts either request.

use dispd::shift::Ask;
use sumi_proto::HEADER_LEN;
use sumi_proto::header::{Header, set_txid};
use sumi_proto::screen::startup::{SHOW_RECOVERY_LOG, STARTUP_SHIFT_LEN, StartupShift};
use sumi_proto::{BUSY, from_error};
use sumi_rt::Error;
use sumi_rt::clock_get;
use sumi_rt::serve::{Reply, Server};

use super::{Display, close};

/// The most requests kept waiting for the latch (only `init` reaches the connection, and it
/// asks once; the bound keeps a confused client from growing the list).
const ASKS_MAX: usize = 8;

/// The answer `answer` to the request `txid`, as bytes.
fn answer_bytes(answer: StartupShift, txid: u32) -> Result<Vec<u8>, sumi_proto::Status> {
    let mut b = [0u8; HEADER_LEN + STARTUP_SHIFT_LEN];
    let n = answer.encode(&mut b)?;
    set_txid(&mut b, txid)?;
    Ok(b[..n].to_vec())
}

impl Display {
    /// A message that is the startup key's business (`dispd::shift::ask`), with the reply it
    /// gets now; `None` for every other message (handled by the caller, handles untouched).
    pub(super) fn startup_key_request(
        &mut self,
        conn: u64,
        header: &Header,
        msg: &[u8],
        handles: &[sumi_rt::Handle],
    ) -> Option<Option<Reply>> {
        let access = self.access.get(&conn).copied();
        // A Shift question after the deadline gets its answer now. The
        // log request neither polls the latch nor waits in its queue.
        let answer = if header.ordinal == SHOW_RECOVERY_LOG {
            None
        } else {
            self.latch.poll(clock_get())
        };
        let ask = dispd::shift::ask(access, header, msg, handles.len(), answer)?;
        close(handles);
        Some(match ask {
            Ask::ShowRecoveryLog => Some(Reply::status(
                header,
                self.state.show_recovery_log(clock_get()),
            )),
            Ask::Answer(a) => Some(match answer_bytes(a, header.txid) {
                Ok(bytes) => Reply {
                    bytes,
                    handles: Vec::new(),
                },
                Err(status) => Reply::status(header, status),
            }),
            Ask::Wait if self.startup_asks.len() >= ASKS_MAX => Some(Reply::status(header, BUSY)),
            Ask::Wait => {
                self.startup_asks.push((conn, header.txid));
                None
            }
            Ask::Denied => Some(Reply::status(header, from_error(Error::AccessDenied))),
            Ask::Refuse(status) => Some(Reply::status(header, status)),
            Ask::Ignore => None,
        })
    }

    /// Decides the latch when its time has come (logging the answer once) and answers every
    /// request that waited for it.
    pub(super) fn poll_startup_key(&mut self, server: &Server) {
        let Some(answer) = self.latch.poll(clock_get()) else {
            return;
        };
        if !self.startup_said {
            self.startup_said = true;
            self.say(format_args!("startup key: {}", answer.word()));
        }
        for (conn, txid) in std::mem::take(&mut self.startup_asks) {
            let sent = answer_bytes(answer, txid)
                .map_err(|_| Error::Invalid)
                .and_then(|bytes| server.send_event(conn, &bytes));
            if let Err(e) = sent {
                self.say(format_args!("startup key answer not sent: {e:?}"));
            }
        }
    }

    /// The connection `conn` is gone: its waiting requests go with it.
    pub(super) fn startup_asks_gone(&mut self, conn: u64) {
        self.startup_asks.retain(|&(c, _)| c != conn);
    }
}
