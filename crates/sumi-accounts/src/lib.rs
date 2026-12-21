//! Accounts (consoles spec §16.2, §16.3): the pure parts `accountd` and xtask share.
//!
//! - [`files`]: the passwd, group and hash files.
//! - Hashing: Argon2id through RustCrypto's `argon2` (the plan's decision), written as PHC
//!   strings (`$argon2id$v=19$m=…,t=…,p=…$salt$hash`) that keep their costs, so [`PARAMS`] can
//!   be raised later and old hashes still verify. [`hash`] makes one from a salt the caller
//!   brings ([`SALT_LEN`] bytes: `random_get` on Sumi, the Mac's `OsRng` in xtask, ruling K11);
//!   [`verify`] checks one, refusing costs past [`M_KIB_MAX`] and [`T_MAX`] (a hash file holds
//!   nothing else, but `accountd` would not run out of memory on one).
//! - [`check_password`]: a name with no hash (no account, or root's empty one) costs the same
//!   as a wrong password: a fixed dummy hash ([`dummy_hash`]) is verified and the answer is
//!   no.
//! - [`Accounts`]: the users, groups and hashes `accountd` keeps, with the queries and the admin
//!   changes, and its [`Record`]: the four files' texts, the form `accountd` stores in its Kura
//!   storage (phase 7.6 spec §5.2, ruling 76-D13; phase 10 stage 3, decision C4).
//! - [`limit`]: the rate limit of verifications, per user name.
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod files;
pub mod limit;

#[cfg(test)]
mod tests;

use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use argon2::password_hash::{Output, PasswordHash, Salt, SaltString};
use argon2::{Algorithm, Argon2, Block, Params, Version};
use sumi_abi::MAX_GROUPS;

pub use files::{Group, User};
pub use zeroize::{Zeroize, Zeroizing};

/// Argon2id's costs: memory in KiB, passes, lanes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cost {
    pub m_kib: u32,
    pub t: u32,
    pub p: u32,
}

/// The costs new hashes are made with (plan 7d Task 2, ruling K12): never below OWASP's
/// minimum for Argon2id, m = 19 456 KiB, t = 2, p = 1. Measured under TCG in the login boot
/// (`accountd  verify took N ms`, three checks, 3 boots at once, 2026-12-08): t = 2 took
/// 166–187 ms, t = 8 674–703 ms, t = 9 758–788 ms. Ruling T2-I2 sets t = 6 (about 530 ms by
/// that slope): three times the floor's work, with room for a loaded host (the login boot
/// fails a check past 2000 ms and warns past 800 ms). PHC strings keep their costs, so t can
/// be raised later and old hashes still verify.
pub const PARAMS: Cost = Cost {
    m_kib: 19_456,
    t: 6,
    p: 1,
};

/// The most memory a hash may ask for (KiB): `accountd`'s cap holds one verification of it.
pub const M_KIB_MAX: u32 = 32 * 1024;
/// The most passes a hash may ask for.
pub const T_MAX: u32 = 16;
/// The bytes of a salt.
pub const SALT_LEN: usize = 16;
/// The longest password (protocol `accounts`' limit too).
pub const PASSWORD_MAX: usize = 256;
/// The first uid of a person (spec §16.2: 0 root, 1–999 system, 1000 and up people): xtask
/// refuses a person below it, and `ramfsd` makes a home for `root` and for every account from
/// it up.
pub const FIRST_PERSON: u32 = 1000;
/// `nobody`'s uid: a system account, though above [`FIRST_PERSON`].
pub const NOBODY: u32 = 65534;
/// The group `admin`'s gid: its members may approve system changes (`privd`).
pub const ADMIN_GID: u32 = 10;
/// `root`'s shell, and every person's the first-administrator setup makes.
pub const ROOT_SHELL: &str = "/bin/fude";
/// The uid or gid of a user to add that asks `accountd` to pick one ([`Accounts::add_user`]):
/// no account is ever added with it (it is root's, a system account's).
pub const PICK: u32 = 0;

/// Whether the account of `uid` is a system account (below [`FIRST_PERSON`], or [`NOBODY`]):
/// never removed, never given other groups, never given to a new user (phase 7.6, ruling 76-C8
/// I4 and K1). A property of the target account, never a test of who asks.
pub const fn system_account(uid: u32) -> bool {
    uid < FIRST_PERSON || uid == NOBODY
}
/// The key `accountd`'s rate limit shares among every name with no account ([`limit_key`]).
pub const UNKNOWN_KEY: &str = "?";

/// What `accountd` holds once started, in 4 KiB frames, besides what it serves: Argon2's
/// working memory for [`PARAMS`] (taken once at start, ruling T2-I1: 19 MiB, 4864 frames)
/// and its program, stacks and heap (2048, about the frames it held before the working memory
/// was taken at start; task 2's re-review).
pub const ACCOUNTD_START_FRAMES: u64 = PARAMS.m_kib as u64 / 4 + 2048;
/// `accountd`'s `reserve_frames` in every configuration (pinned by `sumi-config`'s
/// `accountd_is_configured`): its whole start (final review I1), held while it runs, so that it
/// serves whatever else has taken the machine's pool; a restart claims it again from the pool
/// (`start_child` makes a fresh job a start, and a job's reserve goes back at its death, J9).
pub const ACCOUNTD_RESERVE_FRAMES: u64 = 6912;
const _: () = assert!(ACCOUNTD_RESERVE_FRAMES >= ACCOUNTD_START_FRAMES);

/// New passwords must contain 1 to [`PASSWORD_MAX`] bytes (D14). Setup,
/// `passwd` and development seeding share this rule. The account service
/// checks the bytes independently before creating or replacing a hash.
/// This rule does not change how an existing password is verified.
pub fn new_password_ok(password: &[u8]) -> bool {
    (1..=PASSWORD_MAX).contains(&password.len())
}

/// What [`read_password_line`] read.
pub enum PasswordLine {
    /// A line, without its line break (`\n` or `\r\n`), at most [`PASSWORD_MAX`] bytes.
    Line(Zeroizing<Vec<u8>>),
    /// A line longer than [`PASSWORD_MAX`]: read to its end, and dropped.
    TooLong,
    /// The input ended before a line began.
    End,
}

/// Reads one line of a password from `bytes` into one buffer of [`PASSWORD_MAX`] + 2 bytes,
/// made up front and never grown, so no earlier copy of it is freed unzeroed (final re-review
/// N5). A longer line is read to its end (the next line is then read as usual) but not kept;
/// the last line needs no line break. A read error is passed on.
pub fn read_password_line<E>(
    bytes: &mut impl Iterator<Item = Result<u8, E>>,
) -> Result<PasswordLine, E> {
    let mut line = Zeroizing::new(Vec::with_capacity(PASSWORD_MAX + 2));
    let mut too_long = false;
    let mut any = false;
    for byte in bytes.by_ref() {
        let byte = byte?;
        any = true;
        if byte == b'\n' {
            // Only CRLF consumes a CR. At EOF a final CR belongs to the
            // input, including a 257th byte that must cause refusal.
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            break;
        }
        // Room for the longest password and a `\r`; past that, nothing more is kept.
        if line.len() < PASSWORD_MAX + 1 {
            line.push(byte);
        } else {
            too_long = true;
        }
    }
    if !any {
        return Ok(PasswordLine::End);
    }
    if too_long || line.len() > PASSWORD_MAX {
        return Ok(PasswordLine::TooLong);
    }
    Ok(PasswordLine::Line(line))
}

/// The key of `accountd`'s rate limit for a check of `account`'s password: the account's own
/// name (`VERIFY` of a name, or `CHANGE_OWN` of the stamp's user), or [`UNKNOWN_KEY`] for every
/// name that is no account's (Review Focus 1: per user, never per connection).
pub fn limit_key(account: Option<&User>) -> &str {
    account.map_or(UNKNOWN_KEY, |u| u.name.as_str())
}

/// Why a hash could not be made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HashError {
    /// Costs Argon2 refuses, or more memory than the [`Memory`] holds.
    Cost,
    /// A password longer than [`PASSWORD_MAX`].
    TooLong,
    /// The hash failed (no memory for [`hash`]'s own [`Memory`], among others).
    Failed,
}

/// The output Argon2 makes for a new hash (its default, 32 bytes).
const OUTPUT_LEN: usize = Params::DEFAULT_OUTPUT_LEN;

/// The working memory of Argon2 (review I1, ruling T2-I1): made once, fallibly, and reused by
/// every hash and check run through it, so a check never allocates. `accountd` makes one at
/// start for [`PARAMS`]' memory and runs every check and new hash through it, one at a time; a
/// hash that needs more than it holds is refused ([`HashError::Cost`], or a no), never grown
/// into. Its blocks hold what the last run left (derived from a password, as the hash is).
pub struct Memory {
    blocks: Vec<Block>,
}

impl Memory {
    /// Working memory for costs of up to `m_kib` KiB (a block is 1 KiB), written through once
    /// so that its pages are there now, not at the first check; `None` if the allocator cannot
    /// give it.
    pub fn new(m_kib: u32) -> Option<Memory> {
        let count = usize::try_from(m_kib).ok()?;
        let mut blocks = Vec::new();
        blocks.try_reserve_exact(count).ok()?;
        // Within the capacity reserved: no allocation.
        blocks.resize(count, Block::default());
        Some(Memory { blocks })
    }

    /// How many KiB it holds.
    pub fn kib(&self) -> usize {
        self.blocks.len()
    }

    /// Erase all Argon2 scratch blocks while retaining the allocation.
    /// Recovery uses this after every hash attempt, including failures.
    /// The caller still clears its own proof and transport buffers.
    pub fn clear(&mut self) {
        for block in &mut self.blocks {
            block.as_mut().zeroize();
        }
    }

    /// Runs Argon2id with `cost` over `password` and `salt` into `out`, in this memory.
    fn run(
        &mut self,
        cost: Cost,
        password: &[u8],
        salt: &[u8],
        out: &mut [u8],
    ) -> Result<(), HashError> {
        let argon = argon2(cost)?;
        if argon.params().block_count() > self.blocks.len() {
            return Err(HashError::Cost);
        }
        argon
            .hash_password_into_with_memory(password, salt, out, &mut self.blocks)
            .map_err(|_| HashError::Failed)
    }

    /// The PHC string of `password` hashed with [`PARAMS`] and `salt`.
    pub fn hash(&mut self, password: &[u8], salt: &[u8; SALT_LEN]) -> Result<String, HashError> {
        self.hash_with(PARAMS, password, salt)
    }

    /// The PHC string of `password` hashed with `cost` and `salt`: the same string
    /// `argon2`'s own `PasswordHasher` makes (host-tested).
    pub fn hash_with(
        &mut self,
        cost: Cost,
        password: &[u8],
        salt: &[u8; SALT_LEN],
    ) -> Result<String, HashError> {
        if password.len() > PASSWORD_MAX {
            return Err(HashError::TooLong);
        }
        let mut out = Zeroizing::new([0u8; OUTPUT_LEN]);
        self.run(cost, password, salt, out.as_mut())?;
        let salt = SaltString::encode_b64(salt).map_err(|_| HashError::Failed)?;
        let output = Output::new(out.as_ref()).map_err(|_| HashError::Failed)?;
        Ok(alloc::format!(
            "$argon2id$v=19$m={},t={},p={}${}${}",
            cost.m_kib,
            cost.t,
            cost.p,
            salt.as_str(),
            output
        ))
    }

    /// Whether `password` matches the PHC string `phc`, with the costs `phc` keeps, compared in
    /// constant time. False for a hash [`cost_of`] refuses or that needs more memory than this
    /// holds, a password longer than [`PASSWORD_MAX`], or any failure.
    pub fn verify(&mut self, phc: &str, password: &[u8]) -> bool {
        if password.len() > PASSWORD_MAX {
            return false;
        }
        let Some(cost) = cost_of(phc) else {
            return false;
        };
        let Ok(hash) = PasswordHash::new(phc) else {
            return false;
        };
        let (Some(salt), Some(expected)) = (hash.salt, hash.hash) else {
            return false;
        };
        let mut salt_bytes = [0u8; Salt::MAX_LENGTH];
        let Ok(salt) = salt.decode_b64(&mut salt_bytes) else {
            return false;
        };
        let mut out = Zeroizing::new([0u8; Output::MAX_LENGTH]);
        let out = &mut out[..expected.len()];
        if self.run(cost, password, salt, out).is_err() {
            return false;
        }
        // `Output`'s equality is constant-time.
        Output::new(out).is_ok_and(|got| got == expected)
    }
}

fn argon2(cost: Cost) -> Result<Argon2<'static>, HashError> {
    let params = Params::new(cost.m_kib, cost.t, cost.p, None).map_err(|_| HashError::Cost)?;
    Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, params))
}

/// The PHC string of `password` hashed with [`PARAMS`] and `salt`, in a [`Memory`] of its own
/// (xtask on the Mac; `accountd` keeps one [`Memory`] instead).
pub fn hash(password: &[u8], salt: &[u8; SALT_LEN]) -> Result<String, HashError> {
    hash_with(PARAMS, password, salt)
}

/// The PHC string of `password` hashed with `cost` and `salt`, in a [`Memory`] of its own
/// (tests make hashes with other costs; everything else uses [`hash`]).
pub fn hash_with(cost: Cost, password: &[u8], salt: &[u8; SALT_LEN]) -> Result<String, HashError> {
    Memory::new(cost.m_kib)
        .ok_or(HashError::Failed)?
        .hash_with(cost, password, salt)
}

/// The costs `phc` asks for, if it is an Argon2id hash of version 19 with one lane within
/// [`M_KIB_MAX`] and [`T_MAX`]; `None` for anything else.
pub fn cost_of(phc: &str) -> Option<Cost> {
    let hash = PasswordHash::new(phc).ok()?;
    if hash.algorithm.as_str() != "argon2id" || hash.version != Some(0x13) {
        return None;
    }
    let params = Params::try_from(&hash).ok()?;
    let cost = Cost {
        m_kib: params.m_cost(),
        t: params.t_cost(),
        p: params.p_cost(),
    };
    (cost.m_kib <= M_KIB_MAX && cost.t <= T_MAX && cost.p == 1 && hash.hash.is_some())
        .then_some(cost)
}

/// Whether `password` matches the PHC string `phc` ([`Memory::verify`]), in a [`Memory`] of
/// its own sized to `phc`'s costs (xtask and the host tests; `accountd` keeps one).
pub fn verify(phc: &str, password: &[u8]) -> bool {
    match cost_of(phc).and_then(|c| Memory::new(c.m_kib)) {
        Some(mut memory) => memory.verify(phc, password),
        None => false,
    }
}

/// A hash no password matches, with [`PARAMS`]' costs, so that verifying it takes as long as
/// a real one: a fixed salt and a fixed output (an all-zero Argon2 output is as likely as any
/// other, 2⁻²⁵⁶).
pub fn dummy_hash() -> String {
    alloc::format!(
        "$argon2id$v=19$m={},t={},p={}$AAAAAAAAAAAAAAAAAAAAAA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        PARAMS.m_kib,
        PARAMS.t,
        PARAMS.p
    )
}

/// Checks `password` against `stored` (a user's PHC string) with `verify`; a name with no hash
/// (`None`: no such account; or root's empty hash) verifies [`dummy_hash`] instead and is a
/// no whatever that says, so it takes the same path and time as a wrong password.
pub fn check_password(
    stored: Option<&str>,
    password: &[u8],
    verify: impl FnOnce(&str, &[u8]) -> bool,
) -> bool {
    match stored {
        Some(phc) if !phc.is_empty() => verify(phc, password),
        _ => {
            let _ = verify(&dummy_hash(), password);
            false
        }
    }
}

/// Why `accountd` refused a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// No such user or group.
    NotFound,
    /// A name or uid that exists already.
    Exists,
    /// A field that breaks the files' rules.
    Invalid,
    /// Past a limit ([`files::USERS_MAX`], [`MAX_GROUPS`], [`files::MEMBERS_MAX`]).
    Full,
}

impl Refused {
    /// The status `accountd` answers it with (ruling K5): `NOT_FOUND`, `EXISTS`, the kernel's
    /// `Invalid`, `NO_SPACE`.
    pub const fn status(self) -> sumi_proto::Status {
        match self {
            Refused::NotFound => sumi_proto::NOT_FOUND,
            Refused::Exists => sumi_proto::EXISTS,
            Refused::Invalid => sumi_proto::from_error(sumi_abi::Error::Invalid),
            Refused::Full => sumi_proto::NO_SPACE,
        }
    }
}

/// The users, groups and hashes `accountd` keeps (see the crate docs). Its `Debug` leaves the
/// hashes out.
#[derive(Clone, Default)]
pub struct Accounts {
    users: Vec<User>,
    groups: Vec<Group>,
    /// `(name, PHC string)`; empty for an account that cannot log in. Each hash is zeroed
    /// when it is replaced or removed (final review M1).
    hashes: Vec<(String, Zeroizing<String>)>,
    /// The uids given or removed, and the gids of the groups made or removed with them: never
    /// given again ([`Accounts::add_user`]). In the [`Record`] since phase 10 stage 3 (decision
    /// C5), so they survive a restart and a reboot as the removed users' files do
    /// ([`Accounts::with_retired`]).
    retired: BTreeSet<u32>,
}

/// The accounts as the four files' texts (`etc/passwd`, `etc/group`, the hash file and the
/// retired numbers), in exactly the formats xtask writes ([`files::write_passwd`],
/// [`files::write_group`], [`files::write_hashes`], [`files::write_retired`]): the form
/// `accountd` keeps in its storage (phase 7.6 spec §5.2, ruling 76-D13; phase 10 stage 3,
/// decision C4). [`Accounts::load`] of the first three, [`Accounts::with_retired`] of the
/// fourth, gives the same accounts back. Its `Debug` leaves the hashes out, and the hash file's
/// text is zeroed when a record is dropped (`accountd` makes a new one after every change;
/// final review M1).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Record {
    pub passwd: String,
    pub group: String,
    pub hashes: Zeroizing<String>,
    pub retired: String,
}

impl core::fmt::Debug for Record {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Record")
            .field("passwd", &self.passwd)
            .field("group", &self.group)
            .field("hashes", &self.hashes.len())
            .field("retired", &self.retired)
            .finish()
    }
}

/// Why a file would not load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadReason {
    /// A line that breaks the file's rules (or a hash for no user).
    BadLine,
    /// The user `uid` is in more than [`MAX_GROUPS`] groups, its primary group included (the
    /// refusal `set_groups` answers [`Refused::Full`]; spec §5.2, ruling 76-D14). The error's
    /// line is the `etc/group` line that adds the 17th.
    TooManyGroups { uid: u32 },
}

/// A file that would not load: which, its first bad line, and why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadError {
    pub file: &'static str,
    pub line: files::Line,
    pub reason: LoadReason,
}

impl core::fmt::Debug for Accounts {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Accounts")
            .field("users", &self.users)
            .field("groups", &self.groups)
            .field("hashes", &self.hashes.len())
            .finish()
    }
}

impl Accounts {
    /// The base every installation's accounts start from (KuraFS 6M-3b; xtask's
    /// `accounts::files` builds on it too): the user `root` (uid and gid 0, home `/home/root`,
    /// shell [`ROOT_SHELL`]) with no password, so it cannot log in, and the groups `root` (0)
    /// and `admin` ([`ADMIN_GID`]), listing nobody. Nothing is retired.
    pub fn base() -> Accounts {
        Accounts {
            users: alloc::vec![User {
                name: "root".into(),
                uid: 0,
                gid: 0,
                full_name: "root".into(),
                home: "/home/root".into(),
                shell: ROOT_SHELL.into(),
            }],
            groups: alloc::vec![
                Group {
                    name: "root".into(),
                    gid: 0,
                    members: Vec::new(),
                },
                Group {
                    name: "admin".into(),
                    gid: ADMIN_GID,
                    members: Vec::new(),
                },
            ],
            hashes: alloc::vec![("root".into(), Zeroizing::new(String::new()))],
            retired: BTreeSet::new(),
        }
    }

    /// The accounts of a fresh installation once its first administrator is made (KuraFS
    /// 6M-3b): [`Accounts::base`] and the person `name` (`full_name`; the uid and its own
    /// group's gid picked as [`Accounts::add_user`] picks them, 1000 on the base; home
    /// `/home/<name>`, shell [`ROOT_SHELL`]), listed in `admin`, with the password hash `phc`.
    /// A name that is not a valid account name, or is `root`'s or a group's, and a full name
    /// the record could not hold, are refused as `add_user` refuses them; so is the recovery
    /// console's own account name (`sumi_proto::rescue::RESCUE_USER`, KuraFS 6M-3b-2, note
    /// §3), so a file the rescue identity owns never reads as the administrator's. The result
    /// loads back from its own [`Record`] to the same accounts.
    pub fn first_admin(name: &str, full_name: &str, phc: String) -> Result<Accounts, Refused> {
        let mut accounts = Accounts::first_admin_without_password(name, full_name)?;
        accounts.set_hash(name, phc)?;
        Ok(accounts)
    }

    /// Whether [`Accounts::first_admin`] would take `name` and `full_name` (its refusal if not),
    /// before a hash is made for them: what `logind` and `accountd` check as soon as they are
    /// typed and sent (KuraFS 6M-3b).
    pub fn check_first_admin(name: &str, full_name: &str) -> Result<(), Refused> {
        Accounts::first_admin_without_password(name, full_name).map(drop)
    }

    fn first_admin_without_password(name: &str, full_name: &str) -> Result<Accounts, Refused> {
        if !files::valid_name(name)
            || !files::valid_full_name(full_name)
            || name == sumi_proto::rescue::RESCUE_USER
        {
            return Err(Refused::Invalid);
        }
        let mut accounts = Accounts::base();
        accounts.add_user(User {
            name: name.into(),
            uid: PICK,
            gid: PICK,
            full_name: full_name.into(),
            home: alloc::format!("/home/{name}"),
            shell: ROOT_SHELL.into(),
        })?;
        accounts.set_groups(name, &["admin"])?;
        Ok(accounts)
    }

    /// The accounts of the three files' text. A hash for a name with no user is refused (on
    /// its line), and so is a user in more than [`MAX_GROUPS`] groups (on the `etc/group` line
    /// that adds the 17th); a user without a hash cannot log in. Nothing is retired yet.
    pub fn load(passwd: &str, group: &str, hashes_text: &str) -> Result<Accounts, LoadError> {
        let users = files::parse_passwd(passwd).map_err(|line| LoadError {
            file: "passwd",
            line,
            reason: LoadReason::BadLine,
        })?;
        let groups = files::parse_group(group).map_err(|line| LoadError {
            file: "group",
            line,
            reason: LoadReason::BadLine,
        })?;
        too_many_groups(&users, &groups, group)?;
        let hashes: Vec<(String, Zeroizing<String>)> = files::parse_hashes(hashes_text)
            .map_err(|line| LoadError {
                file: "hashes",
                line,
                reason: LoadReason::BadLine,
            })?
            .into_iter()
            .map(|(name, phc)| (name, Zeroizing::new(phc)))
            .collect();
        if let Some((name, _)) = hashes
            .iter()
            .find(|(name, _)| !users.iter().any(|u| &u.name == name))
        {
            // The line of its record (the parser accepted the file, so it is there).
            let line = hashes_text
                .lines()
                .position(|l| l.split(':').next() == Some(name.as_str()))
                .map_or(u32::MAX, |i| u32::try_from(i + 1).unwrap_or(u32::MAX));
            return Err(LoadError {
                file: "hashes",
                line: files::Line {
                    line,
                    why: "a hash for no user",
                },
                reason: LoadReason::BadLine,
            });
        }
        Ok(Accounts {
            users,
            groups,
            hashes,
            retired: BTreeSet::new(),
        })
    }

    /// The numbers never given again (see [`Accounts::add_user`]).
    pub fn retired(&self) -> &BTreeSet<u32> {
        &self.retired
    }

    /// The accounts with `retired` as the numbers never given again: those of a stored
    /// [`Record`] (`files::parse_retired` of its `retired`; phase 10 stage 3, decision C5).
    #[must_use]
    pub fn with_retired(mut self, retired: BTreeSet<u32>) -> Accounts {
        self.retired = retired;
        self
    }

    /// The accounts as the four files' texts (see [`Record`]).
    pub fn record(&self) -> Record {
        Record {
            passwd: files::write_passwd(&self.users),
            group: files::write_group(&self.groups),
            hashes: Zeroizing::new(files::write_hashes(&self.hashes)),
            retired: files::write_retired(&self.retired),
        }
    }

    pub fn users(&self) -> &[User] {
        &self.users
    }

    pub fn groups(&self) -> &[Group] {
        &self.groups
    }

    pub fn user_by_name(&self, name: &str) -> Option<&User> {
        self.users.iter().find(|u| u.name == name)
    }

    pub fn user_by_uid(&self, uid: u32) -> Option<&User> {
        self.users.iter().find(|u| u.uid == uid)
    }

    pub fn group_by_gid(&self, gid: u32) -> Option<&Group> {
        self.groups.iter().find(|g| g.gid == gid)
    }

    pub fn group_by_name(&self, name: &str) -> Option<&Group> {
        self.groups.iter().find(|g| g.name == name)
    }

    /// The groups of the user `uid`: its primary group first, then every group that lists it,
    /// in file order. Never more than [`MAX_GROUPS`] (what an identity holds): `load`,
    /// `add_user` and `set_groups` refuse every way past it, so nothing is cut here (spec
    /// §5.2). `None` if no user has that uid.
    pub fn groups_of(&self, uid: u32) -> Option<Vec<u32>> {
        let user = self.user_by_uid(uid)?;
        let mut gids = alloc::vec![user.gid];
        for g in &self.groups {
            if g.gid != user.gid && g.members.contains(&user.name) {
                gids.push(g.gid);
            }
        }
        debug_assert!(
            gids.len() <= MAX_GROUPS,
            "uid {uid} in {} groups",
            gids.len()
        );
        Some(gids)
    }

    /// Whether `n` may be a new user's uid or gid (phase 7.6, ruling 76-C8 K1): a person's
    /// number ([`FIRST_PERSON`] up to, not including, [`NOBODY`]), no user's uid, no group's
    /// gid, and not retired.
    fn free(&self, n: u32) -> bool {
        (FIRST_PERSON..NOBODY).contains(&n)
            && self.user_by_uid(n).is_none()
            && self.group_by_gid(n).is_none()
            && !self.retired.contains(&n)
    }

    /// The PHC string of `name`'s password: `None` if there is no such user or it cannot log
    /// in (no hash, or an empty one).
    pub fn hash_of(&self, name: &str) -> Option<&str> {
        self.hashes
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, phc)| phc.as_str())
            .filter(|phc| !phc.is_empty())
    }

    /// Sets `name`'s hash to the PHC string `phc`.
    pub fn set_hash(&mut self, name: &str, phc: String) -> Result<(), Refused> {
        if self.user_by_name(name).is_none() {
            return Err(Refused::NotFound);
        }
        if phc.is_empty() || !phc.starts_with('$') || phc.len() > files::PHC_LEN_MAX {
            return Err(Refused::Invalid);
        }
        match self.hashes.iter_mut().find(|(n, _)| n == name) {
            // The old hash is zeroed as it is dropped.
            Some((_, old)) => *old = Zeroizing::new(phc),
            None => self.hashes.push((name.to_string(), Zeroizing::new(phc))),
        }
        Ok(())
    }

    /// Sets the hash of `name` to `phc` only if `name` is still the user of `uid`
    /// ([`Refused::NotFound`] otherwise; ruling 76-T2a-cv): `accountd` makes a hash for a user
    /// on its worker, and in that while the user may be removed and the name given to another
    /// (a new uid: uids are never given twice in a boot), who must not get the old password.
    pub fn set_hash_for(&mut self, name: &str, uid: u32, phc: String) -> Result<(), Refused> {
        if self.user_by_name(name).map(|u| u.uid) != Some(uid) {
            return Err(Refused::NotFound);
        }
        self.set_hash(name, phc)
    }

    /// Adds `user` (with no password: it cannot log in until one is set) and a new group of
    /// its own name, and answers the user as stored (phase 7.6, ruling 76-C8 K1):
    ///
    /// - uid [`PICK`] (0) picks the smallest free n: from [`FIRST_PERSON`],
    ///   below [`NOBODY`], no user's uid, no group's gid, not retired;
    /// - gid [`PICK`] makes the new group's gid the uid;
    /// - an explicit uid or gid that is not free in the same sense is [`Refused::Invalid`]
    ///   (a system number, a taken one such as `admin`'s 10, or one retired);
    /// - a name a user or a group has is [`Refused::Exists`], and so is a name a group lists
    ///   as a member (only a hand-made `etc/group` lists a name no user has; ruling
    ///   76-T2a-cv: the new user would come with those groups, `admin` among them).
    ///
    /// A field the record could not hold as it is (a full name with `:` or a line break,
    /// which would write other fields or other users into `etc/passwd`) is
    /// [`Refused::Invalid`]: the record with the new user must load back to exactly the users
    /// there were and the new one (phase 7.6 Task 2b, review I2).
    ///
    /// The uid and the gid are retired: never given again. A refused add changes
    /// nothing and retires nothing.
    pub fn add_user(&mut self, mut user: User) -> Result<User, Refused> {
        let passwd = files::write_passwd(core::slice::from_ref(&user));
        if files::parse_passwd(&passwd).as_deref() != Ok(core::slice::from_ref(&user)) {
            return Err(Refused::Invalid);
        }
        let listed = self.groups.iter().any(|g| g.members.contains(&user.name));
        if self.user_by_name(&user.name).is_some()
            || self.group_by_name(&user.name).is_some()
            || listed
        {
            return Err(Refused::Exists);
        }
        if self.users.len() >= files::USERS_MAX || self.groups.len() >= files::GROUPS_MAX {
            return Err(Refused::Full);
        }
        if user.gid != PICK && !self.free(user.gid) {
            return Err(Refused::Invalid);
        }
        if user.uid == PICK {
            user.uid = (FIRST_PERSON..NOBODY)
                .find(|&n| self.free(n))
                .ok_or(Refused::Full)?;
        } else if !self.free(user.uid) {
            return Err(Refused::Invalid);
        }
        if user.gid == PICK {
            user.gid = user.uid;
        }
        // The record as it will be: it loads back to these users, no more and no other.
        let mut all = self.users.clone();
        all.push(user.clone());
        if files::parse_passwd(&files::write_passwd(&all)).as_ref() != Ok(&all) {
            return Err(Refused::Invalid);
        }
        self.groups.push(Group {
            name: user.name.clone(),
            gid: user.gid,
            members: Vec::new(),
        });
        self.retired.insert(user.uid);
        self.retired.insert(user.gid);
        self.users.push(user.clone());
        Ok(user)
    }

    /// Removes the user `name`, its hash, its name from every group's members, and its own
    /// group (its name and its primary gid) if no other user has that as primary group and it
    /// lists no members (ruling 76-D9). A system account ([`system_account`]) is
    /// [`Refused::Invalid`] and nothing changes (ruling 76-C8 I4). The uid, and the gid of a
    /// group removed with it, are retired.
    pub fn remove_user(&mut self, name: &str) -> Result<(), Refused> {
        let at = self
            .users
            .iter()
            .position(|u| u.name == name)
            .ok_or(Refused::NotFound)?;
        if system_account(self.users[at].uid) {
            return Err(Refused::Invalid);
        }
        let user = self.users.remove(at);
        self.hashes.retain(|(n, _)| n != name);
        for g in &mut self.groups {
            g.members.retain(|m| m != name);
        }
        self.retired.insert(user.uid);
        let shared = self.users.iter().any(|u| u.gid == user.gid);
        if !shared {
            let own = self
                .groups
                .iter()
                .position(|g| g.gid == user.gid && g.name == user.name && g.members.is_empty());
            if let Some(own) = own {
                self.groups.remove(own);
                self.retired.insert(user.gid);
            }
        }
        Ok(())
    }

    /// Makes `name` a member of exactly the groups named `groups` (besides its primary group,
    /// which needs no listing): listed in those, removed from every other. A system account
    /// ([`system_account`]) is [`Refused::Invalid`] and nothing changes (ruling 76-C8 I4).
    pub fn set_groups(&mut self, name: &str, groups: &[&str]) -> Result<(), Refused> {
        let user = self.user_by_name(name).ok_or(Refused::NotFound)?;
        if system_account(user.uid) {
            return Err(Refused::Invalid);
        }
        let primary = user.gid;
        let mut extra = 0;
        for (i, g) in groups.iter().enumerate() {
            let group = self.group_by_name(g).ok_or(Refused::NotFound)?;
            if groups[..i].contains(g) {
                return Err(Refused::Invalid);
            }
            if group.gid != primary {
                extra += 1;
            }
        }
        if extra + 1 > MAX_GROUPS {
            return Err(Refused::Full);
        }
        for g in &self.groups {
            let wanted = groups.contains(&g.name.as_str());
            let listed = g.members.iter().any(|m| m == name);
            if wanted && !listed && g.members.len() >= files::MEMBERS_MAX {
                return Err(Refused::Full);
            }
        }
        for g in &mut self.groups {
            let wanted = groups.contains(&g.name.as_str());
            let listed = g.members.iter().any(|m| m == name);
            if wanted && !listed {
                g.members.push(name.to_string());
            } else if !wanted && listed {
                g.members.retain(|m| m != name);
            }
        }
        Ok(())
    }
}

// The line's words say 16.
const _: () = assert!(MAX_GROUPS == 16);

/// Refuses a user in more than [`MAX_GROUPS`] groups, its primary group included (counted as
/// [`Accounts::groups_of`] counts): the error names the uid and the line of `group_text` that
/// adds the 17th group.
fn too_many_groups(users: &[User], groups: &[Group], group_text: &str) -> Result<(), LoadError> {
    let mut counts: alloc::collections::BTreeMap<&str, (u32, u32, usize)> = users
        .iter()
        .map(|u| (u.name.as_str(), (u.uid, u.gid, 1)))
        .collect();
    // The parser kept every record, in order: the i-th group is the i-th record.
    let lines = files::record_lines(group_text);
    for (i, g) in groups.iter().enumerate() {
        for member in &g.members {
            let Some((uid, gid, count)) = counts.get_mut(member.as_str()) else {
                continue;
            };
            if *gid == g.gid {
                continue;
            }
            *count += 1;
            if *count > MAX_GROUPS {
                return Err(LoadError {
                    file: "group",
                    line: files::Line {
                        line: lines.get(i).copied().unwrap_or(u32::MAX),
                        why: "a user in more than 16 groups",
                    },
                    reason: LoadReason::TooManyGroups { uid: *uid },
                });
            }
        }
    }
    Ok(())
}
