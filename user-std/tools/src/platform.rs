//! The tools' platform parts (ruling L17), in one place: a node's mode, owner, group and time,
//! the mode of new folders, setting a file's time, and the names of owners and groups.
//!
//! On Sumi they come from `std::os::sumi::fs` (what the node's server keeps: `/boot` keeps no
//! owners or times, and gives zeros) and the names from `/svc/accounts` (`LOOKUP_UID`, `GROUP`).
//! On the Mac, where the host tests run, from `std::os::unix::fs`, and the names are the
//! numbers.

use std::collections::HashMap;
use std::fs::{DirBuilder, Metadata};
use std::io;
use std::path::Path;

#[cfg(target_os = "sumi")]
use std::os::sumi::fs::{DirBuilderExt, MetadataExt};
#[cfg(not(target_os = "sumi"))]
use std::os::unix::fs::{DirBuilderExt, MetadataExt};

/// The mode bits of `m` (`0o7777`: the `rwx` bits and the sticky bit).
#[must_use]
pub fn mode(m: &Metadata) -> u32 {
    MetadataExt::mode(m) & 0o7777
}

/// The owner's uid.
#[must_use]
pub fn uid(m: &Metadata) -> u32 {
    m.uid()
}

/// The group's gid.
#[must_use]
pub fn gid(m: &Metadata) -> u32 {
    m.gid()
}

/// The time of the last change of the contents, in nanoseconds since 1970 (0: none kept).
#[cfg(target_os = "sumi")]
#[must_use]
pub fn mtime_ns(m: &Metadata) -> u64 {
    m.mtime_ns()
}

/// The time of the last change of the contents, in nanoseconds since 1970 (0: none kept).
#[cfg(not(target_os = "sumi"))]
#[must_use]
pub fn mtime_ns(m: &Metadata) -> u64 {
    let secs = u64::try_from(m.mtime()).unwrap_or(0);
    let nanos = u64::try_from(m.mtime_nsec()).unwrap_or(0);
    secs.saturating_mul(1_000_000_000).saturating_add(nanos)
}

/// Makes `builder` make folders of `mode`.
pub fn set_dir_mode(builder: &mut DirBuilder, mode: u32) {
    builder.mode(mode);
}

/// Sets the time of the existing file `path` to now. On Sumi the file protocol has no request
/// for it (`set_times` is `Unsupported`, ruling L17): the time is left as it is.
///
/// # Errors
///
/// The Mac's, if the file cannot be opened or its time set.
#[cfg(not(target_os = "sumi"))]
pub fn touch_time(path: &Path) -> io::Result<()> {
    std::fs::File::open(path)?.set_modified(std::time::SystemTime::now())
}

/// Sets the time of the existing file `path` to now. On Sumi the file protocol has no request
/// for it (`set_times` is `Unsupported`, ruling L17): the time is left as it is.
///
/// # Errors
///
/// None on Sumi.
#[cfg(target_os = "sumi")]
pub fn touch_time(path: &Path) -> io::Result<()> {
    let _ = path;
    Ok(())
}

/// The names of owners and groups, each looked up once.
#[derive(Default)]
pub struct Names {
    users: HashMap<u32, String>,
    groups: HashMap<u32, String>,
    accounts: Accounts,
}

impl Names {
    /// No names looked up yet.
    #[must_use]
    pub fn new() -> Names {
        Names::default()
    }

    /// The name of the user `uid`, or its number if it has none.
    pub fn user(&mut self, uid: u32) -> &str {
        let accounts = &mut self.accounts;
        self.users
            .entry(uid)
            .or_insert_with(|| accounts.user(uid).unwrap_or_else(|| uid.to_string()))
    }

    /// The name of the group `gid`, or its number if it has none.
    pub fn group(&mut self, gid: u32) -> &str {
        let accounts = &mut self.accounts;
        self.groups
            .entry(gid)
            .or_insert_with(|| accounts.group(gid).unwrap_or_else(|| gid.to_string()))
    }
}

#[cfg(target_os = "sumi")]
use sumi::Accounts;

/// On the Mac the names are the numbers (ruling L17).
#[cfg(not(target_os = "sumi"))]
#[derive(Default)]
struct Accounts;

#[cfg(not(target_os = "sumi"))]
impl Accounts {
    fn user(&mut self, _uid: u32) -> Option<String> {
        None
    }

    fn group(&mut self, _gid: u32) -> Option<String> {
        None
    }
}

/// `/svc/accounts`, asked for names.
#[cfg(target_os = "sumi")]
mod sumi {
    use sumi_abi::MSG_MAX_HANDLES;
    use sumi_proto::OK;
    use sumi_proto::accounts::{GetGroup, GroupKey, GroupReply, LookupUid, UserReply};
    use sumi_proto::header::Header;
    use sumi_rt::{Handle, call, deadline_after, handle_close, ns};

    const SECOND: u64 = 1_000_000_000;
    /// How long the open and each question may take.
    const WAIT_NS: u64 = 2 * SECOND;
    /// The largest reply: a user's fields, or a group with its members.
    const REPLY_MAX: usize = 64 * 1024;

    /// A connection to `/svc/accounts`, made on the first question; none if it could not be.
    #[derive(Default)]
    pub struct Accounts {
        conn: Option<Option<Handle>>,
    }

    impl Accounts {
        fn conn(&mut self) -> Option<Handle> {
            *self.conn.get_or_insert_with(|| {
                let view = ns::root()?;
                let opened = ns::open(view, "/svc/accounts", 0, deadline_after(WAIT_NS));
                let _ = handle_close(view);
                opened.ok().map(|(conn, _)| conn)
            })
        }

        /// Sends the request `encode` writes; the reply if its status is `OK`.
        fn ask(
            &mut self,
            encode: impl FnOnce(&mut [u8]) -> Result<usize, sumi_proto::Status>,
        ) -> Option<Vec<u8>> {
            let conn = self.conn()?;
            let mut req = vec![0u8; 256];
            let n = encode(&mut req).ok()?;
            req.truncate(n);
            let mut reply = vec![0u8; REPLY_MAX];
            let mut handles = [Handle(0); MSG_MAX_HANDLES];
            let info = call(
                conn,
                &mut req,
                &[],
                &mut reply,
                &mut handles,
                deadline_after(WAIT_NS),
            )
            .ok()?;
            for &h in &handles[..(info.handles as usize).min(MSG_MAX_HANDLES)] {
                let _ = handle_close(h);
            }
            reply.truncate((info.bytes as usize).min(REPLY_MAX));
            (Header::decode(&reply).ok()?.status == OK).then_some(reply)
        }

        /// The name of the user `uid` (`None`: no account, or no answer).
        pub fn user(&mut self, uid: u32) -> Option<String> {
            let reply = self.ask(|b| LookupUid { uid }.encode(b))?;
            Some(UserReply::decode(&reply).ok()?.user.name.to_owned())
        }

        /// The name of the group `gid` (`None`: no group, or no answer).
        pub fn group(&mut self, gid: u32) -> Option<String> {
            let key = GroupKey::Gid(gid);
            let reply = self.ask(|b| GetGroup { key }.encode(b))?;
            Some(GroupReply::decode(&reply).ok()?.name.to_owned())
        }
    }

    impl Drop for Accounts {
        fn drop(&mut self) {
            if let Some(Some(conn)) = self.conn {
                let _ = handle_close(conn);
            }
        }
    }
}
