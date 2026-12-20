//! The accounts protocol (consoles spec §16.2; plan 7d Task 2), spoken with `accountd` on four
//! kinds of connection, each reached through its own path:
//!
//! - **query** (`/svc/accounts`, anyone): [`LookupName`], [`LookupUid`], [`Me`] (the user of
//!   the stamp's uid) → [`UserReply`]; [`GroupsOf`] → [`GroupsReply`]; [`GetGroup`] →
//!   [`GroupReply`]; and [`ChangeOwn`]: a user changes their own password, the old one checked
//!   against the stamp's uid's hash (no admin needed).
//! - **verify** (`/admin/accounts/verify`, `logind` and `privd`): [`Verify`] → [`VerifyReply`]
//!   (the user and its groups) or `AccessDenied`, after the rate limit's delay.
//! - **admin** (`/admin/accounts/admin`, `privd`, which hands out one-use connections):
//!   [`AddUser`] → [`UserReply`] (the user as stored, with the uid and gid `accountd` picked;
//!   phase 7.6, ruling 76-C8 K1), [`RemoveUser`], [`SetGroups`], [`SetPassword`], each
//!   answered by a bare status; `accountd` accepts at most one change per admin connection.
//! - **setup** (`/admin/accounts/setup`, `logind` alone; KuraFS 6M-3b): [`SetupState`] →
//!   [`SetupReply`] (whether this fresh installation still needs its first administrator), and
//!   [`CreateFirstAdmin`] (a bare status): the first administrator of a fresh installation,
//!   made only while `accountd` is in setup mode, once. Once established, [`LoginHistory`]
//!   → [`HistoryReply`] and [`RecordLogin`] → bare status.
//!
//! No message carries a hash (invariant A1). Passwords are any bytes, at most
//! [`PASSWORD_MAX`]. Refusals are `NOT_FOUND`, `AccessDenied` and `BUSY` (too many checks
//! wait for that name), as bare status headers.

use alloc::vec::Vec;

use sumi_abi::MAX_GROUPS;

use crate::header::{Body, Header, Reader, Writer, codec, empty_message};
use crate::{BAD_MESSAGE, PATH_MAX, Status};

/// [`LookupName`], answered by [`UserReply`].
pub const LOOKUP_NAME: u32 = 0xB00;
/// [`LookupUid`], answered by [`UserReply`].
pub const LOOKUP_UID: u32 = 0xB01;
/// [`GroupsOf`], answered by [`GroupsReply`].
pub const GROUPS_OF: u32 = 0xB02;
/// [`GetGroup`], answered by [`GroupReply`].
pub const GROUP: u32 = 0xB03;
/// [`Me`], answered by [`UserReply`].
pub const ME: u32 = 0xB04;
/// [`Verify`], answered by [`VerifyReply`].
pub const VERIFY: u32 = 0xB10;
/// [`ChangeOwn`] (a bare status).
pub const CHANGE_OWN: u32 = 0xB11;
/// [`AddUser`], answered by [`UserReply`].
pub const ADD_USER: u32 = 0xB20;
/// [`RemoveUser`] (a bare status).
pub const REMOVE_USER: u32 = 0xB21;
/// [`SetGroups`] (a bare status).
pub const SET_GROUPS: u32 = 0xB22;
/// [`SetPassword`] (a bare status).
pub const SET_PASSWORD: u32 = 0xB23;
/// [`SetupState`], answered by [`SetupReply`] (KuraFS 6M-3b).
pub const SETUP_STATE: u32 = 0xB30;
/// [`CreateFirstAdmin`] (a bare status; KuraFS 6M-3b).
pub const CREATE_FIRST_ADMIN: u32 = 0xB31;

/// The longest user or group name.
pub const NAME_LEN_MAX: usize = 32;
/// The longest full name.
pub const FULL_NAME_MAX: usize = 255;
/// The longest home or shell path.
pub const PATH_LEN_MAX: usize = PATH_MAX;
/// The longest password.
pub const PASSWORD_MAX: usize = 256;
/// The most members a [`GroupReply`] lists.
pub const MEMBERS_MAX: usize = 1024;

/// A user (the fields of `etc/passwd`), as replies and [`AddUser`] carry it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct User<'a> {
    /// At most [`NAME_LEN_MAX`] bytes.
    pub name: &'a str,
    pub uid: u32,
    pub gid: u32,
    /// At most [`FULL_NAME_MAX`] bytes.
    pub full_name: &'a str,
    /// At most [`PATH_LEN_MAX`] bytes each.
    pub home: &'a str,
    pub shell: &'a str,
}

impl<'a> User<'a> {
    fn put(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.str8(self.name, NAME_LEN_MAX)?;
        w.u32(self.uid)?;
        w.u32(self.gid)?;
        w.str8(self.full_name, FULL_NAME_MAX)?;
        w.str16(self.home, PATH_LEN_MAX)?;
        w.str16(self.shell, PATH_LEN_MAX)
    }

    fn get(r: &mut Reader<'a>) -> Result<User<'a>, Status> {
        Ok(User {
            name: r.str8(NAME_LEN_MAX)?,
            uid: r.u32()?,
            gid: r.u32()?,
            full_name: r.str8(FULL_NAME_MAX)?,
            home: r.str16(PATH_LEN_MAX)?,
            shell: r.str16(PATH_LEN_MAX)?,
        })
    }
}

/// The user named `name`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LookupName<'a> {
    pub name: &'a str,
}

impl<'a> Body<'a> for LookupName<'a> {
    const ORDINAL: u32 = LOOKUP_NAME;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.str8(self.name, NAME_LEN_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(LookupName {
            name: r.str8(NAME_LEN_MAX)?,
        })
    }
}

codec!(LookupName<'a>);

/// The user with `uid`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LookupUid {
    pub uid: u32,
}

impl<'a> Body<'a> for LookupUid {
    const ORDINAL: u32 = LOOKUP_UID;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u32(self.uid)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(LookupUid { uid: r.u32()? })
    }
}

codec!(LookupUid);

empty_message!(
    /// The user of the uid the kernel stamps on this message.
    Me = ME
);

/// The reply to [`LookupName`], [`LookupUid`], [`Me`] or [`AddUser`]: the user (for
/// [`AddUser`], as stored). Its ordinal is its request's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UserReply<'a> {
    pub user: User<'a>,
}

/// Whether `ordinal` is answered by a [`UserReply`].
const fn user_reply(ordinal: u32) -> bool {
    matches!(ordinal, LOOKUP_NAME | LOOKUP_UID | ME | ADD_USER)
}

impl<'a> UserReply<'a> {
    /// Writes the whole message, the reply to a request of `ordinal` ([`LOOKUP_NAME`],
    /// [`LOOKUP_UID`], [`ME`] or [`ADD_USER`]; anything else is [`BAD_MESSAGE`]), header
    /// `txid` 0, to the start of `buf`; returns its length.
    pub fn encode(&self, ordinal: u32, buf: &mut [u8]) -> Result<usize, Status> {
        if !user_reply(ordinal) {
            return Err(BAD_MESSAGE);
        }
        let mut w = Writer::new(buf);
        w.header(&Header::new(ordinal))?;
        self.user.put(&mut w)?;
        Ok(w.len())
    }

    /// The reply in `buf` (the whole of it; its header says to which request);
    /// [`BAD_MESSAGE`] if it is anything else.
    pub fn decode(buf: &'a [u8]) -> Result<UserReply<'a>, Status> {
        let mut r = Reader::new(buf);
        let header = r.header()?;
        if !user_reply(header.ordinal) || header.flags != 0 {
            return Err(BAD_MESSAGE);
        }
        let user = User::get(&mut r)?;
        r.end()?;
        Ok(UserReply { user })
    }
}

/// The groups of the user `uid`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroupsOf {
    pub uid: u32,
}

impl<'a> Body<'a> for GroupsOf {
    const ORDINAL: u32 = GROUPS_OF;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u32(self.uid)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(GroupsOf { uid: r.u32()? })
    }
}

codec!(GroupsOf);

/// Writes a list of gids: a count (at most [`MAX_GROUPS`]), then each.
fn put_gids(w: &mut Writer<'_>, gids: &[u32]) -> Result<(), Status> {
    if gids.len() > MAX_GROUPS {
        return Err(BAD_MESSAGE);
    }
    // At most 16: fits.
    w.u8(gids.len() as u8)?;
    for &gid in gids {
        w.u32(gid)?;
    }
    Ok(())
}

fn get_gids(r: &mut Reader<'_>) -> Result<Vec<u32>, Status> {
    let count = usize::from(r.u8()?);
    if count > MAX_GROUPS {
        return Err(BAD_MESSAGE);
    }
    let mut gids = Vec::with_capacity(count);
    for _ in 0..count {
        gids.push(r.u32()?);
    }
    Ok(gids)
}

/// The reply to [`GroupsOf`]: the primary group first, then the others (at most
/// [`MAX_GROUPS`] in all, what an identity holds).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupsReply {
    pub gids: Vec<u32>,
}

impl<'a> Body<'a> for GroupsReply {
    const ORDINAL: u32 = GROUPS_OF;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        put_gids(w, &self.gids)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(GroupsReply { gids: get_gids(r)? })
    }
}

codec!(GroupsReply);

/// Which group [`GetGroup`] asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupKey<'a> {
    Gid(u32),
    Name(&'a str),
}

/// A group, by gid or by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GetGroup<'a> {
    pub key: GroupKey<'a>,
}

impl<'a> Body<'a> for GetGroup<'a> {
    const ORDINAL: u32 = GROUP;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        match self.key {
            GroupKey::Gid(gid) => {
                w.u8(0)?;
                w.u32(gid)
            }
            GroupKey::Name(name) => {
                w.u8(1)?;
                w.str8(name, NAME_LEN_MAX)
            }
        }
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let key = match r.u8()? {
            0 => GroupKey::Gid(r.u32()?),
            1 => GroupKey::Name(r.str8(NAME_LEN_MAX)?),
            _ => return Err(BAD_MESSAGE),
        };
        Ok(GetGroup { key })
    }
}

codec!(GetGroup<'a>);

/// Writes a list of names: a count (at most `max`), then each.
fn put_names(w: &mut Writer<'_>, names: &[&str], max: usize) -> Result<(), Status> {
    if names.len() > max {
        return Err(BAD_MESSAGE);
    }
    w.u16(u16::try_from(names.len()).map_err(|_| BAD_MESSAGE)?)?;
    for name in names {
        w.str8(name, NAME_LEN_MAX)?;
    }
    Ok(())
}

fn get_names<'a>(r: &mut Reader<'a>, max: usize) -> Result<Vec<&'a str>, Status> {
    let count = usize::from(r.u16()?);
    if count > max {
        return Err(BAD_MESSAGE);
    }
    let mut names = Vec::new();
    // At most `max` steps, each consuming at least a byte or failing.
    for _ in 0..count {
        names.push(r.str8(NAME_LEN_MAX)?);
    }
    Ok(names)
}

/// The reply to [`GetGroup`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupReply<'a> {
    pub name: &'a str,
    pub gid: u32,
    /// At most [`MEMBERS_MAX`].
    pub members: Vec<&'a str>,
}

impl<'a> Body<'a> for GroupReply<'a> {
    const ORDINAL: u32 = GROUP;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.str8(self.name, NAME_LEN_MAX)?;
        w.u32(self.gid)?;
        put_names(w, &self.members, MEMBERS_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(GroupReply {
            name: r.str8(NAME_LEN_MAX)?,
            gid: r.u32()?,
            members: get_names(r, MEMBERS_MAX)?,
        })
    }
}

codec!(GroupReply<'a>);

/// Checks `password` for the user `name` (on the verify connection). `Debug` hides the
/// password.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Verify<'a> {
    pub name: &'a str,
    /// Any bytes, at most [`PASSWORD_MAX`].
    pub password: &'a [u8],
}

impl<'a> Body<'a> for Verify<'a> {
    const ORDINAL: u32 = VERIFY;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.str8(self.name, NAME_LEN_MAX)?;
        w.blob(self.password, PASSWORD_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(Verify {
            name: r.str8(NAME_LEN_MAX)?,
            password: r.blob(PASSWORD_MAX)?,
        })
    }
}

codec!(Verify<'a>);

impl core::fmt::Debug for Verify<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Verify")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// The reply to a [`Verify`] that matched: the user and its groups (the primary first).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifyReply<'a> {
    pub user: User<'a>,
    /// At most [`MAX_GROUPS`].
    pub groups: Vec<u32>,
}

impl<'a> Body<'a> for VerifyReply<'a> {
    const ORDINAL: u32 = VERIFY;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.user.put(w)?;
        put_gids(w, &self.groups)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(VerifyReply {
            user: User::get(r)?,
            groups: get_gids(r)?,
        })
    }
}

codec!(VerifyReply<'a>);

/// Changes the password of the user of the stamp's uid from `old` to `new` (on the query
/// connection). `Debug` hides both passwords.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ChangeOwn<'a> {
    /// Any bytes, at most [`PASSWORD_MAX`] each.
    pub old: &'a [u8],
    pub new: &'a [u8],
}

impl<'a> Body<'a> for ChangeOwn<'a> {
    const ORDINAL: u32 = CHANGE_OWN;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.blob(self.old, PASSWORD_MAX)?;
        w.blob(self.new, PASSWORD_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(ChangeOwn {
            old: r.blob(PASSWORD_MAX)?,
            new: r.blob(PASSWORD_MAX)?,
        })
    }
}

codec!(ChangeOwn<'a>);

impl core::fmt::Debug for ChangeOwn<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ChangeOwn").finish_non_exhaustive()
    }
}

/// Adds a user (with no password: it cannot log in until one is set) and a new group of its
/// own name (on the admin connection). uid 0 asks `accountd` to pick the uid, gid 0 makes the
/// gid the uid; an explicit uid or gid must be a free person's number (from 1000, below 65534,
/// unused and not retired in this boot), else `Invalid` (phase 7.6, ruling 76-C8 K1).
/// Answered by the [`UserReply`] of the user as stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AddUser<'a> {
    pub user: User<'a>,
}

impl<'a> Body<'a> for AddUser<'a> {
    const ORDINAL: u32 = ADD_USER;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.user.put(w)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(AddUser {
            user: User::get(r)?,
        })
    }
}

codec!(AddUser<'a>);

/// Removes the user `name`, its password and its memberships (on the admin connection).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemoveUser<'a> {
    pub name: &'a str,
}

impl<'a> Body<'a> for RemoveUser<'a> {
    const ORDINAL: u32 = REMOVE_USER;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.str8(self.name, NAME_LEN_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(RemoveUser {
            name: r.str8(NAME_LEN_MAX)?,
        })
    }
}

codec!(RemoveUser<'a>);

/// Makes the user `name` a member of exactly `groups` (by name, at most [`MAX_GROUPS`]; its
/// primary group needs no listing) (on the admin connection).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetGroups<'a> {
    pub name: &'a str,
    pub groups: Vec<&'a str>,
}

impl<'a> Body<'a> for SetGroups<'a> {
    const ORDINAL: u32 = SET_GROUPS;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.str8(self.name, NAME_LEN_MAX)?;
        put_names(w, &self.groups, MAX_GROUPS)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(SetGroups {
            name: r.str8(NAME_LEN_MAX)?,
            groups: get_names(r, MAX_GROUPS)?,
        })
    }
}

codec!(SetGroups<'a>);

/// Sets the password of the user `name` (on the admin connection). `Debug` hides the
/// password.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SetPassword<'a> {
    pub name: &'a str,
    /// Any bytes, at most [`PASSWORD_MAX`].
    pub new: &'a [u8],
}

impl<'a> Body<'a> for SetPassword<'a> {
    const ORDINAL: u32 = SET_PASSWORD;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.str8(self.name, NAME_LEN_MAX)?;
        w.blob(self.new, PASSWORD_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(SetPassword {
            name: r.str8(NAME_LEN_MAX)?,
            new: r.blob(PASSWORD_MAX)?,
        })
    }
}

codec!(SetPassword<'a>);

impl core::fmt::Debug for SetPassword<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SetPassword")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

empty_message!(
    /// Whether the installation still needs its first administrator (on the setup connection;
    /// KuraFS 6M-3b), answered by [`SetupReply`].
    SetupState = SETUP_STATE
);

/// Where `accountd`'s setup mode is ([`SetupReply`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setup {
    /// A fresh installation with no account record: the first administrator is wanted.
    Needed,
    /// A [`CreateFirstAdmin`] is being carried out.
    Creating,
    /// The installation has its accounts (and login is enabled): nothing to set up.
    Established,
}

impl Setup {
    fn byte(self) -> u8 {
        match self {
            Setup::Needed => 1,
            Setup::Creating => 2,
            Setup::Established => 3,
        }
    }

    fn from_byte(b: u8) -> Result<Self, Status> {
        match b {
            1 => Ok(Setup::Needed),
            2 => Ok(Setup::Creating),
            3 => Ok(Setup::Established),
            _ => Err(BAD_MESSAGE),
        }
    }
}

/// The reply to [`SetupState`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetupReply {
    pub setup: Setup,
}

impl<'a> Body<'a> for SetupReply {
    const ORDINAL: u32 = SETUP_STATE;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u8(self.setup.byte())
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(SetupReply {
            setup: Setup::from_byte(r.u8()?)?,
        })
    }
}

codec!(SetupReply);

/// Makes the first administrator of a fresh installation (on the setup connection; KuraFS
/// 6M-3b): the user `name` with `full_name`, in the group `admin`, with `password`. Only while
/// [`Setup::Needed`]: `BUSY` while another is being made, `EXISTS` once the installation has
/// its accounts. `Debug` hides the password.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct CreateFirstAdmin<'a> {
    /// At most [`NAME_LEN_MAX`] bytes.
    pub name: &'a str,
    /// At most [`FULL_NAME_MAX`] bytes.
    pub full_name: &'a str,
    /// Any bytes, at most [`PASSWORD_MAX`].
    pub password: &'a [u8],
}

impl<'a> Body<'a> for CreateFirstAdmin<'a> {
    const ORDINAL: u32 = CREATE_FIRST_ADMIN;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.str8(self.name, NAME_LEN_MAX)?;
        w.str8(self.full_name, FULL_NAME_MAX)?;
        w.blob(self.password, PASSWORD_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(CreateFirstAdmin {
            name: r.str8(NAME_LEN_MAX)?,
            full_name: r.str8(FULL_NAME_MAX)?,
            password: r.blob(PASSWORD_MAX)?,
        })
    }
}

codec!(CreateFirstAdmin<'a>);

impl core::fmt::Debug for CreateFirstAdmin<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CreateFirstAdmin")
            .field("name", &self.name)
            .field("full_name", &self.full_name)
            .finish_non_exhaustive()
    }
}

/// Only on logind's setup connection. Never sent to a verifier or a session.
pub const LOGIN_HISTORY: u32 = 0xB32;
pub const RECORD_LOGIN: u32 = 0xB33;
pub const HISTORY_LIMIT: usize = 128;

empty_message!(
    /// Read the most recent successful console logins.
    LoginHistory = LOGIN_HISTORY
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordLogin {
    pub uid: u32,
    pub seconds: u64,
    pub console: u8,
}

impl RecordLogin {
    pub fn valid(&self) -> bool {
        (1..=5).contains(&self.console) && self.seconds <= 253_402_300_799
    }
}

impl<'a> Body<'a> for RecordLogin {
    const ORDINAL: u32 = RECORD_LOGIN;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if !self.valid() {
            return Err(BAD_MESSAGE);
        }
        w.u32(self.uid)?;
        w.u64(self.seconds)?;
        w.u8(self.console)
    }
    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let entry = Self {
            uid: r.u32()?,
            seconds: r.u64()?,
            console: r.u8()?,
        };
        entry.valid().then_some(entry).ok_or(BAD_MESSAGE)
    }
}
codec!(RecordLogin);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryReply(pub Vec<RecordLogin>);

impl<'a> Body<'a> for HistoryReply {
    const ORDINAL: u32 = LOGIN_HISTORY;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if self.0.len() > HISTORY_LIMIT {
            return Err(BAD_MESSAGE);
        }
        w.u8(self.0.len() as u8)?;
        for entry in &self.0 {
            entry.write(w)?;
        }
        Ok(())
    }
    fn read(header: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let count = usize::from(r.u8()?);
        if count > HISTORY_LIMIT {
            return Err(BAD_MESSAGE);
        }
        let mut rows = Vec::with_capacity(count);
        for _ in 0..count {
            rows.push(RecordLogin::read(header, r)?);
        }
        Ok(Self(rows))
    }
}
codec!(HistoryReply);

#[test]
fn bounded_console_history_round_trip() {
    let entry = RecordLogin {
        uid: 42,
        seconds: 100,
        console: 5,
    };
    let mut buf = [0; 2048];
    let history = HistoryReply(alloc::vec![entry; HISTORY_LIMIT]);
    let n = history.encode(&mut buf).unwrap();
    assert_eq!(HistoryReply::decode(&buf[..n]).unwrap(), history);
    assert!(HistoryReply::decode(&buf[..n - 1]).is_err());
    buf[n - 1] = 6;
    assert!(HistoryReply::decode(&buf[..n]).is_err());
    assert!(
        HistoryReply(alloc::vec![entry; HISTORY_LIMIT+1])
            .encode(&mut buf)
            .is_err()
    );
}
