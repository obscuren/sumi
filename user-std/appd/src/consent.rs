//! The broker owns the display connection. It is never inherited by a
//! client. The caller must revalidate the pending decision afterwards.
use super::guest::own;
use sumi_proto::{
    app::consent::{Answer, Choice, MAX, PATH, Review},
    kind,
};
use sumi_rt::{Error, Handle, call, deadline_after, ns};
pub fn ask(view: Handle, request: Review<'_>) -> Result<Choice, Error> {
    let (h, k) =
        ns::open(view, PATH, 0, deadline_after(2_000_000_000)).map_err(|_| Error::AccessDenied)?;
    let _owner = own(h);
    if k != kind::SERVICE {
        return Err(Error::Invalid);
    }
    let mut buf = [0; MAX];
    let n = request.encode(&mut buf).map_err(|_| Error::Invalid)?;
    let mut b = [0; 64];
    let info = call(
        h,
        &mut buf[..n],
        &[],
        &mut b,
        &mut [],
        deadline_after(121_000_000_000),
    )?;
    let answer = Answer::decode(&b[..info.bytes as usize]).map_err(|_| Error::AccessDenied)?;
    if answer.token != request.token || info.stamp.pid == 0 {
        return Err(Error::AccessDenied);
    }
    Ok(answer.choice)
}
