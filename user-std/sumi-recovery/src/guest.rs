//! Sumi namespace and message transport. No privilege service.
use super::*;
use sumi_proto::{OK, UNAVAILABLE, dir, header::Header};
use sumi_rt::{Handle, call, deadline_after, handle_close, ns};
pub struct Connection {
    pub(crate) handle: Handle,
    pub anchor: String,
    pub absolute: String,
}
impl Drop for Connection {
    fn drop(&mut self) {
        let _ = handle_close(self.handle);
    }
}
impl Connection {
    pub fn send(&self, msg: &mut [u8]) -> Result<Vec<u8>> {
        let mut b = vec![0; WIRE];
        let info = call(
            self.handle,
            msg,
            &[],
            &mut b,
            &mut [],
            deadline_after(30_000_000_000),
        )
        .map_err(|_| UNAVAILABLE)?;
        if info.handles != 0 || info.bytes as usize > b.len() {
            return Err(BAD_MESSAGE);
        }
        b.truncate(info.bytes as usize);
        let req = Header::decode(msg)?;
        let h = Header::decode(&b)?;
        if h.ordinal != req.ordinal || h.txid != req.txid || h.flags != 0 {
            return Err(BAD_MESSAGE);
        }
        if h.status != OK {
            return Err(h.status);
        }
        Ok(b)
    }
}
impl Transport for Connection {
    fn exchange(&mut self, q: &Browse) -> Result<Found> {
        let mut buf = vec![0; WIRE];
        let n = q.encode(&mut buf)?;
        Found::decode(&self.send(&mut buf[..n])?)
    }
}
pub fn connect(path: &str) -> Result<Recovery<Connection>> {
    let dir = std::env::current_dir().map_err(|_| UNAVAILABLE)?;
    let absolute = sumi_proto::path::join_normalised(dir.to_str().ok_or(BAD_MESSAGE)?, path)?;
    relative(absolute.strip_prefix('/').ok_or(BAD_MESSAGE)?)?;
    let view = ns::root().ok_or(UNAVAILABLE)?;
    let res = (|| {
        let mut probe = absolute.as_str();
        while let Some((parent, _)) = probe.rsplit_once('/') {
            if parent.is_empty() {
                break;
            }
            match ns::open(view, parent, dir::DIRECTORY, deadline_after(5_000_000_000)) {
                Ok((handle, _)) => {
                    let conn = Connection {
                        handle,
                        anchor: parent.into(),
                        absolute: absolute.clone(),
                    };
                    return Ok(Recovery::new(
                        Source::new(&absolute[parent.len() + 1..])?,
                        conn,
                    ));
                }
                Err(NOT_FOUND) => probe = parent,
                Err(e) => return Err(e),
            }
        }
        Err(NOT_FOUND)
    })();
    let _ = handle_close(view);
    res
}
