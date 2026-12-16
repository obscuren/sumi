//! `sumi-posix` speaks Linux's numbers (invariant P4): its errno values and system call numbers
//! are checked against musl's own headers, the ones the C programs are compiled with.

use sumi_posix::calls::nr;
use sumi_posix::errno;

/// `#define NAME value` lines of a header, by name.
fn defines(text: &str, prefix: &str) -> Vec<(String, i64)> {
    text.lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            (w.next()? == "#define").then_some(())?;
            let name = w.next()?.strip_prefix(prefix)?;
            Some((name.to_owned(), w.next()?.parse().ok()?))
        })
        .collect()
}

#[test]
fn errno_values_match_linux() {
    let header = defines(
        include_str!("../../../third_party/musl/arch/generic/bits/errno.h"),
        "",
    );
    assert!(header.len() > 100);
    for &(name, value) in errno::ALL {
        let linux = header.iter().find(|(n, _)| n == name);
        assert_eq!(linux.map(|l| l.1), Some(i64::from(value)), "{name}");
    }
    assert!(errno::ALL.len() >= 25);
}

#[test]
fn syscall_numbers_match_linux() {
    let header = defines(
        include_str!("../../../third_party/musl/arch/x86_64/bits/syscall.h.in"),
        "__NR_",
    );
    for &(name, value) in nr::ALL {
        let linux = header.iter().find(|(n, _)| n == name);
        assert_eq!(linux.map(|l| l.1), Some(value), "{name}");
    }
    assert!(nr::ALL.len() >= 30);
}

#[test]
fn statuses_become_errno() {
    use sumi_abi::Error;
    use sumi_proto::from_error;
    let cases = [
        (sumi_proto::NOT_FOUND, errno::ENOENT),
        (sumi_proto::NOT_DIR, errno::ENOTDIR),
        (sumi_proto::EXISTS, errno::EEXIST),
        (sumi_proto::NOT_EMPTY, errno::ENOTEMPTY),
        (sumi_proto::CROSS_DEVICE, errno::EXDEV),
        (sumi_proto::NO_SPACE, errno::ENOSPC),
        (sumi_proto::BUSY, errno::EBUSY),
        (sumi_proto::BAD_PATH, errno::EINVAL),
        (sumi_proto::UNSUPPORTED, errno::ENOTSUP),
        (sumi_proto::IO, errno::EIO),
        (from_error(Error::AccessDenied), errno::EACCES),
        (from_error(Error::NoMemory), errno::ENOMEM),
        (from_error(Error::TimedOut), errno::ETIMEDOUT),
        (-9999, errno::EIO),
    ];
    for (status, e) in cases {
        assert_eq!(errno::from_status(status), e, "{status}");
    }
}

#[test]
fn arm_numbers_and_at_arguments_match_musl() {
    use sumi_posix::calls::arm64::{DIRECT, decode};
    let header = defines(
        include_str!("../../../third_party/musl/arch/aarch64/bits/syscall.h.in"),
        "__NR_",
    );
    for &(name, number, op) in DIRECT {
        assert!(header.contains(&(name.into(), number)), "{name}");
        assert_eq!(unsafe { decode(number, [0; 6]) }, Ok((op, [0; 6])));
    }
    let cwd = (-100i64) as u64;
    let ren = unsafe { decode(38, [cwd, 1, cwd, 2, 0, 0]) }.unwrap();
    assert_eq!((ren.0, &ren.1[..2]), (nr::RENAME, &[1, 2][..]));
    assert_eq!(
        unsafe { decode(35, [cwd, 1, 0x200, 0, 0, 0]) },
        Err(errno::ENOSYS)
    );
    assert_eq!(unsafe { decode(0, [0; 6]) }, Err(errno::ENOSYS));
    assert_eq!(
        unsafe { decode(79, [cwd, 1, 2, 0, 0, 0]) }.unwrap().0,
        nr::STAT
    );
}
