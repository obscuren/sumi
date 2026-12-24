//! Construct an empty view with private data, scratch and optional resources. The held
//! directories have no route to the private policy file or ambient tmp.
//! Keep cleanup on the broker side after the job and lease close.
use super::guest::{own, raw};
use std::os::sumi::{
    fs::DirBuilderExt,
    handle::{IntoRawHandle, OwnedHandle},
};
use std::{
    fs,
    path::{Path, PathBuf},
};
use sumi_proto::{NOT_FOUND, Status, dir, kind};
use sumi_rt::{Error, Handle, ns, quota_create, random_get};
pub(super) struct Scratch(PathBuf);
fn random() -> Result<String, Error> {
    let mut id = [0; 16];
    random_get(&mut id)?;
    Ok(format!("{:032x}", u128::from_le_bytes(id)))
}
fn directory(view: Handle, path: &Path, until: u64) -> Result<OwnedHandle, Error> {
    let (h, k) = ns::open(
        view,
        path.to_str().ok_or(Error::Invalid)?,
        dir::DIRECTORY,
        until,
    )
    .map_err(|_| Error::AccessDenied)?;
    let end = own(h);
    if k != kind::DIR {
        return Err(Error::Invalid);
    }
    confine(raw(&end), dir::Access::Data, until)?;
    Ok(end)
}
fn resources(applications: Handle, bundle: &str, until: u64) -> Result<Option<OwnedHandle>, Error> {
    let path = format!("{bundle}/resources");
    match ns::open(applications, &path, dir::DIRECTORY, until) {
        Ok((h, k)) => {
            let handle = own(h);
            if k != kind::DIR {
                return Err(Error::Invalid);
            }
            confine(raw(&handle), dir::Access::ReadOnly, until)?;
            Ok(Some(handle))
        }
        Err(NOT_FOUND) => Ok(None),
        Err(_) => Err(Error::AccessDenied),
    }
}
pub(super) fn view(
    root: Handle,
    applications: Handle,
    bundle: &str,
    data: Option<&Path>,
    installation: &[u8; 32],
    until: u64,
) -> Result<(OwnedHandle, Scratch), Error> {
    use std::fmt::Write;
    let mut name = String::from("state-");
    for byte in installation {
        write!(&mut name, "{byte:02x}").map_err(|_| Error::Invalid)?;
    }
    let path = Path::new("/tmp").join(format!(".sab-{}", random()?));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&path)
        .map_err(|_| Error::AccessDenied)?;
    let guard = Scratch(path);
    let state = data.unwrap_or(&guard.0).join(name);
    match fs::DirBuilder::new().mode(0o700).create(&state) {
        Ok(()) => (),
        Err(e) if data.is_some() && e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(_) => return Err(Error::AccessDenied),
    }
    let scratch = guard.0.join("scratch");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&scratch)
        .map_err(|_| Error::AccessDenied)?;
    let private = directory(root, &state, until)?;
    let temp = directory(root, &scratch, until)?;
    let assets = resources(applications, bundle, until)?;
    let quota = quota_create(64)?;
    let mut adds = vec![
        ("/data", Handle(private.into_raw_handle())),
        ("/tmp", Handle(temp.into_raw_handle())),
    ];
    if let Some(h) = assets {
        adds.push(("/resources", Handle(h.into_raw_handle())))
    }
    let view = ns::derive(root, appd::terminal::ORDINARY, &adds, quota, until)
        .map_err(|_| Error::AccessDenied)?;
    Ok((own(view), guard))
}
impl Drop for Scratch {
    fn drop(&mut self) {
        // Never recurse on an application-controlled tree. Bound work even if
        // a client exits after generating deep directories or many children.
        let mut stack = vec![self.0.clone()];
        let mut remaining = 1024;
        while let Some(p) = stack.pop() {
            if remaining == 0 {
                break;
            }
            remaining -= 1;
            if fs::remove_dir(&p).is_ok() {
                continue;
            }
            if fs::remove_file(&p).is_ok() {
                continue;
            }
            if stack.len() >= 64 || p.as_os_str().len() > 3500 {
                break;
            }
            let Ok(mut children) = fs::read_dir(&p) else {
                break;
            };
            let Some(Ok(child)) = children.next() else {
                break;
            };
            stack.push(p);
            stack.push(child.path());
        }
    }
}

/// Make the folder `name` in `parent`. `std` would wait for ever for a silent service.
pub(super) fn mkdir(parent: Handle, name: &str, mode: u16, until: u64) -> Result<(), Status> {
    use sumi_proto::{BAD_MESSAGE, HEADER_LEN, Header, OK, from_error};
    let mut b = vec![0; HEADER_LEN + 4 + name.len()];
    let n = dir::Mkdir { path: name, mode }.encode(&mut b)?;
    let mut reply = [0; HEADER_LEN];
    sumi_rt::call(parent, &mut b[..n], &[], &mut reply, &mut [], until).map_err(from_error)?;
    match Header::decode(&reply)? {
        h if h.ordinal != dir::MKDIR => Err(BAD_MESSAGE),
        h if h.status != OK => Err(h.status),
        _ => Ok(()),
    }
}

pub(super) fn confine(h: Handle, access: dir::Access, until: u64) -> Result<(), Error> {
    use sumi_proto::{HEADER_LEN, Header, OK};
    let mut b = access.request().map_err(|_| Error::Invalid)?;
    let mut reply = [0; HEADER_LEN];
    let info = sumi_rt::call(h, &mut b, &[], &mut reply, &mut [], until)?;
    let answer = Header::decode(&reply).map_err(|_| Error::Invalid)?;
    if info.bytes as usize != HEADER_LEN
        || info.stamp.pid == 0
        || answer.flags != 0
        || answer.ordinal != dir::CONFINE
        || answer.status != OK
    {
        return Err(Error::AccessDenied);
    }
    Ok(())
}
