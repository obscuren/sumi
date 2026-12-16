//! Copy to a fresh name. The only retry is the server's acknowledgement of
//! a private batch. A failed or ambiguous publication is never overwritten.
use sumi_proto::{
    BAD_MESSAGE, CROSS_DEVICE, HEADER_LEN, NAME_MAX, OK, Status, UNSUPPORTED,
    dir::cloning::{CloneTo, MORE, Source},
    header::Header,
};

fn attempt(
    to: CloneTo<'_>,
    mut call: impl FnMut(bool, &mut [u8]) -> Result<Status, Status>,
) -> Result<bool, Status> {
    let mut bytes = [0; HEADER_LEN + 12 + NAME_MAX];
    let len = Source { token: to.token }.encode(&mut bytes)?;
    match call(true, &mut bytes[..len])? {
        OK => {}
        UNSUPPORTED => return Ok(false),
        e => return Err(e),
    }
    let len = to.encode(&mut bytes)?;
    let mut started = false;
    loop {
        match call(false, &mut bytes[..len])? {
            MORE => started = true,
            OK => return Ok(true),
            CROSS_DEVICE | UNSUPPORTED if !started => return Ok(false),
            e => return Err(e),
        }
    }
}

fn response(request: &[u8], reply: &[u8]) -> Result<Status, Status> {
    let h = Header::decode(request)?;
    let r = Header::decode(reply)?;
    if reply.len() != HEADER_LEN || h.txid == 0 || r != h.reply(r.status) {
        return Err(BAD_MESSAGE);
    }
    Ok(r.status)
}

#[cfg(target_os = "sumi")]
pub fn copy(
    from: &std::path::Path,
    to: &std::path::Path,
    meta: &std::fs::Metadata,
) -> std::io::Result<bool> {
    use std::{env, io};
    use sumi_proto::{dir, from_error, path::join_normalised};
    use sumi_rt::{call, deadline_after, handle_close, ns, random_get, supervise::StatusName};
    // Overwrite and non-regular copies have different semantics.
    if !dir::cloning::ENABLED || !meta.is_file() || to.try_exists()? {
        return Ok(false);
    }
    let cwd = env::current_dir()?;
    let error = |s| io::Error::other(format!("{}", StatusName(s)));
    let resolve = |p: &std::path::Path| {
        join_normalised(
            cwd.to_str().ok_or(BAD_MESSAGE)?,
            p.to_str().ok_or(BAD_MESSAGE)?,
        )
    };
    let source = resolve(from).map_err(error)?;
    let dest = resolve(to).map_err(error)?;
    let (parent, name) = dest.rsplit_once('/').ok_or_else(|| error(BAD_MESSAGE))?;
    let view = ns::root().ok_or_else(|| io::Error::other("no namespace"))?;
    let until = || deadline_after(30_000_000_000);
    let mut random = [0; 8];
    random_get(&mut random).map_err(from_error).map_err(error)?;
    let token = u64::from_le_bytes(random).max(1);
    let mode = crate::platform::mode(meta) as u16 & dir::CREATE_MODE_BITS;
    let (src, _) = ns::open(view, &source, 0, until()).map_err(error)?;
    let result = (|| {
        let (dir, _) = ns::open(view, parent, dir::DIRECTORY, until())?;
        let done = attempt(CloneTo { token, mode, name }, |file, req| {
            let mut out = [0; HEADER_LEN];
            let info = call(
                if file { src } else { dir },
                req,
                &[],
                &mut out,
                &mut [],
                until(),
            )
            .map_err(from_error)?;
            if info.handles != 0 || info.bytes as usize != out.len() {
                return Err(BAD_MESSAGE);
            }
            response(req, &out)
        });
        let _ = handle_close(dir);
        done
    })();
    let _ = handle_close(src);
    result.map_err(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_proto::{EXISTS, IO, NO_SPACE, from_error, header::set_txid};
    fn run(replies: &[Status]) -> Result<bool, Status> {
        let to = CloneTo {
            token: 8,
            name: "file",
            mode: 0o640,
        };
        let mut i = 0;
        let result = attempt(to, |file, bytes| {
            assert_eq!(file, i == 0);
            set_txid(bytes, 1 + i as u32)?;
            if file {
                assert_eq!(Source::decode(bytes)?.token, to.token);
            } else {
                assert_eq!(CloneTo::decode(bytes)?, to);
            }
            let mut b = [0; HEADER_LEN];
            Header::decode(bytes)?.reply(replies[i]).encode(&mut b)?;
            i += 1;
            response(bytes, &b)
        });
        assert_eq!(i, replies.len());
        result
    }
    #[test]
    fn cp_only_falls_back_on_explicitly_unsupported_copies() {
        assert_eq!(run(&[UNSUPPORTED]), Ok(false));
        for s in [CROSS_DEVICE, UNSUPPORTED] {
            assert_eq!(run(&[OK, s]), Ok(false));
            assert_eq!(run(&[OK, MORE, s]), Err(s));
        }
        assert_eq!(run(&[OK, MORE, MORE, OK]), Ok(true));
        for s in [
            IO,
            NO_SPACE,
            EXISTS,
            BAD_MESSAGE,
            from_error(sumi_abi::Error::AccessDenied),
        ] {
            assert_eq!(run(&[s]), Err(s));
            assert_eq!(run(&[OK, s]), Err(s));
        }
        let mut b = [0; HEADER_LEN];
        Header::new(1).encode(&mut b).unwrap();
        set_txid(&mut b, 6).unwrap();
        let mut wrong = b;
        set_txid(&mut wrong, 7).unwrap();
        assert_eq!(response(&b, &wrong), Err(BAD_MESSAGE));
    }
}
