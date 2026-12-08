//! The privilege service's client side (consoles spec §16.5; plan 7d Task 5): asking `privd`
//! on `/svc/privilege` for a one-use grant ([`request`]), and using a `devd` grant
//! ([`restart`]). Shared by `devctl`, `passwd` and the login boot's `sessiontest`.

use alloc::vec;

use sumi_abi::MSG_MAX_HANDLES;
use sumi_proto::devices::Restart;
use sumi_proto::header::Header;
use sumi_proto::privilege::Request;
use sumi_proto::{BAD_MESSAGE, OK, Status, from_error};

use crate::{Handle, call, handle_close, ns};

/// Where `privd` serves.
pub const PATH: &str = "/svc/privilege";

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// Sends `request` on `conn` and waits until `deadline_ns`: the reply's status and handles.
fn ask(
    conn: Handle,
    request: &mut [u8],
    deadline_ns: u64,
) -> Result<(Status, alloc::vec::Vec<Handle>), Status> {
    let mut reply = vec![0u8; 256];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let info =
        call(conn, request, &[], &mut reply, &mut handles, deadline_ns).map_err(from_error)?;
    let got = handles[..(info.handles as usize).min(MSG_MAX_HANDLES)].to_vec();
    let len = (info.bytes as usize).min(reply.len());
    match Header::decode(&reply[..len]) {
        Ok(h) => Ok((h.status, got)),
        Err(s) => {
            close(&got);
            Err(s)
        }
    }
}

/// Asks `privd` (through `view`) for a one-use grant of `action` on `target`, waiting until
/// `deadline_ns` (the user answers the admin box meanwhile): the grant, or why not
/// (`AccessDenied`, `CANCELLED`, …).
pub fn request(
    view: Handle,
    action: &str,
    target: &str,
    deadline_ns: u64,
) -> Result<Handle, Status> {
    let mut buf = vec![0u8; 512];
    let len = Request { action, target }.encode(&mut buf)?;
    let (conn, _) = ns::open(view, PATH, 0, deadline_ns)?;
    let asked = ask(conn, &mut buf[..len], deadline_ns);
    close(&[conn]);
    match asked? {
        (OK, handles) if handles.len() == 1 => Ok(handles[0]),
        (status, handles) => {
            close(&handles);
            Err(if status == OK { BAD_MESSAGE } else { status })
        }
    }
}

/// `RESTART` of `driver` on `grant` (a `devd` grant, or `/admin/devices`): its status.
pub fn restart(grant: Handle, driver: &str, deadline_ns: u64) -> Status {
    let mut buf = vec![0u8; 128];
    let len = match (Restart { name: driver }).encode(&mut buf) {
        Ok(len) => len,
        Err(s) => return s,
    };
    match ask(grant, &mut buf[..len], deadline_ns) {
        Ok((status, handles)) => {
            close(&handles);
            status
        }
        Err(s) => s,
    }
}
