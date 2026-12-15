//! Fetch or acknowledge a private owner notice. No UID argument.
use crate::{Handle, call, handle_close, ns};
use sumi_proto::{BAD_MESSAGE, Status, dir, from_error, header::Header, kura::Notice};
pub fn notice(view: Handle, id: u64, until: u64) -> Result<Option<Notice>, Status> {
    let mut msg = [0; 64];
    let len = Notice {
        id,
        kind: 0,
        ..Default::default()
    }
    .encode(&mut msg)?;
    let input = msg.get_mut(..len).ok_or(BAD_MESSAGE)?;
    let (h, _) = ns::open(view, "/home", dir::DIRECTORY, until)?;
    let mut b = [0; 256];
    let result = call(h, input, &[], &mut b, &mut [], until);
    let _ = handle_close(h);
    let info = result.map_err(from_error)?;
    let bytes = b.get(..info.bytes as usize).ok_or(BAD_MESSAGE)?;
    let header = Header::decode(bytes)?;
    if header.txid != Header::decode(input)?.txid || header.flags != 0 || info.handles != 0 {
        return Err(BAD_MESSAGE);
    }
    let n = Notice::decode(bytes)?;
    if n.id == 0 && n.kind == 0 {
        return Ok(None);
    }
    if n.kind == 0 || id != 0 {
        return Err(BAD_MESSAGE);
    }
    Ok(Some(n))
}
