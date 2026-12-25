//! One isolated desktop-test trigger. Only the controller has the node.
//! It can start the gallery panel or a review, never supply an answer or impersonate the user.
use super::*;
use sumi_proto::{NOT_FOUND, Status, app::consent::*, dir, kind};
use sumi_rt::{
    MsgInfo, WAIT_FOREVER, handle_close, port_create, port_wait,
    serve::{Handler, OpenRequest, Reply, Server},
};
#[derive(Default)]
struct Trigger {
    node: Option<u64>,
    start: bool,
}
impl Handler for Trigger {
    fn open(&mut self, o: &OpenRequest<'_>) -> Result<u32, Status> {
        if o.from.is_none()
            && o.flags == dir::NODE
            && o.path == "review"
            && o.on_behalf_of.is_none()
        {
            self.node = Some(o.conn)
        } else if o.from.is_some()
            && o.from == self.node
            && o.path.is_empty()
            && o.flags == 0
            && o.on_behalf_of.is_some_and(|s| s.pid != 0)
        {
            self.start = true
        } else {
            return Err(NOT_FOUND);
        }
        Ok(kind::SERVICE)
    }
    fn request(&mut self, _: u64, _: &[u8], _: &MsgInfo, handles: &[Handle]) -> Option<Reply> {
        for h in handles {
            let _ = handle_close(*h);
        }
        None
    }
}
pub(super) fn wait_for_reset(outgoing: Handle) -> Result<(), String> {
    let port = own(port_create().map_err(err)?);
    let mut server = Server::new(raw(&port), outgoing).map_err(err)?;
    let mut trigger = Trigger::default();
    while !trigger.start {
        let p = port_wait(raw(&port), WAIT_FOREVER).map_err(err)?;
        server.dispatch(&p, &mut trigger);
    }
    Ok(())
}
pub(super) fn exercise(
    view: Handle,
    log: Handle,
    outgoing: Handle,
    parent: Handle,
) -> Result<(), String> {
    let port = own(port_create().map_err(err)?);
    let mut server = Server::new(raw(&port), outgoing).map_err(err)?;
    let mut trigger = Trigger::default();
    /// Below the keys of the server.
    const PANEL: u64 = 1;
    let mut next = |mut panel: Option<&mut editor::Panel>| -> Result<(), String> {
        if let Some(panel) = &panel {
            panel.watch(raw(&port), PANEL)?;
        }
        while !trigger.start {
            let p = port_wait(raw(&port), WAIT_FOREVER).map_err(err)?;
            match &mut panel {
                Some(panel) if p.key == PANEL => {
                    panel.drain()?;
                    panel.watch(raw(&port), PANEL)?;
                }
                _ => server.dispatch(&p, &mut trigger),
            }
        }
        trigger.start = false;
        Ok(())
    };
    // Only the fixture issuer holds panel admission. Start the regular
    // panel for the gallery and release it before the first consent sheet.
    next(None)?;
    let mut panel = editor::Panel::start(log, view, parent)?;
    next(Some(&mut panel))?;
    panel.stop()?;
    let mut nonce = [0; 8];
    sumi_rt::random_get(&mut nonce).map_err(err)?;
    let session = u64::from_le_bytes(nonce).max(1);
    for (i, expected) in [Choice::Deny, Choice::Once, Choice::Cancel]
        .into_iter()
        .enumerate()
    {
        if i != 0 {
            next(None)?;
        }
        let q = Review {
            token: Token {
                session,
                number: i as u64 + 1,
            },
            rights: OVERLAY | GEOMETRY,
            system: false,
            code: [0x27; 32],
            name: "Snow",
            id: "org.sumi.tests.snow",
            explanation: "Follow the active window with a falling snow effect.",
        };
        let choice = crate::consent::ask(view, q).map_err(err)?;
        require(choice == expected)?;
        let _ = debug_format(log, format_args!("protected review {choice:?}"));
    }
    next(None)
}
