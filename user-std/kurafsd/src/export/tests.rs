//! `export.rs` over a fake block driver that serves a sparse FAT32 disk.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use sumi_abi::{Error, Handle};
use sumi_fat::Device;
use sumi_kurafs_serve::export::{Access, AdmitRefusal, Consent, SessionState};
use sumi_proto::block::{self, Attached, Info, Io};
use sumi_proto::header::Header;
use sumi_proto::{BUSY, OK, dir, from_error};

use super::*;

#[path = "../../../../crates/sumi-fat/tests/support/mod.rs"]
#[allow(unused_imports)]
mod fat;

use fat::mkfs;

/// What `sumi-blk` answers a write on a connection opened without `WRITE`.
const ACCESS_DENIED: Status = from_error(Error::AccessDenied);

const SECTOR: usize = 512;
/// The smallest FAT32 the test formatter makes with one sector per cluster (36 MiB).
const SECTORS: u64 = (36 << 20) / SECTOR as u64;
const POOL: [u8; 16] = [7; 16];
pub(crate) const T0: u64 = 5_000_000_000_000;

/// The drive in the bay and what was asked of it.
pub(crate) struct Drive {
    /// The sectors ever written (the rest read as zeros).
    data: BTreeMap<u64, Vec<u8>>,
    generation: u64,
    /// Every open: its flags and its wait.
    opens: Vec<(u32, u64)>,
    /// The next opens answer this instead of a link.
    refuse: Option<Status>,
    /// Pulled out: every call on a link answers `PeerClosed`.
    pulled: bool,
    /// Sectors written through a link, and links let go.
    writes: usize,
    closed: usize,
    /// `READ` requests served.
    reads: usize,
}

pub(crate) type Bay = Arc<Mutex<Drive>>;

/// A formatted bay with medium generation `generation`.
pub(crate) fn bay(generation: u64) -> Bay {
    let bay = Arc::new(Mutex::new(Drive {
        data: BTreeMap::new(),
        generation,
        opens: Vec::new(),
        refuse: None,
        pulled: false,
        writes: 0,
        reads: 0,
        closed: 0,
    }));
    mkfs::format(
        &mut Format(bay.clone()),
        &mkfs::Params::new(SECTORS * 512, 1),
    );
    bay
}

/// Simulate an interrupted FAT writer between boots by clearing the
/// clean-shutdown bit of FAT[1]. To model disagreement, also alter an
/// actual allocation entry. Only the first table's status flags count.
pub(crate) fn dirty(bay: &Bay, disagree: bool) {
    let mut disk = bay.lock().unwrap();
    let boot = &disk.data[&0];
    let reserved = u16::from_le_bytes(boot[14..16].try_into().unwrap()) as u64;
    let size = u32::from_le_bytes(boot[36..40].try_into().unwrap()) as u64;
    for start in [reserved, reserved + size] {
        disk.data.get_mut(&start).unwrap()[7] &= !0x08;
    }
    if disagree {
        disk.data.get_mut(&(reserved + size)).unwrap()[12] ^= 1;
    }
}

pub(crate) fn remove_disk(bay: &Bay) {
    bay.lock().unwrap().pulled = true;
}

/// Reopen an independent snapshot of a simulated destination without
/// reusing any of the writer's directory or ownership helpers.
pub(crate) fn read_kura(bay: &Bay) -> sumi_kurafs::Pool<sumi_kurafs::sim::SimDisk> {
    let mut image = vec![0; SECTORS as usize * SECTOR];
    copy_out(&bay.lock().unwrap(), 0, &mut image);
    sumi_kurafs::Pool::open(
        sumi_kurafs::sim::SimDisk::from_image(image),
        sumi_kurafs::Mode::ReadOnly,
    )
    .unwrap()
}

/// The formatter's view of the bay.
struct Format(Bay);

impl Device for Format {
    fn size(&self) -> u64 {
        SECTORS * SECTOR as u64
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DeviceError> {
        copy_out(&self.0.lock().unwrap(), off / SECTOR as u64, buf);
        Ok(())
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DeviceError> {
        copy_in(&mut self.0.lock().unwrap(), off / SECTOR as u64, buf);
        Ok(())
    }
    fn flush(&mut self) -> Result<(), DeviceError> {
        Ok(())
    }
}

fn copy_out(d: &Drive, first: u64, buf: &mut [u8]) {
    for (i, s) in buf.chunks_mut(SECTOR).enumerate() {
        match d.data.get(&(first + i as u64)) {
            Some(v) => s.copy_from_slice(v),
            None => s.fill(0),
        }
    }
}

fn copy_in(d: &mut Drive, first: u64, buf: &[u8]) {
    for (i, s) in buf.chunks(SECTOR).enumerate() {
        d.data.insert(first + i as u64, s.to_vec());
    }
}

/// A connection to the fake driver: with `WRITE` or not.
struct FakeLink {
    bay: Bay,
    write: bool,
    vmos: BTreeMap<u64, Vec<u8>>,
    made: u64,
    attached: BTreeMap<u32, u64>,
}

impl Drop for FakeLink {
    fn drop(&mut self) {
        self.bay.lock().unwrap().closed += 1;
    }
}

impl Link for FakeLink {
    fn call(
        &mut self,
        request: &mut [u8],
        give: Option<Handle>,
        reply: &mut [u8],
        _: u64,
    ) -> Result<usize, Error> {
        if self.bay.lock().unwrap().pulled {
            return Err(Error::PeerClosed);
        }
        let header = Header::decode(request).unwrap();
        let mut status = |s| header.reply(s).encode(reply).unwrap();
        let n = match header.ordinal {
            block::GET_INFO => Info {
                sectors: SECTORS,
                sector_size: SECTOR as u32,
                read_only: false,
                generation: self.bay.lock().unwrap().generation,
            }
            .encode(reply)
            .unwrap(),
            block::ATTACH_VMO => {
                let id = 100 + self.attached.len() as u32;
                self.attached.insert(id, give.unwrap().0);
                Attached { id }.encode(reply).unwrap()
            }
            block::READ | block::WRITE => {
                let io = Io::decode(request).unwrap();
                let vmo = self.attached[&io.id];
                let len = io.count as usize * SECTOR;
                let off = io.offset as usize;
                let buf = self.vmos.get_mut(&vmo).unwrap();
                if header.ordinal == block::READ {
                    self.bay.lock().unwrap().reads += 1;
                    copy_out(
                        &self.bay.lock().unwrap(),
                        io.sector,
                        &mut buf[off..off + len],
                    );
                    status(OK)
                } else if !self.write {
                    status(ACCESS_DENIED)
                } else {
                    let mut d = self.bay.lock().unwrap();
                    copy_in(&mut d, io.sector, &buf[off..off + len]);
                    d.writes += io.count as usize;
                    status(OK)
                }
            }
            _ => status(OK),
        };
        Ok(n)
    }
    fn create(&mut self, bytes: u64) -> Result<Handle, Error> {
        self.made += 1;
        self.vmos.insert(self.made, vec![0; bytes as usize]);
        Ok(Handle(self.made))
    }
    fn read(&mut self, vmo: Handle, off: u64, buf: &mut [u8]) -> Result<(), Error> {
        let v = &self.vmos[&vmo.0];
        buf.copy_from_slice(&v[off as usize..off as usize + buf.len()]);
        Ok(())
    }
    fn write(&mut self, vmo: Handle, off: u64, buf: &[u8]) -> Result<(), Error> {
        let v = self.vmos.get_mut(&vmo.0).unwrap();
        v[off as usize..off as usize + buf.len()].copy_from_slice(buf);
        Ok(())
    }
    fn close(&mut self, h: Handle) {
        self.vmos.remove(&h.0);
    }
}

fn link(bay: &Bay, flags: u32) -> FakeLink {
    FakeLink {
        bay: bay.clone(),
        write: flags & dir::WRITE != 0,
        vmos: BTreeMap::new(),
        made: 0,
        attached: BTreeMap::new(),
    }
}

/// An opener over the bay that records every open.
pub(crate) fn opener(bay: &Bay) -> Opener {
    let bay = bay.clone();
    Box::new(move |flags, wait| {
        bay.lock().unwrap().opens.push((flags, wait));
        if let Some(s) = bay.lock().unwrap().refuse {
            return Err(s);
        }
        Ok(Box::new(link(&bay, flags)) as ExportLink)
    })
}

fn export(bay: &Bay) -> Export {
    Export::new(POOL, opener(bay))
}

pub(crate) fn opens(bay: &Bay) -> Vec<(u32, u64)> {
    bay.lock().unwrap().opens.clone()
}

/// Each error of the block adapter is the device error of the same name; an open that found
/// no node is `Gone`, any other refusal `Io`.
#[test]
fn errors_map_one_to_one() {
    for (d, e) in [
        (DiskError::Io, DeviceError::Io),
        (DiskError::Gone, DeviceError::Gone),
        (DiskError::OutOfRange, DeviceError::OutOfRange),
        (DiskError::Unaligned, DeviceError::Unaligned),
    ] {
        assert_eq!(device_error(d), e);
    }
    assert_eq!(open_error(NOT_FOUND), DeviceError::Gone);
    assert_eq!(open_error(UNAVAILABLE), DeviceError::Gone);
    assert_eq!(open_error(BUSY), DeviceError::Io);
    assert_eq!(open_error(ACCESS_DENIED), DeviceError::Io);
}

/// The device reads through the driver, reports the generation the open saw, refuses the
/// driver's errors by name, and a driver that closed the connection is `Gone`.
#[test]
fn the_device_reports_its_generation_and_its_errors() {
    let bay = bay(41);
    let mut dev = ExportDisk::open(link(&bay, dir::WRITE)).unwrap();
    assert_eq!(dev.size(), SECTORS * 512);
    assert_eq!(dev.generation(), Some(41));
    let mut s = vec![0u8; 512];
    dev.read(0, &mut s).unwrap();
    assert_eq!(&s[510..], [0x55, 0xAA]);
    assert_eq!(dev.read(1, &mut s), Err(DeviceError::Unaligned));
    assert_eq!(
        dev.read(SECTORS * 512, &mut s),
        Err(DeviceError::OutOfRange)
    );
    dev.write(512 * 9, &s).unwrap();
    dev.flush().unwrap();
    assert_eq!(bay.lock().unwrap().writes, 1);
    bay.lock().unwrap().pulled = true;
    assert_eq!(dev.read(0, &mut s), Err(DeviceError::Gone));
    assert_eq!(dev.write(0, &s), Err(DeviceError::Gone));
    // A connection without `WRITE`: the driver refuses the write, which is `Io`.
    bay.lock().unwrap().pulled = false;
    let mut ro = ExportDisk::open(link(&bay, INSPECT_FLAGS)).unwrap();
    assert_eq!(ro.write(512 * 9, &s), Err(DeviceError::Io));
    assert_eq!(bay.lock().unwrap().writes, 1);
}

/// The flags and waits: inspection without `WRITE` and without waiting, admission to write,
/// retrying `BUSY` for 2 s. The context is the mounted pool's: `/dev/blk0` and its UUID.
#[test]
fn inspection_reads_and_admission_writes_on_the_export_disk() {
    assert_eq!(INSPECT_FLAGS & dir::WRITE_FLAGS, 0);
    assert_eq!(ADMIT_FLAGS, dir::WRITE);
    assert_eq!(ADMIT_RETRY_NS, 2_000_000_000);
    let bay = bay(5);
    let mut x = export(&bay);
    assert_eq!(
        x.context(),
        Context {
            source_node: "/dev/blk0",
            source_pool: POOL
        }
    );
    let c = x.inspect().unwrap();
    assert_eq!(c.identity().node, EXPORT_NODE);
    assert_eq!(opens(&bay), [(INSPECT_FLAGS, INSPECT_RETRY_NS)]);
    // The inspection's connection is closed when it returns.
    assert_eq!(bay.lock().unwrap().closed, 1);
    let k = Consent::confirmed(c.identity(), Access::Write, T0);
    let s = x.admit(c, k, 9, T0 + 1).unwrap();
    assert_eq!(s.owner(), 9);
    assert_eq!(s.state(), SessionState::Admitted);
    assert_eq!(
        opens(&bay),
        [
            (INSPECT_FLAGS, INSPECT_RETRY_NS),
            (ADMIT_FLAGS, ADMIT_RETRY_NS)
        ]
    );
    assert!(x.busy());
    assert_eq!(
        bay.lock().unwrap().writes,
        0,
        "nothing is written in admission"
    );
}

/// The writer is opened only after the consent passed and no session holds the disk: a
/// consent for another disk, an old one, or a busy disk never opens a `WRITE` connection.
#[test]
fn the_writer_is_opened_only_after_the_consent() {
    let bay = bay(5);
    let other = self::bay(6);
    let mut x = export(&bay);
    let shown = Export::new(POOL, opener(&other)).inspect().unwrap();
    let writers = |bay: &Bay| opens(bay).iter().filter(|o| o.0 == ADMIT_FLAGS).count();
    // Another disk's consent.
    let c = x.inspect().unwrap();
    let k = Consent::confirmed(shown.identity(), Access::Write, T0);
    assert_eq!(
        x.admit(c, k, 1, T0 + 1).err(),
        Some(AdmitRefusal::WrongIdentity)
    );
    // An old one.
    let c = x.inspect().unwrap();
    let k = Consent::confirmed(c.identity(), Access::Write, T0);
    let late = T0 + sumi_kurafs_serve::export::CONSENT_TTL_NS;
    assert_eq!(x.admit(c, k, 1, late).err(), Some(AdmitRefusal::Expired));
    assert_eq!(writers(&bay), 0);
    // A busy disk.
    let c = x.inspect().unwrap();
    let k = Consent::confirmed(c.identity(), Access::Write, T0);
    x.admit(c, k, 1, T0 + 1).unwrap();
    assert_eq!(writers(&bay), 1);
    let c = x.inspect().unwrap();
    let k = Consent::confirmed(c.identity(), Access::Write, T0);
    assert_eq!(x.admit(c, k, 2, T0 + 1).err(), Some(AdmitRefusal::Busy));
    assert_eq!(writers(&bay), 1);
}

/// A medium change the driver saw between inspection and admission (6K-1b: the generation is
/// in the identity) is `Changed`; an open refused is `Volume(Device(_))`: the node gone is
/// `Gone`, a driver still `BUSY` after the wait `Io`.
#[test]
fn a_medium_change_before_admission_is_changed() {
    let bay = bay(5);
    let mut x = export(&bay);
    let c = x.inspect().unwrap();
    let k = Consent::confirmed(c.identity(), Access::Write, T0);
    bay.lock().unwrap().generation = 6;
    assert_eq!(x.admit(c, k, 1, T0 + 1).err(), Some(AdmitRefusal::Changed));
    assert!(!x.busy());
    let c = x.inspect().unwrap();
    for (status, error) in [(NOT_FOUND, DeviceError::Gone), (BUSY, DeviceError::Io)] {
        bay.lock().unwrap().refuse = Some(status);
        assert_eq!(
            x.inspect().err(),
            Some(AdmitRefusal::Volume(OpenRefusal::Device(error)))
        );
        let k = Consent::confirmed(c.identity(), Access::Write, T0);
        assert_eq!(
            x.admit(c.clone(), k, 1, T0 + 1).err(),
            Some(AdmitRefusal::Volume(OpenRefusal::Device(error)))
        );
    }
}

/// The owner's connection closing ends its session; an admitted session has a deadline, its
/// consent's end, and expiring it then lets the disk go.
#[test]
fn sessions_end_with_their_connection_or_their_consent() {
    let bay = bay(5);
    let mut x = export(&bay);
    assert_eq!(x.deadline(), None);
    let c = x.inspect().unwrap();
    let k = Consent::confirmed(c.identity(), Access::Write, T0);
    let end = k.expires_ns();
    x.admit(c, k, 3, T0 + 1).unwrap();
    assert_eq!(x.deadline(), Some(end));
    assert!(x.session(3).is_some());
    assert!(x.session(4).is_none());
    x.connection_closed(4);
    assert!(x.busy());
    x.connection_closed(3);
    assert!(!x.busy());
    assert_eq!(x.deadline(), None);
    let c = x.inspect().unwrap();
    let k = Consent::confirmed(c.identity(), Access::Write, T0);
    x.admit(c, k, 5, T0 + 1).unwrap();
    x.expire(end - 1);
    assert!(x.busy());
    x.expire(end);
    assert!(!x.busy());
    assert_eq!(x.deadline(), None);
    assert!(x.session(5).is_none());
}

/// The start's probe reads the size and nothing else, and says what it found.
#[test]
fn the_probe_says_what_is_in_the_bay() {
    let bay = bay(5);
    assert_eq!(probe(link(&bay, INSPECT_FLAGS)), Ok(SECTORS));
    assert_eq!(bay.lock().unwrap().closed, 1);
    assert_eq!(bay.lock().unwrap().reads, 0, "the probe reads no sector");
    assert_eq!(
        probe_line(Ok(131_072)),
        "rescue: export disk /dev/blk1, 131072 sectors"
    );
    assert_eq!(probe_line(Err(Err(NOT_FOUND))), "rescue: no export disk");
    // A driver gone (a dead mount) is no export disk too, as admission's `Gone` says.
    assert_eq!(
        probe_line(Err(Err(UNAVAILABLE))),
        "rescue: no export disk (its driver is gone)"
    );
    assert_eq!(open_error(UNAVAILABLE), DeviceError::Gone);
    assert_eq!(
        probe_line(Err(Err(BUSY))),
        format!("rescue: export disk /dev/blk1 not opened: status {BUSY}")
    );
    assert_eq!(
        probe_line(Err(Ok(DeviceError::Io))),
        "rescue: export disk /dev/blk1 not usable: Io"
    );
    // A driver that closed the connection before `GetInfo` is `Gone` (`open_typed`).
    bay.lock().unwrap().pulled = true;
    assert_eq!(probe(link(&bay, INSPECT_FLAGS)), Err(DeviceError::Gone));
}

/// Inspection and the probe try the export disk once (`INSPECT_RETRY_NS`): a node not there,
/// a driver gone or a `BUSY` is not tried again. Admission tries each again for
/// `ADMIT_RETRY_NS` (50 ms between attempts). Both through `blk::open_retrying` with the
/// export disk's reply floor, as `open_export` and `probe_export` call it.
#[test]
fn inspection_tries_once_and_admission_for_two_seconds() {
    use std::cell::Cell;
    let tries = |retry_ns: u64, status: Status| {
        let now = Cell::new(0u64);
        let count = Cell::new(0usize);
        let r = crate::blk::open_retrying(
            retry_ns,
            BlkNode::Export.reply_floor_ns(),
            || now.get(),
            |ns| now.set(now.get() + ns),
            |reply_by| {
                assert!(reply_by > now.get());
                count.set(count.get() + 1);
                Err::<(), _>(status)
            },
        );
        assert_eq!(r, Err(status));
        count.get()
    };
    for status in [NOT_FOUND, UNAVAILABLE, BUSY] {
        assert_eq!(tries(INSPECT_RETRY_NS, status), 1, "{status}");
        assert_eq!(tries(ADMIT_RETRY_NS, status), 40, "{status}");
    }
}

/// Sectors written to the bay, links let go, and opens made.
pub(crate) fn counts(bay: &Bay) -> (usize, usize, usize) {
    let d = bay.lock().unwrap();
    (d.writes, d.closed, d.opens.len())
}

/// Signal replacement without changing any bytes on disk.
pub(crate) fn replace_medium(bay: &Bay) {
    bay.lock().unwrap().generation += 1;
}

/// A bay holding a raw Kura export disk (a pool with the export volume, holding the file
/// `f`), generation 1.
pub(crate) fn kura_bay() -> Bay {
    use sumi_kurafs::sim::SimDisk;
    use sumi_kurafs::{FormatOptions, Owner, Pool, VolumeKind};
    let opts = FormatOptions {
        pool_uuid: [0xd5; 16],
        device_uuid: [2; 16],
        install_uuid: [3; 16],
        now_ns: T0,
    };
    let mut p = Pool::format(SimDisk::new(SECTORS * SECTOR as u64), &opts).unwrap();
    let owner = Owner {
        uid: 0,
        gid: 0,
        mode: 0o755,
    };
    let v = p
        .create_volume(
            sumi_kurafs_serve::export::EXPORT_VOLUME,
            [0x10; 16],
            VolumeKind::File,
            owner,
            T0,
        )
        .unwrap();
    // A file `f` at the top, which no target may pass through.
    p.create(
        v,
        sumi_kurafs::ROOT_OBJ,
        b"f",
        sumi_kurafs::ObjKind::File,
        owner,
        T0,
    )
    .unwrap();
    p.commit(T0).unwrap();
    raw_bay(p.into_disk().image())
}

/// Present the exact sectors of a disposable raw medium to the block service.
pub(crate) fn raw_bay(image: &[u8]) -> Bay {
    assert_eq!(image.len() as u64, SECTORS * SECTOR as u64);
    let bay = Arc::new(Mutex::new(Drive {
        data: BTreeMap::new(),
        generation: 1,
        opens: Vec::new(),
        refuse: None,
        pulled: false,
        writes: 0,
        reads: 0,
        closed: 0,
    }));
    copy_in(&mut bay.lock().unwrap(), 0, image);
    bay
}

/// 6K-6a: the export's requests (`wire`) over the fake driver.
mod wire_steps {
    use super::*;
    use crate::export::wire::{Dest, OURS, PlanAsk};
    use sumi_kurafs::{ObjId, VolId};
    use sumi_kurafs_serve::export::{
        Collisions, FileRef, Selected, Selection, SkipReason, Skipped, SourceId, job_id,
    };
    use sumi_proto::kura::rescue::{
        CandidateView, ExportAccess, ExportAnswer, ExportFormat, ExportRefusal, PlanView, TEXT_MAX,
    };

    const SOURCE: SourceId = SourceId {
        pool: POOL,
        commit: 9,
    };
    const DIR: FileRef = FileRef {
        vol: VolId(3),
        obj: ObjId(1),
    };

    fn file(path: &str, len: u64, obj: u64) -> Selected {
        Selected {
            path: path.split('/').map(|n| n.as_bytes().to_vec()).collect(),
            file: FileRef {
                vol: VolId(3),
                obj: ObjId(obj),
            },
            len,
            uid: 1000,
            gid: 1000,
            mode: 0o644,
            mtime_ns: T0,
            private: false,
        }
    }

    fn selection() -> Selection {
        Selection {
            files: vec![file("a.txt", 3000, 10), file("sub/b.bin", 70_000, 11)],
            skipped: vec![
                Skipped {
                    path: vec![b"secret".to_vec()],
                    why: SkipReason::Private,
                },
                Skipped {
                    path: vec![b"link".to_vec()],
                    why: SkipReason::Symlink,
                },
            ],
        }
    }

    fn plan_ask(target: &[&str], clock_ns: u64) -> PlanAsk {
        PlanAsk {
            source: SOURCE,
            dir: DIR,
            selection: selection(),
            target: target.iter().map(|s| s.to_string()).collect(),
            best_effort: false,
            skip_collisions: false,
            zone: sumi_tz::Rule::UTC,
            clock_ns,
            wall_ns: T0 + 7,
        }
    }

    fn shown(a: ExportAnswer) -> CandidateView {
        match a {
            ExportAnswer::Candidate(v) => v,
            other => panic!("not a candidate: {other:?}"),
        }
    }

    fn reason(a: &ExportAnswer) -> ExportRefusal {
        match a {
            ExportAnswer::Refused { reason, .. } => *reason,
            other => panic!("not a refusal: {other:?}"),
        }
    }

    fn planned(a: ExportAnswer) -> PlanView {
        match a {
            ExportAnswer::Planned(v) => v,
            other => panic!("not a plan: {other:?}"),
        }
    }

    /// Inspect, then admit what was shown, for `conn`.
    fn admitted(x: &mut Export, conn: u64) {
        let v = shown(x.ask_inspect(conn));
        assert_eq!(
            x.ask_admit(conn, v.digest, ExportAccess::Write, T0),
            ExportAnswer::Admitted
        );
    }

    /// A second confirmation from the holder is a sequencing mistake.
    /// It must spend the new candidate without replacing the live session,
    /// extending its deadline or opening a second writer (6K-6a, 7G).
    #[test]
    fn repeated_admission_by_the_holder_preserves_the_original_session() {
        let b = bay(2);
        let mut x = export(&b);
        admitted(&mut x, 1);
        let deadline = x.deadline().unwrap();
        let v = shown(x.ask_inspect(1));
        let before = counts(&b);
        assert_eq!(
            x.ask_admit(1, v.digest, ExportAccess::Write, T0 + 1),
            ExportAnswer::Refused {
                reason: ExportRefusal::Order,
                text: "End the current export first.".into(),
            }
        );
        assert_eq!(counts(&b), before);
        assert_eq!(x.deadline(), Some(deadline));
        assert!(x.may_plan(1).is_ok());
        x.expire(deadline);
        assert_eq!(
            reason(&x.ask_admit(1, v.digest, ExportAccess::Write, deadline)),
            ExportRefusal::Order
        );
        let next = shown(x.ask_inspect(1));
        assert_eq!(
            x.ask_admit(1, next.digest, ExportAccess::Write, deadline),
            ExportAnswer::Admitted
        );
        assert_eq!(x.ask_end(1), ExportAnswer::Ended);
        let (writes, closed, opens) = counts(&b);
        assert_eq!((writes, closed), (0, opens));
    }

    /// Each step needs the one before; a confirmation is good once, only for the disk that
    /// connection was shown, by its digest, and only to write; another connection can
    /// neither plan nor end the session; a plan is made once; `End` lets the disk go. No
    /// sector is written throughout.
    #[test]
    fn the_steps_go_in_order() {
        let b = bay(2);
        let mut x = export(&b);
        assert_eq!(
            reason(&x.ask_admit(1, [0; 32], ExportAccess::Write, T0)),
            ExportRefusal::Order
        );
        assert_eq!(
            reason(&x.ask_plan(1, plan_ask(&[], T0))),
            ExportRefusal::Order
        );
        let v = shown(x.ask_inspect(1));
        assert_eq!(
            (v.format, v.access, v.note.as_str()),
            (ExportFormat::Fat32, ExportAccess::Write, "")
        );
        assert!(!v.alias.is_empty() && !v.line.is_empty());
        // Another digest: refused, and the candidate is spent.
        let mut wrong = v.digest;
        wrong[0] ^= 1;
        assert_eq!(
            reason(&x.ask_admit(1, wrong, ExportAccess::Write, T0)),
            ExportRefusal::Changed
        );
        assert_eq!(
            reason(&x.ask_admit(1, v.digest, ExportAccess::Write, T0)),
            ExportRefusal::Order
        );
        // A clean write candidate cannot be rebound as a dirty-disk check.
        let v = shown(x.ask_inspect(1));
        assert_eq!(
            reason(&x.ask_admit(1, v.digest, ExportAccess::Check, T0)),
            ExportRefusal::Disk
        );
        assert!(!x.busy());
        // Connection 2 was shown nothing.
        let v = shown(x.ask_inspect(1));
        assert_eq!(
            reason(&x.ask_admit(2, v.digest, ExportAccess::Write, T0)),
            ExportRefusal::Order
        );
        assert_eq!(
            x.ask_admit(1, v.digest, ExportAccess::Write, T0),
            ExportAnswer::Admitted
        );
        assert!(x.busy());
        // Connection 2 finds the disk busy, cannot plan, and its end ends nothing.
        let v2 = shown(x.ask_inspect(2));
        assert_eq!(
            reason(&x.ask_admit(2, v2.digest, ExportAccess::Write, T0)),
            ExportRefusal::Busy
        );
        assert_eq!(
            reason(&x.ask_plan(2, plan_ask(&[], T0 + 1))),
            ExportRefusal::Order
        );
        assert_eq!(x.ask_end(2), ExportAnswer::Ended);
        assert!(x.busy());
        let p = planned(x.ask_plan(1, plan_ask(&[], T0 + 1)));
        assert_eq!(p.files, 2);
        assert_eq!(
            x.ask_plan(1, plan_ask(&[], T0 + 2)),
            ExportAnswer::Refused {
                reason: ExportRefusal::Order,
                text: "This export is already planned.".into()
            }
        );
        assert!(x.planned(1).is_some());
        assert_eq!(counts(&b).0, 0, "nothing written");
        assert_eq!(x.ask_end(1), ExportAnswer::Ended);
        assert!(!x.busy());
        assert!(x.planned(1).is_none());
        let (writes, closed, opens) = counts(&b);
        assert_eq!((writes, closed), (0, opens), "every link let go");
        // A new look and confirmation work again.
        admitted(&mut x, 3);
        assert!(x.busy());
    }

    /// An export disk not there (or its driver gone) is `NoDisk`; any other failed open is
    /// a refusal of the disk.
    #[test]
    fn no_disk_is_no_disk() {
        let b = bay(1);
        let mut x = export(&b);
        // A disk shown earlier is forgotten by the look that found none.
        let shown_before = shown(x.ask_inspect(1));
        for (s, a) in [
            (NOT_FOUND, Some(ExportAnswer::NoDisk)),
            (UNAVAILABLE, Some(ExportAnswer::NoDisk)),
            (BUSY, None),
        ] {
            b.lock().unwrap().refuse = Some(s);
            let got = x.ask_inspect(1);
            match a {
                Some(a) => assert_eq!(got, a),
                None => assert_eq!(reason(&got), ExportRefusal::Disk),
            }
        }
        // Nothing was kept: an admission finds no candidate.
        b.lock().unwrap().refuse = None;
        assert_eq!(
            reason(&x.ask_admit(1, shown_before.digest, ExportAccess::Write, T0)),
            ExportRefusal::Order
        );
    }

    /// The plan counts private skips without naming them, keeps its job (the derived id, the
    /// console's account, the collision choice) and its destination for the run, and writes
    /// nothing.
    #[test]
    fn a_plan_reads_only_and_says_what_it_leaves() {
        let b = bay(2);
        let mut x = export(&b);
        admitted(&mut x, 1);
        let mut ask = plan_ask(&["out", "2026"], T0 + 1);
        ask.skip_collisions = true;
        let p = planned(x.ask_plan(1, ask));
        assert_eq!(
            (p.files, p.bytes, p.private, p.skipped, p.refused, p.renamed),
            (2, 73_216, 1, 1, 0, 0)
        );
        assert_eq!((p.kept, p.lost, p.left), (0, 0, 0));
        assert!(p.free > p.bytes && !p.damaged);
        assert!(p.unprotected && p.coarse_times, "{p:?}");
        assert!(p.text.len() <= TEXT_MAX);
        assert!(
            p.text
                .starts_with("To copy into \"out/2026\" on the export disk: 2 files, 73216 bytes"),
            "{}",
            p.text
        );
        assert!(!p.text.contains("secret"), "{}", p.text);
        assert!(p.text.contains("unreadable): 1 entries."), "{}", p.text);
        assert!(
            p.text
                .contains("everyone may read): 1 files and folders.\n"),
            "{}",
            p.text
        );
        let kept = x.planned(1).unwrap();
        let target = vec!["out".to_string(), "2026".to_string()];
        assert_eq!(kept.job.id, job_id(SOURCE, DIR, &target));
        assert_eq!(kept.job.target, target);
        assert_eq!(kept.job.account, OURS.uid);
        assert_eq!(kept.job.now_ns, T0 + 7);
        assert_eq!(kept.job.options.collisions, Collisions::Skip);
        assert_eq!(kept.job.files.len(), 2);
        assert!(matches!(kept.dest, Dest::Fat(..)));
        assert_eq!(counts(&b).0, 0);
    }

    /// The public console cannot trust source names or paths supplied by
    /// a previous record on the destination. Keep the aggregate count.
    #[test]
    fn public_plan_omits_names_from_previous_records() {
        use sumi_kurafs_serve::export::{Left, LeftReason};
        let b = bay(2);
        let mut x = export(&b);
        admitted(&mut x, 1);
        planned(x.ask_plan(1, plan_ask(&[], T0 + 1)));
        let (_, kept) = x.asks.planned.as_mut().unwrap();
        let Dest::Fat(_, prepared) = &mut kept.dest else {
            panic!("expected FAT");
        };
        prepared.left.push(Left {
            dir: vec!["private-dir".into()],
            name: "private-name".into(),
            why: LeftReason::MaybeEarlierCopy {
                of: "private-source".into(),
            },
        });
        let view = crate::export::wire::plan_view(&kept.job, &selection(), prepared, "");
        assert_eq!(view.left, 1);
        assert!(!view.text.contains("private-"), "{}", view.text);
    }

    /// A closed connection drops its plan and destination and lets the disk go; a
    /// connection that holds nothing changes nothing.
    #[test]
    fn closing_the_connection_drops_the_plan() {
        let b = bay(2);
        let mut x = export(&b);
        admitted(&mut x, 1);
        planned(x.ask_plan(1, plan_ask(&[], T0 + 1)));
        x.connection_closed(2);
        assert!(x.busy() && x.planned(1).is_some());
        x.connection_closed(1);
        assert!(!x.busy() && x.planned(1).is_none());
        let (writes, closed, opens) = counts(&b);
        assert_eq!((writes, closed), (0, opens));
    }

    /// Past the order check, a plan that cannot open the destination ends the session: a
    /// disk pulled since the confirmation (the driver ends its connections) is `Stale`, a
    /// consent past its end `Changed`.
    #[test]
    fn a_failed_open_ends_the_session() {
        let b = bay(2);
        let mut x = export(&b);
        admitted(&mut x, 1);
        b.lock().unwrap().pulled = true;
        assert_eq!(
            reason(&x.ask_plan(1, plan_ask(&[], T0 + 1))),
            ExportRefusal::Stale
        );
        assert!(!x.busy());
        assert_eq!(
            reason(&x.ask_plan(1, plan_ask(&[], T0 + 1))),
            ExportRefusal::Order
        );
        let b = bay(2);
        let mut x = export(&b);
        admitted(&mut x, 1);
        let late = T0 + sumi_kurafs_serve::export::CONSENT_TTL_NS;
        assert_eq!(
            reason(&x.ask_plan(1, plan_ask(&[], late))),
            ExportRefusal::Changed
        );
        assert!(!x.busy());
        assert_eq!(counts(&b).0, 0);
    }

    /// A Kura export disk is planned through `open_kura_at`: the consent judged on the
    /// monotonic clock, the pool's time the wall clock's; a fresh disk is opened without a
    /// write.
    #[test]
    fn a_kura_disk_is_planned_too() {
        let b = kura_bay();
        let mut x = export(&b);
        let v = shown(x.ask_inspect(1));
        assert_eq!(
            (v.format, v.access),
            (ExportFormat::Kura, ExportAccess::Write)
        );
        assert_eq!(
            x.ask_admit(1, v.digest, ExportAccess::Write, T0),
            ExportAnswer::Admitted
        );
        let mut ask = plan_ask(&["k"], T0 + 1);
        ask.wall_ns = T0 + 100 * sumi_kurafs_serve::export::CONSENT_TTL_NS;
        let p = planned(x.ask_plan(1, ask));
        assert_eq!((p.files, p.bytes), (2, 77_824));
        assert!(!p.coarse_times && !p.unprotected, "{p:?}");
        assert!(matches!(x.planned(1).unwrap().dest, Dest::Kura(..)));
        assert_eq!(counts(&b).0, 0);
        assert_eq!(x.ask_end(1), ExportAnswer::Ended);
        assert!(!x.busy());
    }

    /// A plan that stops (a target through a file) ends the session: nothing is kept, the
    /// disk is let go, and the connection must look again.
    #[test]
    fn a_stopped_plan_ends_the_session() {
        let b = kura_bay();
        let mut x = export(&b);
        admitted(&mut x, 1);
        let a = x.ask_plan(1, plan_ask(&["f", "in"], T0 + 1));
        assert_eq!(reason(&a), ExportRefusal::Stopped);
        let ExportAnswer::Refused { text, .. } = a else {
            unreachable!()
        };
        assert_eq!(text, sumi_kurafs_serve::export::Stop::BadTarget.message());
        assert!(x.session(1).is_none() && !x.busy() && x.planned(1).is_none());
        assert_eq!(counts(&b).0, 0);
        assert_eq!(
            reason(&x.ask_plan(1, plan_ask(&[], T0 + 2))),
            ExportRefusal::Order
        );
    }
}
