//! Bind a local password prompt to one inspection, source action or private export step.
//!
//! The tree connection remains public throughout. Beginning a prompt
//! reserves a slot without blocking the server on terminal input. Only
//! a reply on a fresh private channel can complete that slot.
use super::authority::{Action, Challenge, Client, Request, Source};
use super::*;
use sumi_proto::kura::Op;
use sumi_proto::storage::Mounted;
use sumi_rescue::Access;

mod owner;

/// Decode maintenance questions before and after the prompt.
/// Private export also needs destination state and uses `Served::question`.
pub(super) fn action(msg: &[u8]) -> Option<Action> {
    let h = Header::decode(msg).ok()?;
    if h.status != sumi_proto::OK {
        return None;
    }
    match h.ordinal {
        kura_wire::MANAGE if KuraRequest::decode(msg).ok()? == KuraRequest::new(Op::PoolStatus) => {
            Some(Action::Inspect { revision: 0 })
        }
        rescue::ACTION => {
            rescue::ActionAsk::decode(msg).ok()?;
            Some(Action::SourceChange(
                *blake3::hash(&msg[HEADER_LEN..]).as_bytes(),
            ))
        }
        rescue::REWIND => Some(match rescue::RewindAsk::decode(msg).ok()?.root {
            None => Action::ListRoots,
            Some(root) => Action::Preview(sumi_kurafs::RootId {
                commit: root.commit,
                digest: root.digest,
            }),
        }),
        _ => None,
    }
}

/// Preserve the public transaction id. Return only the authorized
/// result. Neither an approval nor a rewind token is serializable here.
pub(super) fn answer(header: &Header, read: authority::VerifiedRead) -> Vec<u8> {
    match read {
        authority::VerifiedRead::Report(page) => {
            encoded(header, kura_wire::MAX, |b| page.encode(b))
        }
        authority::VerifiedRead::Rewind(view) => {
            encoded(header, rescue::REWIND_MAX, |b| view.encode(b))
        }
    }
}

impl<D: Disk + 'static> Served<RescueDisk<D>> {
    pub(super) fn client(&self, conn: u64, stamp: &Stamp) -> Option<Client> {
        let c = self.conns.get(conn)?;
        // Each recovery menu or shell command is a separate process.
        // The connection id also changes if that process reopens the node.
        (matches!(c.at, At::Tree(_))
            && c.kind == kind::DIR
            && c.access == dir::Access::ReadOnly
            && c.opener == Some((stamp.pid, stamp.app))
            && c.who == Who::from_stamp(stamp))
        .then_some(Client {
            session: stamp.pid,
            connection: conn,
            stamp: *stamp,
        })
    }

    pub(super) fn source(&self, mount: u64, generation: u64) -> Option<Source> {
        let pool = self.fs.pool();
        let (device, root) = pool.recovery_head()?;
        let record = pool.install_record()?;
        let access = match self.status().storage {
            StorageReport::Mounted(Mounted::Healthy | Mounted::Degraded) => Access::Admitted,
            StorageReport::Mounted(Mounted::ReadOnly) => Access::ReadOnly,
            _ => return None,
        };
        let source = Source {
            mount,
            access,
            device,
            media_generation: generation,
            pool: pool.uuid(),
            installation: record.install,
            install_generation: record.generation,
            root,
        };
        (self.mount.read_only
            && self.mount.uuid == source.pool
            && self.mount.commit == root.commit
            && source.matches_pool(pool))
        .then_some(source)
    }

    pub(super) fn prompt(
        &mut self,
        conn: u64,
        asker: Asker<'_>,
        action: Action,
        mount: u64,
        generation: u64,
    ) -> Option<()> {
        let request = Request {
            operation: self.authority.next_operation()?,
            client: self.client(conn, asker.stamp)?,
            source: self.source(mount, generation)?,
            action,
        };
        self.authority.begin(asker.clock, request)?;
        Some(())
    }

    pub(super) fn resume(
        &mut self,
        conn: u64,
        asker: Asker<'_>,
        action: Action,
    ) -> Option<(Request, Challenge)> {
        let Some(client) = self.client(conn, asker.stamp) else {
            self.authority.closed(conn);
            return None;
        };
        self.authority.waiting(asker.clock, client, action)
    }
}

#[cfg(test)]
#[test]
fn maintenance_route_decodes_only_the_three_exact_questions() {
    let mut b = [0; kura_wire::MAX];
    let mut q = KuraRequest::new(Op::PoolStatus);
    let n = q.encode(&mut b).unwrap();
    assert!(matches!(
        action(&b[..n]),
        Some(Action::Inspect { revision: 0 })
    ));
    assert!(action(&b[..n + 1]).is_none());
    q.revision = 42;
    let n = q.encode(&mut b).unwrap();
    assert!(action(&b[..n]).is_none());
    for op in [Op::Check, Op::Health] {
        let n = KuraRequest::new(op).encode(&mut b).unwrap();
        assert!(action(&b[..n]).is_none());
    }
    let n = rescue::RewindAsk { root: None }.encode(&mut b).unwrap();
    assert!(matches!(action(&b[..n]), Some(Action::ListRoots)));
    let target = rescue::RootRef {
        commit: 12,
        digest: [42; 32],
    };
    let n = rescue::RewindAsk { root: Some(target) }
        .encode(&mut b)
        .unwrap();
    assert!(
        matches!(action(&b[..n]), Some(Action::Preview(r)) if r.commit==12 && r.digest==target.digest)
    );
}

#[cfg(target_os = "sumi")]
mod guest;
#[cfg(target_os = "sumi")]
pub(super) use guest::Endpoint;
