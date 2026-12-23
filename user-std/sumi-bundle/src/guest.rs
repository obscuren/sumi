//! Read the launcher's exact application directory connection page by
//! page. Only the broker owns these connections. A scan is never proof
//! that the files will have the same contents at launch.
use super::{
    catalogue::{Catalogue, Entry, Location, MAX_ENTRIES, Origin},
    code::{CodeSet, Frozen, MAX_CODE_BYTES, icon_present},
    *,
};
use std::os::sumi::handle::{AsRawHandle, FromRawHandle, OwnedHandle};
use sumi_proto::{
    HEADER_LEN,
    dir::{self, ReadDir, ReadDirReply},
    kind,
};
use sumi_rt::{Handle, call, file, ns, quota_create, vmo_read};
fn own(h: Handle) -> OwnedHandle {
    // SAFETY: all callers consume a successful open, snapshot or duplicate.
    unsafe { OwnedHandle::from_raw_handle(h.0) }
}
fn raw(h: &OwnedHandle) -> Handle {
    Handle(h.as_raw_handle())
}
fn open(dir: Handle, name: &str, kind: u32, until: u64) -> Result<OwnedHandle> {
    if !relative_path(name) {
        return Err(Error::Invalid("path"));
    }
    let (h, k) = ns::open(dir, name, 0, until).map_err(|status| {
        if status == sumi_proto::NOT_FOUND {
            Error::Missing
        } else {
            Error::Unavailable
        }
    })?;
    let h = own(h);
    if k != kind {
        return Err(Error::Invalid("node kind"));
    }
    Ok(h)
}
fn names(root: Handle, until: u64) -> Result<Vec<String>> {
    let mut cursor = 0;
    // Bound enumeration independently of the manifest budget. Temporary
    // installation directories must not displace a valid bundle.
    let mut budget = 4 * MAX_ENTRIES;
    let mut list = Vec::new();
    let mut reply = vec![0; HEADER_LEN + 10 + dir::READ_DIR_MAX];
    loop {
        let mut req = [0; HEADER_LEN + 8];
        let n = ReadDir { cursor }
            .encode(&mut req)
            .map_err(|_| Error::Invalid("directory request"))?;
        let info = call(root, &mut req[..n], &[], &mut reply, &mut [], until)
            .map_err(|_| Error::Unavailable)?;
        let page =
            ReadDirReply::decode(&reply[..info.bytes as usize]).map_err(|_| Error::Unavailable)?;
        budget = budget.checked_sub(page.entries.len()).ok_or(Error::Limit)?;
        if page.next_cursor != 0 && page.entries.is_empty() {
            return Err(Error::Unavailable);
        }
        for e in page.entries {
            if e.kind == kind::DIR && e.name.ends_with(".app") {
                if list.len() == MAX_ENTRIES {
                    return Err(Error::Limit);
                }
                list.push(e.name.to_owned())
            }
        }
        if page.next_cursor == 0 {
            return Ok(list);
        }
        cursor = page.next_cursor;
    }
}
fn manifest(dir: &OwnedHandle, until: u64) -> Result<Vec<u8>> {
    let f = open(raw(dir), "app.toml", kind::FILE, until)?;
    if file::stat(raw(&f), until).map_err(|_| Error::Unavailable)? > MAX_SOURCE as u64 {
        return Err(Error::Limit);
    }
    file::read_all(raw(&f), MAX_SOURCE, until).map_err(|_| Error::Unavailable)
}
impl Catalogue {
    pub fn scan(&mut self, origin: Origin, root: Handle, until: u64) -> Result<()> {
        let mut data = Vec::new();
        let mut left = catalogue::MAX_BYTES;
        let result = names(root, until).and_then(|names| {
            for name in names {
                let bytes = if Location::new(origin, &name).is_err() {
                    vec![]
                } else {
                    match open(root, &name, kind::DIR, until).and_then(|d| manifest(&d, until)) {
                        Ok(b) => b,
                        Err(Error::Unavailable) => return Err(Error::Unavailable),
                        Err(_) => Vec::new(),
                    }
                };
                left = left.checked_sub(bytes.len()).ok_or(Error::Limit)?;
                data.push((name, bytes));
            }
            Ok(())
        });
        if let Err(e) = result {
            return self.refresh(origin, [Err(e)]);
        }
        self.refresh(
            origin,
            data.iter()
                .map(|(name, bytes)| Ok((name.as_str(), bytes.as_slice()))),
        )
    }
}
pub struct Program {
    vmo: OwnedHandle,
    len: u64,
}
impl Frozen for Program {
    fn size(&self) -> u64 {
        self.len
    }
    fn read_exact(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        vmo_read(raw(&self.vmo), offset, buf).map_err(|_| Error::Unavailable)
    }
}
impl Program {
    pub fn into_parts(self) -> (OwnedHandle, u64) {
        (self.vmo, self.len)
    }
}
/// Reopen relative to the original authority, check the review and pin
/// the exact executable. Never use GetVmo as a fallback for a mutable file.
/// Only the disposable boot uses this, on bundles that it wrote itself, so it
/// does not look for the icon.
pub fn pin_static(root: Handle, e: &Entry, limit: u64, until: u64) -> Result<CodeSet<Program>> {
    pin_from(root, e, limit, until, false)
}
/// Only for the immutable /boot/applications connection held by the login
/// broker. Bootfs freezes its GetVmo copy. No writable origin falls back
/// to this path on an unavailable snapshot. Nobody copies apps there, and a
/// missing icon must not cost the user the desktop, so it is not looked for.
pub fn pin_boot(root: Handle, e: &Entry, limit: u64, until: u64) -> Result<CodeSet<Program>> {
    if e.location.origin != Origin::System {
        return Err(Error::Invalid("boot origin"));
    }
    pin_from(root, e, limit, until, true)
}
fn pin_from(
    root: Handle,
    e: &Entry,
    limit: u64,
    until: u64,
    boot: bool,
) -> Result<CodeSet<Program>> {
    let dir = reviewed(root, e, until)?;
    let main = e.manifest.application.executable.clone();
    let program = snapshot(raw(&dir), &main, limit, until, boot)?;
    let code = CodeSet::verify(e, [(main, program)])?;
    if code.requires_loader() {
        return Err(Error::Unsupported("sealed runtime".into()));
    }
    Ok(code)
}

fn reviewed(root: Handle, e: &Entry, until: u64) -> Result<OwnedHandle> {
    let dir = open(root, &e.location.directory, kind::DIR, until)?;
    let current = Entry::parse(e.location.clone(), &manifest(&dir, until)?)?;
    if current.source != e.source {
        return Err(Error::Changed);
    }
    Ok(dir)
}
fn snapshot(dir: Handle, name: &str, limit: u64, until: u64, boot: bool) -> Result<Program> {
    let f = open(dir, name, kind::FILE, until)?;
    let size = file::stat(raw(&f), until).map_err(|_| Error::Unavailable)?;
    if size == 0 || size > limit.min(MAX_CODE_BYTES) {
        return Err(Error::Limit);
    }
    let quota = quota_create(size.div_ceil(4096)).map_err(|_| Error::Limit)?;
    let (vmo, len) = if boot {
        let (h, n) = file::get_vmo(raw(&f), quota, until).map_err(|_| Error::Unavailable)?;
        let image = own(h);
        // Verify execute rights before parsing, hashing or publishing.
        drop(own(sumi_rt::handle_duplicate(
            raw(&image),
            file::RUN_COPIED_RIGHTS,
        )
        .map_err(|_| Error::Unavailable)?));
        (image, n)
    } else {
        let (vm, len) =
            file::get_snapshot(raw(&f), quota, until).map_err(|_| Error::Unavailable)?;
        // An existing private file without a usable snapshot is not an
        // absent name. Never retry that case against the system image.
        (own(vm.ok_or(Error::Unavailable)?), len)
    };
    if size != len {
        return Err(Error::Changed);
    }
    Ok(Program { vmo, len })
}

/// Pin the main file and every executable mapping before authorizing a
/// launch. The child never gets the broker's system or bundle directory.
/// [`Error::Missing`] also if the icon that the manifest names is not there.
pub fn pin(
    root: Handle,
    view: Handle,
    e: &Entry,
    limit: u64,
    until: u64,
) -> Result<CodeSet<Program>> {
    let dir = reviewed(root, e, until)?;
    icon_in(&dir, e, until)?;
    code(&dir, view, e, limit, until)
}
/// [`pin`] without the icon, for an app that may run already. It must still be
/// able to open files, save and quit if its icon is gone. See [`icon`].
pub fn pin_code(
    root: Handle,
    view: Handle,
    e: &Entry,
    limit: u64,
    until: u64,
) -> Result<CodeSet<Program>> {
    code(&reviewed(root, e, until)?, view, e, limit, until)
}
/// What [`pin`] checks and [`pin_code`] does not. Nothing may start without it.
pub fn icon(root: Handle, e: &Entry, until: u64) -> Result<()> {
    icon_in(&reviewed(root, e, until)?, e, until)
}
fn icon_in(dir: &OwnedHandle, e: &Entry, until: u64) -> Result<()> {
    icon_present(e, |path| open(raw(dir), path, kind::FILE, until).map(drop))
}
fn code(
    dir: &OwnedHandle,
    view: Handle,
    e: &Entry,
    limit: u64,
    until: u64,
) -> Result<CodeSet<Program>> {
    let main = snapshot(
        raw(dir),
        &e.manifest.application.executable,
        limit,
        until,
        false,
    )?;
    CodeSet::resolve(e, main, |path| {
        if !path.starts_with("/sys/lib/") {
            return snapshot(raw(dir), path, limit, until, false);
        }
        let (h, k) = ns::open(view, path, 0, until).map_err(|status| {
            if status == sumi_proto::NOT_FOUND {
                Error::Missing
            } else {
                Error::Unavailable
            }
        })?;
        let file = own(h);
        if k != kind::FILE {
            return Err(Error::Invalid("runtime file"));
        }
        let (vmo, len) = file::get_slice(raw(&file), until).map_err(|_| Error::Unavailable)?;
        let vmo = own(vmo.ok_or(Error::Missing)?);
        if len == 0 || len > MAX_CODE_BYTES {
            return Err(Error::Limit);
        }
        Ok(Program { vmo, len })
    })
}
