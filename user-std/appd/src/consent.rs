//! The private review endpoint is a one-shot capability. Keep it on
//! the driver port so a slow decision never stalls other applications.
use super::guest::{own, raw};
use std::os::sumi::handle::OwnedHandle;
use sumi_proto::{
    Header,
    app::consent::{Answer, Choice, MAX, PATH, Review, Token},
    header::set_txid,
    kind,
};
use sumi_rt::{
    Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, channel_read, channel_write,
    deadline_after, ns, wait_async,
};
#[cfg(feature = "desktop-tests")]
pub fn clock_sample(view: Handle) -> Result<i64, Error> {
    use sumi_proto::{
        kind,
        rtc::{GetTime, Time},
    };
    let until = deadline_after(2_000_000_000);
    let (h, k) = ns::open(view, PATH, 0, until).map_err(|_| Error::AccessDenied)?;
    let _end = own(h);
    if k != kind::SERVICE {
        return Err(Error::Invalid);
    }
    let mut request = [0; 16];
    GetTime.encode(&mut request).map_err(|_| Error::Invalid)?;
    let mut reply = [0; 32];
    let info = sumi_rt::call(h, &mut request, &[], &mut reply, &mut [], until)?;
    let b = &reply[..info.bytes as usize];
    let header = Header::decode(b).map_err(|_| Error::Invalid)?;
    if info.stamp.pid == 0
        || header.ordinal != sumi_proto::rtc::GET_TIME
        || header.status != sumi_proto::OK
        || header.flags != 0
    {
        return Err(Error::Invalid);
    }
    let stamp = Time::decode(b).map_err(|_| Error::Invalid)?;
    Ok(stamp
        .unix_seconds
        .saturating_sub((sumi_rt::clock_get() / 1_000_000_000) as i64))
}
pub struct Prompt {
    end: OwnedHandle,
    token: Token,
}
impl Prompt {
    pub fn begin(view: Handle, q: Review<'_>) -> Result<Self, Error> {
        let (h, k) = ns::open(view, PATH, 0, deadline_after(2_000_000_000))
            .map_err(|_| Error::AccessDenied)?;
        let end = own(h);
        if k != kind::SERVICE {
            return Err(Error::Invalid);
        }
        let mut buf = [0; MAX];
        let n = q.encode(&mut buf).map_err(|_| Error::Invalid)?;
        set_txid(&mut buf, 1).map_err(|_| Error::Invalid)?;
        channel_write(h, &buf[..n], &[])?;
        Ok(Self {
            end,
            token: q.token,
        })
    }
    pub fn watch(&self, port: Handle, key: u64) -> Result<(), Error> {
        wait_async(raw(&self.end), SIG_READABLE | SIG_PEER_CLOSED, port, key)
    }
    pub fn finish(self) -> Result<Choice, Error> {
        let mut b = [0; 64];
        let mut info = MsgInfo::default();
        channel_read(raw(&self.end), &mut b, &mut [], &mut info)?;
        let bytes = &b[..info.bytes as usize];
        let answer = Answer::decode(bytes).map_err(|_| Error::AccessDenied)?;
        if answer.token != self.token
            || info.stamp.pid == 0
            || Header::decode(bytes).map_err(|_| Error::Invalid)?.txid != 1
        {
            return Err(Error::AccessDenied);
        }
        Ok(answer.choice)
    }
}
#[cfg(feature = "desktop-tests")]
pub fn ask(view: Handle, request: Review<'_>) -> Result<Choice, Error> {
    let p = Prompt::begin(view, request)?;
    sumi_rt::wait_one(
        raw(&p.end),
        SIG_READABLE | SIG_PEER_CLOSED,
        deadline_after(121_000_000_000),
    )?;
    p.finish()
}
