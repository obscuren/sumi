//! `INSTALL_STATE` and `PROVISION` (KuraFS 6M-3, `sumi_proto::homes`), host-compiled: the
//! installation state `accountd` asks for before it serves, and the completion evidence it
//! asks for once its record is durable. Both are taken only on `accountd`'s own storage
//! connection at the root of its volume (`Conn::account`, set where `kurafsd` adopts the
//! storage end `init` asked for on `accountd`'s behalf, and the volume's root object): holding
//! that connection is the authority (N10). On any other tree connection, or below that root,
//! they are `ACCESS_DENIED` and nothing is read or written (on an admin, control or storage
//! handle, or a tree-node handle, `conn.rs` answers `UNSUPPORTED` before this module is
//! asked, as for every tree request). `conn.rs` sends the answer, and logs the mark once.

use sumi_kurafs::Disk;
use sumi_kurafs_serve::Fs;
use sumi_proto::header::{HEADER_LEN, Header};
use sumi_proto::homes::{INSTALL_STATE, InstallState, PROVISION};
use sumi_proto::{BAD_MESSAGE, OK, Status, UNSUPPORTED, from_error};

/// What a request was answered with ([`answer`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// `INSTALL_STATE`: the reply body.
    State(InstallState),
    /// `PROVISION`: provisioning is marked complete (a bare `OK`), by this request at the
    /// boundary given, or before it (`None`, nothing written).
    Provisioned(Option<u64>),
}

/// Whether `ordinal` is one of the two requests this module answers.
pub fn handles(ordinal: u32) -> bool {
    matches!(ordinal, INSTALL_STATE | PROVISION)
}

/// The answer to the request `header`/`msg` (with `handles` handles), taken on a connection
/// that is `accountd`'s storage root (`account_root`) or not, at `now`. Not `accountd`'s:
/// `ACCESS_DENIED`, before the message is read. A request with a body, a handle, a zero
/// `txid`, flags or a status: `BAD_MESSAGE`. Any other ordinal: `UNSUPPORTED`.
pub fn answer<D: Disk>(
    account_root: bool,
    header: &Header,
    msg: &[u8],
    handles: usize,
    fs: &mut Fs<D>,
    now: u64,
) -> Result<Answer, Status> {
    if !self::handles(header.ordinal) {
        return Err(UNSUPPORTED);
    }
    if !account_root {
        return Err(from_error(sumi_abi::Error::AccessDenied));
    }
    if handles != 0
        || msg.len() != HEADER_LEN
        || header.txid == 0
        || header.flags != 0
        || header.status != OK
    {
        return Err(BAD_MESSAGE);
    }
    if header.ordinal == INSTALL_STATE {
        fs.install_state().map(Answer::State)
    } else {
        fs.provision(now).map(Answer::Provisioned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_kurafs::sim::SimDisk;
    use sumi_kurafs::{FormatOptions, Pool};
    use sumi_proto::homes::{Installation, RECONCILE};

    const NOW: u64 = 1_700_000_000_000_000_000;

    fn fs(fresh: bool) -> Fs<SimDisk> {
        let opts = FormatOptions {
            pool_uuid: [1; 16],
            device_uuid: [2; 16],
            install_uuid: [3; 16],
            now_ns: NOW,
        };
        let disk = SimDisk::new(64 << 20);
        let pool = if fresh {
            Pool::format_fresh_install(disk, &opts)
        } else {
            Pool::format(disk, &opts)
        }
        .unwrap();
        Fs::new(pool, [1; 16], || Ok([4; 16]))
    }

    fn request(ordinal: u32) -> (Header, [u8; HEADER_LEN]) {
        let mut h = Header::new(ordinal);
        h.txid = 7;
        let mut b = [0; HEADER_LEN];
        h.encode(&mut b).unwrap();
        (h, b)
    }

    fn ask(account_root: bool, ordinal: u32, fs: &mut Fs<SimDisk>) -> Result<Answer, Status> {
        let (h, b) = request(ordinal);
        answer(account_root, &h, &b, 0, fs, NOW)
    }

    #[test]
    fn only_accountd_s_storage_root_is_answered() {
        let denied = Err(from_error(sumi_abi::Error::AccessDenied));
        let mut f = fs(true);
        for ordinal in [INSTALL_STATE, PROVISION] {
            assert_eq!(ask(false, ordinal, &mut f), denied);
        }
        // Nothing was marked by the refused request.
        assert!(f.pool().install_record().unwrap().fresh);
        assert_eq!(
            ask(true, INSTALL_STATE, &mut f),
            Ok(Answer::State(InstallState {
                installation: Installation::Fresh,
                writable: true
            }))
        );
        let Ok(Answer::Provisioned(Some(boundary))) = ask(true, PROVISION, &mut f) else {
            panic!("the first PROVISION marks");
        };
        let record = f.pool().install_record().unwrap();
        assert!(!record.fresh && record.provisioned == Some(boundary));
        // Already marked: Ok again, marked before, nothing new.
        let generation = record.generation;
        assert_eq!(ask(true, PROVISION, &mut f), Ok(Answer::Provisioned(None)));
        assert_eq!(f.pool().install_record().unwrap().generation, generation);
        assert_eq!(
            ask(true, INSTALL_STATE, &mut f),
            Ok(Answer::State(InstallState {
                installation: Installation::Provisioned,
                writable: true
            }))
        );
        let mut plain = fs(false);
        assert!(matches!(
            ask(true, INSTALL_STATE, &mut plain),
            Ok(Answer::State(InstallState {
                installation: Installation::Unprovisioned,
                ..
            }))
        ));
        assert!(handles(INSTALL_STATE) && handles(PROVISION) && !handles(RECONCILE));
        assert_eq!(ask(true, RECONCILE, &mut plain), Err(UNSUPPORTED));
    }

    #[test]
    fn a_malformed_request_is_refused_before_anything_is_written() {
        let mut f = fs(true);
        let (h, b) = request(PROVISION);
        let mut long = [0u8; HEADER_LEN + 1];
        long[..HEADER_LEN].copy_from_slice(&b);
        let cases: [(Header, &[u8], usize); 5] = [
            (h, &b, 1),
            (h, &long, 0),
            (Header { txid: 0, ..h }, &b, 0),
            (Header { flags: 1, ..h }, &b, 0),
            (Header { status: -1, ..h }, &b, 0),
        ];
        for (header, msg, n) in cases {
            assert_eq!(answer(true, &header, msg, n, &mut f, NOW), Err(BAD_MESSAGE));
        }
        assert!(f.pool().install_record().unwrap().fresh);
    }
}
