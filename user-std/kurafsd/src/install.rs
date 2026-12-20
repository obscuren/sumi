//! `INSTALL_STATE` and `PROVISION` (KuraFS 6M-3, `sumi_proto::homes`), host-compiled: the
//! installation state `accountd` asks for before it serves, and the completion evidence it
//! asks for once its record is durable (since 6M-3b `Fs::complete_provisioning`: refused
//! without a saved account record, and the record's missing homes are made before the
//! mark). Both are taken only on `accountd`'s own storage connection at the root of its
//! volume (`Conn::account`, set where `kurafsd` adopts the storage end `init` asked for on
//! `accountd`'s behalf, and the volume's root object): holding that connection is the
//! authority (N10). Since 6M-3b-1 that connection can therefore also have homes made, until
//! provisioning is marked: only the saved record's missing ones, as at `kurafsd`'s start. On
//! any other tree connection, or below that root, they are `ACCESS_DENIED` and nothing is read
//! or written. `conn.rs` decides by the handle before this module is asked: on a control
//! handle they are its `denied()`, `ACCESS_DENIED`, which spends an approval as any refused
//! control request does; on a homes or storage connection, or a node handle, `UNSUPPORTED`.
//! `conn.rs` sends the answer, logs the mark once, and logs the homes it could not make.

use sumi_kurafs::Disk;
use sumi_kurafs_serve::{Completed, Fs, SkelEntry};
use sumi_proto::header::{HEADER_LEN, Header};
use sumi_proto::homes::{INSTALL_STATE, InstallState, PROVISION};
use sumi_proto::{BAD_MESSAGE, OK, Status, UNSUPPORTED, from_error};

/// What a request was answered with ([`answer`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// `INSTALL_STATE`: the reply body.
    State(InstallState),
    /// `PROVISION`: provisioning is marked complete (a bare `OK`), by this request at the
    /// boundary given, or before it (`marked: None`, nothing written), with the homes it could
    /// not make.
    Provisioned(Completed),
}

/// Whether `ordinal` is one of the two requests this module answers.
pub fn handles(ordinal: u32) -> bool {
    matches!(ordinal, INSTALL_STATE | PROVISION)
}

/// The answer to the request `header`/`msg` (with `handles` handles), taken on a connection
/// that is `accountd`'s storage root (`account_root`) or not, at `now`, with the home skeleton
/// `skel` (for the homes `PROVISION` makes). Not `accountd`'s:
/// `ACCESS_DENIED`, before the message is read. A request with a body, a handle, a zero
/// `txid`, flags or a status: `BAD_MESSAGE`. Any other ordinal: `UNSUPPORTED`.
pub fn answer<D: Disk>(
    account_root: bool,
    header: &Header,
    msg: &[u8],
    handles: usize,
    fs: &mut Fs<D>,
    skel: &[SkelEntry],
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
        fs.complete_provisioning(skel, now).map(Answer::Provisioned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_kurafs::sim::SimDisk;
    use sumi_kurafs::{FormatOptions, ObjKind, Owner, Pool, ROOT_OBJ};
    use sumi_proto::NOT_FOUND;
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
        // A new volume's uuid each time (the storage volume and a home both get one).
        static NEXT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(4);
        Fs::new(pool, [1; 16], || {
            Ok([NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed); 16])
        })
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
        answer(account_root, &h, &b, 0, fs, &[], NOW)
    }

    /// Saves an account record of root and `carol` (1000) in `accountd`'s storage, uncommitted.
    fn save_record(fs: &mut Fs<SimDisk>) {
        fs.open_storage("accountd", NOW).unwrap();
        let pool = fs.pool_mut();
        let vol = pool.volume("service/accountd").unwrap().unwrap();
        let owner = Owner {
            uid: 0,
            gid: 0,
            mode: 0o600,
        };
        for (name, text) in [
            (
                "passwd",
                &b"root:0:0:root:/home/root:/bin/fude
carol:1000:1000::/home/carol:/bin/fude
"[..],
            ),
            ("retired", b"1000\n"),
        ] {
            let obj = pool
                .create(vol, ROOT_OBJ, name.as_bytes(), ObjKind::File, owner, NOW)
                .unwrap();
            pool.write(vol, obj, 0, text, NOW).unwrap();
        }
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
        // No account record saved: never marked (6M-3b).
        assert_eq!(ask(true, PROVISION, &mut f), Err(NOT_FOUND));
        assert!(f.pool().install_record().unwrap().fresh);
        save_record(&mut f);
        let Ok(Answer::Provisioned(Completed {
            marked: Some(boundary),
            homes_missing: 0,
        })) = ask(true, PROVISION, &mut f)
        else {
            panic!("the first PROVISION with a record marks");
        };
        let record = f.pool().install_record().unwrap();
        assert!(!record.fresh && record.provisioned == Some(boundary));
        // The record's home is made, and the boundary covers it.
        assert!(f.pool_mut().volume("home/carol").unwrap().is_some());
        assert_eq!(f.pool().dirty_blocks(), 0);
        // Already marked: Ok again, marked before, nothing new.
        let generation = record.generation;
        assert_eq!(
            ask(true, PROVISION, &mut f),
            Ok(Answer::Provisioned(Completed {
                marked: None,
                homes_missing: 0
            }))
        );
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
            assert_eq!(
                answer(true, &header, msg, n, &mut f, &[], NOW),
                Err(BAD_MESSAGE)
            );
        }
        assert!(f.pool().install_record().unwrap().fresh);
    }
}
