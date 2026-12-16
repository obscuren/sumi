use super::*;
use sumi_proto::window::placement::{Placement, READ, REOPEN, RESTORE, SIZE};
impl Dispatch<'_> {
    pub(super) fn placement(
        &mut self,
        conn: u64,
        h: Header,
        b: &[u8],
        info: &MsgInfo,
    ) -> Result<Reply, Status> {
        if h.txid == 0
            || h.status != OK
            || h.flags != 0
            || info.handles != 0
            || b.len() != 52 + if h.ordinal == RESTORE { SIZE } else { 0 }
        {
            return Err(BAD_MESSAGE);
        }
        if self.hub.brokers.get(&conn) != Some(&info.stamp) {
            return Err(from_error(Error::AccessDenied));
        }
        let binding = Binding::decode(&b[..52])?;
        let slot = self
            .hub
            .slots
            .iter_mut()
            .find(|s| s.owner == conn && s.binding == binding)
            .ok_or(NOT_FOUND)?;
        if binding.pid == 0 || slot.scope.is_none() || slot.direct || slot.component.is_some() {
            return Err(from_error(Error::AccessDenied));
        }
        let client = slot.client.as_mut().ok_or(NOT_FOUND)?;
        let mut reply = Reply::status(&h, OK);
        match h.ordinal {
            REOPEN => self
                .desk
                .reopen_bound(self.layout, binding.generation, client.id)?,
            READ => {
                let g = self.desk.saved(client.id).ok_or(NOT_FOUND)?;
                let saved = Placement {
                    x: g.normal.x,
                    y: g.normal.y,
                    width: g.normal.w,
                    height: g.normal.h,
                    output: g.output,
                    desktop: g.desktop,
                    mode: g.mode,
                    prior: g.prior,
                    minimized: g.minimized,
                };
                reply.bytes.extend(saved.encode()?);
            }
            RESTORE => {
                let p = Placement::decode(&b[52..])?;
                // Only decorated top-level geometry issued by this server.
                if p.width < 168 || p.height < 132 {
                    return Err(BAD_MESSAGE);
                }
                client.restore_before_hello(windowd::restore::Saved {
                    normal: windowd::policy::Bounds {
                        x: p.x,
                        y: p.y,
                        w: p.width,
                        h: p.height,
                    },
                    output: p.output,
                    desktop: p.desktop,
                    mode: p.mode,
                    prior: p.prior,
                    minimized: p.minimized,
                })?;
            }
            _ => return Err(BAD_MESSAGE),
        }
        Ok(reply)
    }
}
