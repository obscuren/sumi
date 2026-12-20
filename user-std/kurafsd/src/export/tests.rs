//! `export.rs` over a fake block driver that serves a sparse FAT32 disk.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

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

pub(crate) type Bay = Rc<RefCell<Drive>>;

/// A formatted bay with medium generation `generation`.
pub(crate) fn bay(generation: u64) -> Bay {
    let bay = Rc::new(RefCell::new(Drive {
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

/// The formatter's view of the bay.
struct Format(Bay);

impl Device for Format {
    fn size(&self) -> u64 {
        SECTORS * SECTOR as u64
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DeviceError> {
        copy_out(&self.0.borrow(), off / SECTOR as u64, buf);
        Ok(())
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DeviceError> {
        copy_in(&mut self.0.borrow_mut(), off / SECTOR as u64, buf);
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
        self.bay.borrow_mut().closed += 1;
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
        if self.bay.borrow().pulled {
            return Err(Error::PeerClosed);
        }
        let header = Header::decode(request).unwrap();
        let mut status = |s| header.reply(s).encode(reply).unwrap();
        let n = match header.ordinal {
            block::GET_INFO => Info {
                sectors: SECTORS,
                sector_size: SECTOR as u32,
                read_only: false,
                generation: self.bay.borrow().generation,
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
                    self.bay.borrow_mut().reads += 1;
                    copy_out(&self.bay.borrow(), io.sector, &mut buf[off..off + len]);
                    status(OK)
                } else if !self.write {
                    status(ACCESS_DENIED)
                } else {
                    let mut d = self.bay.borrow_mut();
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
        bay.borrow_mut().opens.push((flags, wait));
        if let Some(s) = bay.borrow().refuse {
            return Err(s);
        }
        Ok(Box::new(link(&bay, flags)) as ExportLink)
    })
}

fn export(bay: &Bay) -> Export {
    Export::new(POOL, opener(bay))
}

fn opens(bay: &Bay) -> Vec<(u32, u64)> {
    bay.borrow().opens.clone()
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
    assert_eq!(bay.borrow().writes, 1);
    bay.borrow_mut().pulled = true;
    assert_eq!(dev.read(0, &mut s), Err(DeviceError::Gone));
    assert_eq!(dev.write(0, &s), Err(DeviceError::Gone));
    // A connection without `WRITE`: the driver refuses the write, which is `Io`.
    bay.borrow_mut().pulled = false;
    let mut ro = ExportDisk::open(link(&bay, INSPECT_FLAGS)).unwrap();
    assert_eq!(ro.write(512 * 9, &s), Err(DeviceError::Io));
    assert_eq!(bay.borrow().writes, 1);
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
    assert_eq!(bay.borrow().closed, 1);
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
    assert_eq!(bay.borrow().writes, 0, "nothing is written in admission");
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
    bay.borrow_mut().generation = 6;
    assert_eq!(x.admit(c, k, 1, T0 + 1).err(), Some(AdmitRefusal::Changed));
    assert!(!x.busy());
    let c = x.inspect().unwrap();
    for (status, error) in [(NOT_FOUND, DeviceError::Gone), (BUSY, DeviceError::Io)] {
        bay.borrow_mut().refuse = Some(status);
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
    assert_eq!(bay.borrow().closed, 1);
    assert_eq!(bay.borrow().reads, 0, "the probe reads no sector");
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
    bay.borrow_mut().pulled = true;
    assert_eq!(probe(link(&bay, INSPECT_FLAGS)), Err(DeviceError::Gone));
}

/// Inspection and the probe try the export disk once (`INSPECT_RETRY_NS`): a node not there,
/// a driver gone or a `BUSY` is not tried again. Admission tries each again for
/// `ADMIT_RETRY_NS` (40 tries 50 ms apart). Both through `blk::open_retrying` with the
/// export disk's reply floor, as `open_export` and `probe_export` call it.
#[test]
fn inspection_tries_once_and_admission_for_two_seconds() {
    use std::cell::Cell;
    let tries = |retry_ns: u64, status: Status| {
        let now = Cell::new(0u64);
        let count = Cell::new(0usize);
        let r = crate::blk::open_retrying(
            retry_ns,
            crate::blk::EXPORT_REPLY_FLOOR_NS,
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
