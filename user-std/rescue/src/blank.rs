//! The local console's blank installation path. Only the inherited
//! service connection can propose this operation. Existing pools use
//! the entirely separate administrator-protected reinstall protocol.

use crate::Update;
use crate::change::{choose_with_notice, type_confirmation};
use crate::dialogue::{Console, Error, Flow, rows, screen};
use sumi_proto::kura::rescue::blank::{Ask, MAX, Reply, phrase};
use sumi_proto::{BAD_MESSAGE, Header, OK, Status};

/// A capability handed directly to the foreground program by rescued.
/// Each call must assign a new transaction ID before sending.
pub trait Connection {
    fn exchange(&mut self, request: &mut [u8], reply: &mut [u8]) -> Result<usize, Status>;
}

fn ask(link: &mut impl Connection, q: Ask) -> Result<Reply, Status> {
    let mut msg = [0; 64];
    let len = q.encode(&mut msg)?;
    let mut response = vec![0; MAX];
    let n = link.exchange(&mut msg[..len], &mut response)?;
    let h = Header::decode(&msg[..len])?;
    let data = response.get(..n).ok_or(BAD_MESSAGE)?;
    if h.txid == 0 || Header::decode(data)? != h.reply(OK) {
        return Err(BAD_MESSAGE);
    }
    Reply::decode(data)
}

fn session(ui: &mut impl Console, link: &mut impl Connection) -> Flow<String> {
    choose_with_notice(
        ui,
        "Install Sumi on a blank disk\n\nUse the primary disk only if it is empty. Connect the matching installation disk as the second disk.\n\nSumi will read the entire target and check the installation files. No changes will be made during review.",
        &["Check both disks"],
        None,
    )?;
    screen(
        ui,
        "Checking installation files and the entire primary disk.\nThis may take several minutes.",
        "",
        None,
    )?;
    let (ticket, serial, text) = match ask(link, Ask::Review)? {
        Reply::Review {
            ticket,
            serial,
            text,
        } => (ticket, serial, text),
        Reply::Refused(text) => return Err(Error::Message(text)),
        _ => return Err(BAD_MESSAGE.into()),
    };
    let mut confirm = || -> Flow<String> {
        choose_with_notice(
            ui,
            &format!("Review installation\n\n{text}"),
            &["Continue to confirmation"],
            Some("Verify the disk ID and size before continuing."),
        )?;
        let typed = type_confirmation(
            ui,
            &format!(
                "Install Sumi on primary disk {serial:016X}?\nThis creates a new partition and cannot be undone."
            ),
            &phrase(serial),
        )?;
        screen(
            ui,
            "Rechecking the disk and installing Sumi.\nLeave both disks attached. Do not turn off the computer.",
            "",
            None,
        )?;
        Ok(typed)
    };
    let typed = match confirm() {
        Ok(line) => line,
        Err(e) => {
            // Clear the server's copy too. A lost cancellation cannot
            // execute anything. A new review replaces any stale ticket.
            let _ = ask(link, Ask::Cancel);
            return Err(e);
        }
    };
    // From here even a timeout can follow the final durable sector.
    // Always retire the menu and never resend Apply on this connection.
    match ask(link, Ask::Apply { ticket, typed }) {
        Ok(Reply::Verified(text)) => Ok(text),
        Ok(Reply::Refused(text)) => Ok(format!("Installation refused.\n{text}")),
        Ok(Reply::Uncertain(text)) => Ok(format!("Installation unconfirmed.\n{text}")),
        _ => Err(Error::Uncertain),
    }
}

/// Keep screens and disk selection in the foreground. With no service
/// (for example a disk with other partitions) never fall back to a
/// general-purpose storage connection.
pub fn run(ui: &mut impl Console, link: Option<&mut impl Connection>) -> Update {
    let Some(link) = link else {
        return Update::Done(vec![
            "Cannot inspect this disk for installation.".into(),
            "Use a blank primary disk and matching installation media.".into(),
        ]);
    };
    let result = session(ui, link);
    let width = ui.size().map_or(79, |(w, _)| w.saturating_sub(1).max(1));
    match result {
        Ok(text) => Update::Retired(rows(&text, width)),
        Err(Error::Uncertain) => Update::Retired(rows(
            "The disk may have changed. Restart in recovery and inspect it. Do not repeat the installation.",
            width,
        )),
        Err(Error::Cancelled) => Update::Done(vec!["Cancelled. No changes made.".into()]),
        Err(Error::Message(text)) => Update::Done(rows(&text, width)),
    }
}
