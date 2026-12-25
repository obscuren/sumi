//! A copy of a file that shares its blocks with the first one, if one service has both places.
//!
//! The copy gets a name that is not taken, and only when it is whole. The one thing that is asked
//! again is a copy that the service says it has begun. Any other answer ends it: nobody knows then
//! whether the name was given, so it is not tried another way.
use sumi_proto::{
    BAD_MESSAGE, CANCELLED, CROSS_DEVICE, HEADER_LEN, NAME_MAX, OK, Status, UNSUPPORTED,
    dir::cloning::{CloneTo, MORE, Source},
    header::Header,
};

/// `Ok(false)`: the service does not copy this way, and nothing was made. After each step that is
/// not the last, `stop` is asked; a copy that is stopped gets no name.
fn attempt(
    to: CloneTo<'_>,
    stop: &dyn Fn() -> bool,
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
            MORE if stop() => return Err(CANCELLED),
            MORE => started = true,
            OK => return Ok(true),
            CROSS_DEVICE | UNSUPPORTED if !started => return Ok(false),
            e => return Err(e),
        }
    }
}

/// The status in the `reply` to `request`, which is to have nothing else.
pub(crate) fn response(request: &[u8], reply: &[u8]) -> Result<Status, Status> {
    let h = Header::decode(request)?;
    let r = Header::decode(reply)?;
    if reply.len() != HEADER_LEN || h.txid == 0 || r != h.reply(r.status) {
        return Err(BAD_MESSAGE);
    }
    Ok(r.status)
}

/// Copies the open file `file` to the new name `name` in the open folder `folder`.
///
/// `Ok(false)`: these two cannot share blocks, and nothing was made. `EXISTS`: the name is taken.
#[cfg(target_os = "sumi")]
pub fn share(
    file: sumi_rt::Handle,
    folder: sumi_rt::Handle,
    name: &str,
    mode: u16,
    stop: &dyn Fn() -> bool,
) -> Result<bool, Status> {
    use sumi_proto::{dir, from_error};
    use sumi_rt::{call, deadline_after, random_get};
    if !dir::cloning::ENABLED {
        return Ok(false);
    }
    let mut random = [0; 8];
    random_get(&mut random).map_err(from_error)?;
    let to = CloneTo {
        token: u64::from_le_bytes(random).max(1),
        mode: mode & dir::CREATE_MODE_BITS,
        name,
    };
    attempt(to, stop, |source, request| {
        let mut out = [0; HEADER_LEN];
        let info = call(
            if source { file } else { folder },
            request,
            &[],
            &mut out,
            &mut [],
            deadline_after(30_000_000_000),
        )
        .map_err(from_error)?;
        if info.handles != 0 || info.bytes as usize != out.len() {
            return Err(BAD_MESSAGE);
        }
        response(request, &out)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use sumi_proto::{ACCESS_DENIED, EXISTS, IO, NO_SPACE, header::set_txid};

    fn run_until(replies: &[Status], stop: &dyn Fn() -> bool) -> (Result<bool, Status>, usize) {
        let to = CloneTo {
            token: 8,
            name: "file",
            mode: 0o640,
        };
        let mut i = 0;
        let result = attempt(to, stop, |file, bytes| {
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
        (result, i)
    }

    fn run(replies: &[Status]) -> Result<bool, Status> {
        let (result, asked) = run_until(replies, &|| false);
        assert_eq!(asked, replies.len());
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
        for s in [IO, NO_SPACE, EXISTS, BAD_MESSAGE, ACCESS_DENIED] {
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

    #[test]
    fn a_stopped_copy_is_not_asked_for_again() {
        let asked = Cell::new(0);
        let stop = || {
            asked.set(asked.get() + 1);
            asked.get() == 2
        };
        let replies = [OK, MORE, MORE, OK];
        assert_eq!(run_until(&replies, &stop), (Err(CANCELLED), 3));
        // One that is whole is not stopped any more.
        assert_eq!(run_until(&[OK, OK], &|| true), (Ok(true), 2));
    }
}
