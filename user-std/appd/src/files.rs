//! Request confinement on a fresh endpoint before handing it to a child.
use sumi_proto::dir;
use sumi_rt::{Error, Handle};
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
