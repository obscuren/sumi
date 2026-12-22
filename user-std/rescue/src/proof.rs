//! One local password prompt per protected operation. A source change
//! requires two independent proofs for review and execution.
//! The menu and `kura` share the inspection path. Only the menu asks for
//! an owner's password. Its dedicated tree also carries the inspected
//! destination and the plan. Close on every failure, including cancellation.
#![cfg(any(target_os = "sumi", test))]

use sumi_accounts::{Zeroize, Zeroizing};
use sumi_proto::accounts::{NAME_LEN_MAX, PASSWORD_MAX, Verify};
use sumi_proto::{BAD_MESSAGE, CANCELLED, HEADER_LEN, Header, OK, Status};

#[cfg(target_os = "sumi")]
pub use guest::{ask, send_export};

/// Read past the first excess byte through Enter. Reject the entire field
/// even if a backspace follows overflow. Returning a valid prefix could
/// both verify an unintended password and leave a suffix for the shell.
fn line(
    buf: &mut [u8],
    mut read: impl FnMut(&mut [u8; 1]) -> Result<usize, Status>,
) -> Result<usize, Status> {
    let mut byte = Zeroizing::new([0u8; 1]);
    let mut len = 0;
    let mut overflow = false;
    loop {
        if read(&mut byte)? != 1 {
            return Err(CANCELLED);
        }
        match byte[0] {
            3 | 4 | 27 => return Err(CANCELLED), // Ctrl+C, Ctrl+D, Escape
            b'\r' | b'\n' if len != 0 && !overflow => return Ok(len),
            b'\r' | b'\n' => return Err(CANCELLED),
            8 | 127 => {
                if len != 0 {
                    len -= 1;
                    buf[len].zeroize();
                }
            }
            c if len < buf.len() => {
                buf[len] = c;
                len += 1;
            }
            _ => overflow = true,
        }
    }
}

/// Keep all copies in fixed storage. Only the private channel writer
/// borrows the encoded message. All three buffers are erased on return,
/// before waiting for a verdict or interpreting the tree's answer.
fn collect(
    owner: Option<&str>,
    mut prompt: impl FnMut(&[u8], &mut [u8]) -> Result<usize, Status>,
    send: impl FnOnce(&[u8]) -> Result<(), Status>,
) -> Result<(), Status> {
    let mut login = Zeroizing::new([0; NAME_LEN_MAX]);
    let name = match owner {
        // The menu already read the account name without echo. Never
        // ask for a different identity between selection and copy.
        Some(owner) => owner,
        None => {
            let n = prompt(b"Administrator name: ", &mut login[..])?;
            std::str::from_utf8(login.get(..n).ok_or(CANCELLED)?).map_err(|_| CANCELLED)?
        }
    };
    if !sumi_accounts::files::valid_name(name) {
        return Err(CANCELLED);
    }
    let mut secret = Zeroizing::new([0; PASSWORD_MAX]);
    let n = prompt(b"\r\nPassword: ", &mut secret[..])?;
    let password = secret.get(..n).filter(|p| !p.is_empty()).ok_or(CANCELLED)?;
    let mut msg = Zeroizing::new([0; 512]);
    let n = Verify { name, password }.encode(&mut msg[..])?;
    send(&msg[..n])
}

/// A private prompt may address exactly the owner named for selection,
/// or authorize a previously reviewed copy. Disk admission, polling and
/// public operations cannot trigger this prompt. Return whether the
/// verdict is followed by a potentially long selection scan.
fn owner_question(request: &[u8], name: &str) -> Result<bool, Status> {
    use sumi_proto::kura::rescue::ExportAsk;
    if !sumi_accounts::files::valid_name(name) {
        return Err(BAD_MESSAGE);
    }
    match ExportAsk::decode(request)? {
        ExportAsk::Select { owner, .. } if owner == name => Ok(true),
        ExportAsk::Run { .. } => Ok(false),
        _ => Err(BAD_MESSAGE),
    }
}

/// Only an exact bare OK may start the prompt. After the proof the
/// caller decodes the success body. Errors are always bare headers.
fn answer(sent: Header, bytes: &[u8], handles: u32, begin: bool) -> Result<usize, Status> {
    if begin {
        sumi_proto::rescue::prompt_reply(sent, bytes, handles)?;
        return Ok(HEADER_LEN);
    }
    let h = Header::decode(bytes)?;
    if handles != 0 || sent.txid == 0 || h != sent.reply(h.status) {
        return Err(BAD_MESSAGE);
    }
    if (h.status != OK) != (bytes.len() == HEADER_LEN) {
        return Err(BAD_MESSAGE);
    }
    if h.status != OK {
        return Err(h.status);
    }
    Ok(bytes.len())
}

#[cfg(target_os = "sumi")]
mod guest {
    use super::*;
    use std::io::{self, IsTerminal, Write};
    use std::os::sumi::terminal::{self, Modes, Ready, Terminal};
    use std::time::Duration;
    use sumi_proto::UNAVAILABLE;
    use sumi_proto::header::set_txid;
    use sumi_proto::kura::{
        self, Op, Request,
        rescue::{ActionAsk, ExportAsk, RewindAsk},
    };
    use sumi_proto::rescue::BeginRead;
    use sumi_rt::{
        Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, call, channel_create, channel_read,
        channel_write, clock_get, handle_close, wait_one,
    };

    fn write(bytes: &[u8]) -> Result<(), Status> {
        let mut out = io::stdout().lock();
        out.write_all(bytes)
            .and_then(|_| out.flush())
            .map_err(|_| CANCELLED)
    }

    /// The menu already owns the alternate screen and hides the cursor.
    /// In the shell, temporarily switch screens to keep the prompt out
    /// of scrollback. Neither field is ever written to either screen.
    struct Prompt {
        tty: &'static Terminal,
        was: Modes,
    }

    impl Drop for Prompt {
        fn drop(&mut self) {
            let _ = write(b"\x1b[H\x1b[2J");
            let _ = if self.was == Modes::RAW {
                write(b"\x1b[?25l")
            } else {
                write(b"\x1b[?1049l\x1b[?25h")
            };
            let _ = self.tty.set_modes(self.was);
        }
    }

    impl Prompt {
        fn open(
            tty: &'static Terminal,
            owner: bool,
            action: Option<&ActionAsk>,
        ) -> Result<Self, Status> {
            let was = tty.modes().map_err(|_| CANCELLED)?;
            // Even if already raw, setting modes checks foreground ownership.
            tty.set_modes(Modes::RAW).map_err(|_| CANCELLED)?;
            let prompt = Self { tty, was };
            if was != Modes::RAW {
                write(b"\x1b[?1049h")?;
            }
            if owner {
                write(b"\x1b[H\x1b[2J\x1b[?25hPrivate file recovery\r\nEnter your own password. Input is hidden. Escape cancels.\r\n")?;
            } else if let Some(action) = action {
                let title = match action {
                    ActionAsk::Review(_) => "Review a proposed change",
                    ActionAsk::Apply { .. } => "Authorize the confirmed change",
                };
                write(format!("\x1b[H\x1b[2J\x1b[?25h{title}\r\nBoth fields are hidden. Escape cancels.\r\n\r\n").as_bytes())?;
            } else {
                write(b"\x1b[H\x1b[2J\x1b[?25hRecovery inspection\r\nBoth fields are hidden. Escape cancels.\r\n\r\n")?;
            }
            Ok(prompt)
        }

        fn field(
            &self,
            tree: Handle,
            label: &[u8],
            buf: &mut [u8],
            end: u64,
        ) -> Result<usize, Status> {
            write(label)?;
            line(buf, |byte| {
                loop {
                    let now = clock_get();
                    // This tree has no outstanding call while we ask.
                    // Stop promptly if its service goes away or sends
                    // an unsolicited message before receiving a proof.
                    if now >= end
                        || !matches!(
                            wait_one(tree, SIG_READABLE | SIG_PEER_CLOSED, 0),
                            Err(Error::TimedOut)
                        )
                    {
                        return Err(CANCELLED);
                    }
                    let left = Duration::from_nanos((end - now).min(250_000_000));
                    match self.tty.wait(Some(left)).map_err(|_| CANCELLED)? {
                        Ready::Input => return self.tty.read_input(byte).map_err(|_| CANCELLED),
                        Ready::TimedOut => {}
                        Ready::Event => {
                            self.tty.next_event();
                        }
                    }
                }
            })
        }
    }

    struct End(Handle);

    impl Drop for End {
        fn drop(&mut self) {
            let _ = handle_close(self.0);
        }
    }

    /// Cancel also while the verifier is busy. The console and the
    /// tree have separate wait APIs, so check the console between short
    /// bounded waits. No other thread may read either during this call.
    fn wait(tree: Handle, tty: &Terminal, end: u64) -> Result<(), Status> {
        let mut byte = Zeroizing::new([0u8; 1]);
        loop {
            let now = clock_get();
            if now >= end {
                return Err(CANCELLED);
            }
            match tty.wait(Some(Duration::ZERO)).map_err(|_| CANCELLED)? {
                Ready::Input => {
                    if tty.read_input(&mut byte[..]).map_err(|_| CANCELLED)? != 1
                        || matches!(byte[0], 3 | 4 | 27)
                    {
                        return Err(CANCELLED);
                    }
                }
                Ready::Event => {
                    tty.next_event();
                }
                Ready::TimedOut => {}
            }
            let tick = end.min(now.saturating_add(100_000_000));
            match wait_one(tree, SIG_READABLE | SIG_PEER_CLOSED, tick) {
                Ok(bits) if bits & SIG_READABLE != 0 => return Ok(()),
                Err(Error::TimedOut) => {}
                _ => return Err(UNAVAILABLE),
            }
        }
    }

    /// Dedicate one connection to this inspection or proposal. Use a
    /// separate proof on that same connection to apply the proposal.
    /// Close on failure. BeginRead only permits collecting input.
    /// The password goes to accountd in a single queued Verify event.
    /// The tree request carries only the receiver of that event.
    pub fn ask(tree: Handle, request: &mut [u8], reply: &mut [u8]) -> Result<usize, Status> {
        send_proof(tree, request, reply, None)
    }

    /// The export menu holds one dedicated tree through all steps.
    /// A successful private selection never authorizes the copy. Public
    /// selection may also need to read back a large previous export.
    /// Drop the tree on any failure, including Escape during that wait.
    pub fn send_export(
        tree: Handle,
        request: &mut [u8],
        reply: &mut [u8],
        owner: Option<&str>,
    ) -> Result<usize, Status> {
        if owner.is_some() {
            return send_proof(tree, request, reply, owner);
        }
        if let ExportAsk::Select { owner, .. } = ExportAsk::decode(request)? {
            if !owner.is_empty() || Header::decode(request)? != Header::new(kura::rescue::EXPORT) {
                return Err(BAD_MESSAGE);
            }
            let tty = terminal::current().ok_or(CANCELLED)?;
            // One Select on this connection, with no outstanding calls.
            set_txid(request, u32::MAX)?;
            channel_write(tree, request, &[]).map_err(|_| UNAVAILABLE)?;
            return receive(tree, tty, request, reply, sumi_rt::WAIT_FOREVER);
        }
        let info = call(
            tree,
            request,
            &[],
            reply,
            &mut [],
            sumi_rt::deadline_after(120_000_000_000),
        )
        .map_err(|_| UNAVAILABLE)?;
        if info.handles != 0 {
            return Err(BAD_MESSAGE);
        }
        Ok(info.bytes as usize)
    }

    fn receive(
        tree: Handle,
        tty: &Terminal,
        request: &[u8],
        reply: &mut [u8],
        end: u64,
    ) -> Result<usize, Status> {
        wait(tree, tty, end)?;
        let mut info = MsgInfo::default();
        channel_read(tree, reply, &mut [], &mut info).map_err(|_| UNAVAILABLE)?;
        if clock_get() >= end {
            return Err(CANCELLED);
        }
        let bytes = reply.get(..info.bytes as usize).ok_or(BAD_MESSAGE)?;
        answer(Header::decode(request)?, bytes, info.handles, false)
    }

    fn send_proof(
        tree: Handle,
        request: &mut [u8],
        reply: &mut [u8],
        owner: Option<&str>,
    ) -> Result<usize, Status> {
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            return Err(CANCELLED);
        }
        let tty = terminal::current().ok_or(CANCELLED)?;
        let h = Header::decode(request)?;
        if h != Header::new(h.ordinal) || reply.len() <= HEADER_LEN {
            return Err(BAD_MESSAGE);
        }
        let mut action = None;
        let selecting = match (owner, h.ordinal) {
            (None, kura::MANAGE) if Request::decode(request)?.op == Op::PoolStatus => false,
            (None, kura::rescue::REWIND) => {
                RewindAsk::decode(request)?;
                false
            }
            (None, kura::rescue::ACTION) => {
                action = Some(ActionAsk::decode(request)?);
                false
            }
            (Some(owner), kura::rescue::EXPORT) => owner_question(request, owner)?,
            _ => return Err(BAD_MESSAGE),
        };
        // One deadline to request and submit proof. The service also
        // enforces it at verification and before consuming the verdict.
        // Starting our timer first keeps it inside the service's bound.
        let end = clock_get()
            .checked_add(120_000_000_000)
            .filter(|&t| t != sumi_rt::WAIT_FOREVER)
            .ok_or(CANCELLED)?;
        let mut begin = Zeroizing::new([0; HEADER_LEN + 4 + kura::MAX]);
        let n = BeginRead { request }.encode(&mut begin[..])?;
        let mut status = [0; HEADER_LEN];
        let info =
            call(tree, &mut begin[..n], &[], &mut status, &mut [], end).map_err(|_| UNAVAILABLE)?;
        let sent = Header::decode(&begin[..n])?;
        answer(
            sent,
            status.get(..info.bytes as usize).ok_or(BAD_MESSAGE)?,
            info.handles,
            true,
        )?;
        if clock_get() >= end {
            return Err(CANCELLED);
        }

        let prompt = Prompt::open(tty, owner.is_some(), action.as_ref())?;
        let (writer, reader) = channel_create().map_err(|_| UNAVAILABLE)?;
        let (writer, reader) = (End(writer), End(reader));
        collect(
            owner,
            |label, buf| prompt.field(tree, label, buf, end),
            |msg| channel_write(writer.0, msg, &[]).map_err(|_| UNAVAILABLE),
        )?;
        if matches!(action, Some(ActionAsk::Apply { .. })) {
            write(b"\r\nChecking password and applying the change. Wait for the result.")?;
        } else if selecting {
            write(b"\r\nChecking password and selection. Escape cancels.")?;
        } else {
            write(b"\r\nChecking password...")?;
        }
        if clock_get() >= end {
            return Err(CANCELLED);
        }

        // A distinct transaction id on the dedicated connection pairs
        // this call with its verdict. Split send from wait. Ownership
        // transfers on successful write, even if the reply never comes.
        set_txid(request, (sent.txid ^ 0x8000_0000).max(1))?;
        channel_write(tree, request, &[reader.0]).map_err(|_| UNAVAILABLE)?;
        std::mem::forget(reader);
        // The server spends authority *before* walking the tree and
        // verifying earlier files. Waiting for that work to finish must
        // neither renew the challenge nor cut off a large selection.
        // Escape and loss of the peer still cancel the wait promptly.
        let reply_end = if selecting {
            sumi_rt::WAIT_FOREVER
        } else {
            end
        };
        let result = receive(tree, tty, request, reply, reply_end);
        // Keep the sender open through the verdict. Closing early signals
        // cancellation to the verifier, even after the event was queued.
        drop(writer);
        result
    }
}

#[cfg(test)]
mod tests;
