//! The service configuration, `etc/services.conf` (design spec §12.3), and the driver
//! configuration, `etc/drivers.conf` (§13.1): one line grammar.
//!
//! ```text
//! # A comment: a line whose first non-blank character is `#`.
//! [kind name]
//! key = value
//! ```
//!
//! Kinds are `service`, `supervisor` and `driver`. A list value is space-separated. Blank
//! lines are ignored, and spaces (and tabs) around words and `=` do not matter.
//!
//! [`parse`] checks the grammar: section headers, names (1–32 bytes of `[a-z0-9-]`), which
//! keys a kind takes, each key at most once per section, and every value's form (paths
//! follow `sumi-proto`'s rules and start with `/`). [`Config::check`] then applies
//! services.conf's rules between nodes and [`Config::check_drivers`] drivers.conf's. Each
//! error carries the 1-based line it is about. Any error stops the whole file (§12.3).
//!
//! The text is untrusted: malformed input is a [`ConfigError`], never a panic, an index out of
//! bounds or an unbounded loop (every loop walks the input once, or a list built from it).
//!
//! `no_std` + `alloc`, no system calls: `init`, `supervisor` and `devd` share it.
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;
use sumi_abi::{JOB_KERNEL_BYTES_MIN, JobLimits, PRIORITY_MAX};
/// A `net_listen` item's protocol: the one a listen grant carries (`sumi_proto::net::Grant`).
pub use sumi_proto::net::Proto;

pub mod boot;
pub mod console;
pub mod session_view;

/// The root supervisor's node name: the `parent` of the top of the tree.
pub const ROOT: &str = "init";
/// The one node that may hold [`Grant::ProcessList`] (spec §5.4).
pub const PROCESS_LIST_HOLDER: &str = "privd";
/// The nodes that may hold [`Grant::CodeAuthority`] (phase 10 stage 3, Task 10): the file
/// services that make snapshots of files with their execute bit, `ramfsd` for `/tmp` and
/// `kurafsd` for the homes.
pub const CODE_AUTHORITY_HOLDERS: &[&str] = &["ramfsd", "kurafsd"];
/// The one node that may hold [`Grant::ClockAuthority`] (phase 12 part A): the service that
/// reads the hardware clock once and sets the kernel's.
pub const CLOCK_AUTHORITY_HOLDER: &str = "clockd";
/// The namespace service's name: `init` starts it itself (§12.5), so no node may take it.
pub const NAMESPACE: &str = "nsd";
/// Where programs come from: a node's `program` lies below it (or, in the second stage, below
/// [`SYS`]).
pub const BOOT: &str = "/boot";
/// The sealed system (phase 10 stage 4, R93): `kurafsd`'s volume `sys`. A second-stage node's
/// `program` may lie below it ([`two_stage`]).
pub const SYS: &str = "/sys";
/// The ordinary first stage of the service configuration (R93).
pub const BOOT_CONFIG: &str = "/boot/etc/services.conf";
/// The alternative first stage for an explicit recovery launch (KuraFS 7B).
/// Only one of this path and [`BOOT_CONFIG`] may exist. See [`boot::load`].
pub const RECOVERY_CONFIG: &str = "/boot/etc/recovery-v1.conf";
/// The second stage of the service configuration (R93): what `init` starts once the first
/// stage serves [`SYS`] ([`two_stage`]).
pub const SYSTEM_CONFIG: &str = "/sys/etc/services.conf";
/// Where drivers publish: a driver's `publish` paths lie below it.
pub const DEV: &str = "/dev";
/// The longest node name, in bytes.
pub const NAME_LEN_MAX: usize = 32;
/// Where the storage node is published (phase 10 stage 3, Task 11): `kurafsd`'s node `storage`,
/// on which `init` opens each `storage = own` service's volume. Only `init`'s view keeps it:
/// [`Config::check`] refuses any node whose view keeps it, `/admin` or `/`.
pub const STORAGE_NODE: &str = "/admin/kurafs-storage";
/// Where a service's own volume appears in its view: this and its node name
/// (`/var/private/NAME`), added by `init` with Derive's `add` (decision C1).
pub const STORAGE_VIEW_PREFIX: &str = "/var/private/";
/// Where `init` binds the power node (shutdown spec §5.4): `shutdown` schedules and cancels a
/// power-off or reboot there. No node publishes at, inside or above it, and no view keeps it
/// but [`POWER_NODE_HOLDER`]'s ([`Config::check`]); `/admin` and `/` are kept by nobody.
pub const POWER_NODE: &str = "/admin/power";
/// The one node whose view may keep [`POWER_NODE`]: `privd` hands it on to the programs it
/// starts as root (`session_view::ROOT_EXTRA`).
pub const POWER_NODE_HOLDER: &str = "privd";
/// Where `accountd` publishes its setup node (KuraFS 6M-3b): the first administrator of a fresh
/// installation is made there, at a local console. No view keeps it, or a path above it
/// (`/admin/accounts`), but [`SETUP_NODE_HOLDER`]'s ([`Config::check`]): the node is the
/// authority (N10), so no remote login service may ever get it.
pub const SETUP_NODE: &str = "/admin/accounts/setup";
/// The one node whose view may keep [`SETUP_NODE`]: `logind`, which asks for the first
/// administrator on the text consoles.
pub const SETUP_NODE_HOLDER: &str = "logind";
/// The one node that may publish [`SETUP_NODE`] (and nothing at, inside or above it):
/// `accountd`, which makes the first administrator.
pub const SETUP_NODE_PUBLISHER: &str = "accountd";
/// Where `dispd` serves the notices `init` sends it (shutdown spec §6.3). Only `init`'s view
/// reaches it: [`Config::check`] refuses any other node's view that keeps it, a path inside
/// it, or one above it.
pub const NOTICE_NODE: &str = "/admin/display/notice";
/// Where `dispd` answers `init`'s startup-key question (KuraFS 6J-3: was Shift held at
/// startup?). Only `init`'s view reaches it, as [`NOTICE_NODE`]: [`Config::check`] refuses
/// any other node's view that keeps it, a path inside it, or one above it.
pub const STARTUP_KEY_NODE: &str = "/admin/display/startup-key";
/// Where the account service publishes (`accountd`, consoles spec §16.2): sessions keep it
/// ([`session_view::KEEP`]), and `init`'s boot decision watches the service that publishes it
/// (KuraFS 6J-5, account storage given up).
pub const ACCOUNTS_NODE: &str = "/svc/accounts";
/// How long a service gets to stop when `init` asks it to, in seconds, when no `stop_wait`
/// says otherwise (shutdown spec §6.4.1).
pub const DEFAULT_STOP_WAIT_S: u32 = 2;
/// The most a `stop_wait` may be, in seconds.
pub const STOP_WAIT_MAX_S: u32 = 120;
/// The node name the storage node is published under (`publish = storage:/admin/kurafs-storage`).
pub const STORAGE_NODE_NAME: &str = "storage";
/// A node with `storage` keeps no path at or inside this one: its add would lie inside a kept
/// path, which Derive refuses (`BAD_PATH`).
const STORAGE_VIEW_TOP: &str = "/var";
/// The raw disk (phase 10 stage 4, R81, R85): only [`DISK_HOLDER`]'s view keeps it, and only
/// this exact path. [`Config::check`] refuses any other keep of it, of a path below it, of
/// `/dev` whole or of `/`, unless the node has `raw_disk = yes` in a configuration without
/// [`DISK_HOLDER`]. Only the rescue storage service may make it optional
/// so that a missing source still produces a storage report.
pub const RAW_DISK: &str = "/dev/blk0";
/// The export disk (KuraFS 6K-1; owner ruling Q8: one export disk, blk1, in rescue only;
/// `sumi_kurafs_serve::export::EXPORT_NODE`): no view keeps it, a path below it, `/dev` whole
/// or `/`, but the rescue stage's [`DISK_HOLDER`]'s, which keeps it exactly and only as an
/// `ns_optional` path ([`rescue_stage`]), and a `raw_disk = yes` node's. The normal
/// [`DISK_HOLDER`] never keeps it.
pub const EXPORT_DISK: &str = "/dev/blk1";

/// The one driver argument (KuraFS 6K-1b, invariant D17): the export disk's medium watch,
/// `sumi_blk::END_ON_CHANGE`, taken only by [`VIRTIO_BLK`] ([`Config::check_drivers`]).
pub const END_ON_CHANGE: &str = "end-on-change";
/// The block driver's program, the only one that takes [`END_ON_CHANGE`].
pub const VIRTIO_BLK: &str = "/boot/bin/virtio-blk";
/// The one node whose view keeps [`RAW_DISK`]: the Kura file service.
pub const DISK_HOLDER: &str = "kurafsd";
/// The network device (phase 11 networking spec §5.1, invariant NET1): only [`NET_HOLDER`]'s
/// view keeps it, and only as itself; no other view keeps it, a path below it, `/dev` whole or
/// `/`, unless the node has `raw_net = yes` in a configuration without [`NET_HOLDER`].
pub const RAW_NET: &str = "/dev/net0";
/// The one node whose view keeps [`RAW_NET`]: the network service.
pub const NET_HOLDER: &str = "netd";
/// `netd`'s administration node (phase 11 networking spec §5.4, invariant NET4): it mints
/// listen and configure grants for any app, takes `Configure` and lists every socket, so it is
/// standing authority. No view keeps it, or a path inside it, but [`NET_ADMIN_HOLDER`]'s, which
/// keeps it exactly ([`Config::check`]); `/admin` and `/` are kept by nobody. `init`'s view
/// holds it implicitly: `init` asks it for its `net_listen` children's grants.
pub const NET_ADMIN_NODE: &str = "/admin/net";
/// The one node whose view may keep [`NET_ADMIN_NODE`]: `privd`, which asks there for people's
/// grants (`net.listen`, `net.configure`) and for the list of every app's sockets
/// (`net.sockets`).
pub const NET_ADMIN_HOLDER: &str = "privd";
/// The most ports one service's `net_listen` lists: each is a grant `netd` counts for the
/// service's app (at most 16 per app), passed as a start handle of its own (`net_listen`,
/// `net_listen:1`, ... `net_listen:7`).
pub const NET_LISTEN_MAX: usize = 8;
/// The hardware clock, which `devd` binds when the machine has one. [`CLOCK_AUTHORITY_HOLDER`]
/// may take it as `ns_optional` outside the rescue stage.
pub const CLOCK_DEVICE: &str = "/dev/rtc0";
/// The most paths a `Derive` keeps (§11.4), so the most a node's view may keep.
pub const KEEP_MAX: usize = 64;
/// The most words a service's `args` holds (consoles spec §11.2: its supervisor passes them
/// after the program's own name).
pub const ARGS_MAX: usize = 32;
/// The longest word of `args`, in bytes.
pub const ARG_LEN_MAX: usize = 255;

/// `max_restarts` when not given.
pub const DEFAULT_MAX_RESTARTS: u32 = 5;
/// The largest `max_restarts`: a supervisor keeps one restart time per allowed restart, so a
/// config must not be able to make that list grow without bound.
pub const MAX_RESTARTS_MAX: u32 = 1000;
/// `window_s` when not given.
pub const DEFAULT_WINDOW_S: u32 = 60;
/// `backoff_min_ms` when not given.
pub const DEFAULT_BACKOFF_MIN_MS: u32 = 100;
/// `backoff_max_ms` when not given.
pub const DEFAULT_BACKOFF_MAX_MS: u32 = 5000;

/// The share of its supervisor's cap in force (percent) a child's job gets for `frames` or
/// `kernel_bytes` when its `limits` give none (hardening spec §4.5).
pub const DEFAULT_CHILD_SHARE: u8 = 50;
/// The reserve of a supervisor's own leaf job, and of a `grants = job` node's (hardening spec
/// §4.5): its process runs there, so children that fill the node's cap cannot starve it.
pub const SELF_RESERVE_FRAMES: u64 = 512;
pub const SELF_RESERVE_KERNEL_BYTES: u64 = 1 << 20;
/// `init`'s reserve (hardening spec §4.3): it runs in the root job itself, so the `system` job
/// is capped at what the root has left less this. Measured: about 520 frames and under 1 MiB
/// of kernel bytes, so about 4× margin.
pub const INIT_RESERVE_FRAMES: u64 = 2048;
pub const INIT_RESERVE_KERNEL_BYTES: u64 = 4 << 20;

/// An error in a configuration: the 1-based line it is about and why. Displayed as
/// `<line>: <reason>`, so `init` logs `services.conf:{error}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigError {
    pub line: u32,
    pub reason: String,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.line, self.reason)
    }
}

fn error<T>(line: u32, reason: String) -> Result<T, ConfigError> {
    Err(ConfigError { line, reason })
}

/// What a node is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    /// A program the supervisor starts (services.conf).
    #[default]
    Service,
    /// A `supervisor` supervising the nodes whose `parent` it is (services.conf).
    Supervisor,
    /// A driver `devd` starts for a matching device (drivers.conf).
    Driver,
}

impl Kind {
    fn word(self) -> &'static str {
        match self {
            Kind::Service => "service",
            Kind::Supervisor => "supervisor",
            Kind::Driver => "driver",
        }
    }
}

/// When an ended child is started again (§12.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Restart {
    /// After any end.
    Always,
    /// After it was killed or exited with a nonzero code. The default for services and
    /// supervisors.
    #[default]
    OnCrash,
    /// Never.
    Never,
}

/// A handle a node is given beyond the usual ones (§12.2 step 5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grant {
    /// A handle to its own job, to spawn into.
    Job,
    /// With [`Grant::Job`] only: that handle also holds `APP`, so the node may start apps of
    /// its own (hardening spec §4.6). Without it the handle has `JOB_RIGHTS` and every job the
    /// node makes stays in its app.
    App,
    /// The hardware authority (`init`'s direct children only).
    HardwareAuthority,
    /// The identity authority (`init`'s direct children only).
    IdentityAuthority,
    /// The log source, from which log readers of the system log are made (`init`'s direct
    /// children only).
    LogSource,
    /// The framebuffer, through which the display manager claims the screen (`init`'s direct
    /// children only).
    Framebuffer,
    /// Its private files (plan 7d Task 2): a read-only memory object per file of
    /// `private/<node>/` in the ramdisk, which `init` never serves under `/boot`, named
    /// `private:<file>` in its bootstrap (`init`'s direct children only).
    Private,
    /// The code authority (phase 7.8): a handle with `CODE`, with which its holder freezes a
    /// memory object into code (`vmo_freeze`: nobody writes it again, and the new handle
    /// maps executable), named `code_authority` in its bootstrap, with
    /// `CODE_AUTHORITY_RIGHTS`. It decides who may make code of bytes someone wrote, so it
    /// goes to the file services that make snapshots, [`CODE_AUTHORITY_HOLDERS`], and to
    /// nothing else (a node of any other name is refused; `init`'s direct children only).
    CodeAuthority,
    /// The process list (phase 7.6, spec §5.4): a `READ`-only duplicate of the root job
    /// (`PROCESS_LIST_RIGHTS`: list and describe, transfer; never `MANAGE`, `SPAWN` or
    /// `DUPLICATE`), named `process_list` in its bootstrap, with which its holder sees every
    /// process on the system. It goes to `privd` alone, which answers `processes.list` with a
    /// snapshot after the admin box and never hands the handle on (a node of any other name
    /// is refused; `init`'s direct children only).
    ProcessList,
    /// The clock authority (phase 12 part A): a handle with `SET_CLOCK`, with which its holder
    /// sets the wall clock that every program reads (`wall_clock_set`), named
    /// `clock_authority` in its bootstrap, with `CLOCK_AUTHORITY_RIGHTS`. It goes to
    /// [`CLOCK_AUTHORITY_HOLDER`] alone, so that one small program holds the right (a node of
    /// any other name is refused; `init`'s direct children only).
    ClockAuthority,
}

impl Grant {
    fn word(self) -> &'static str {
        match self {
            Grant::Job => "job",
            Grant::App => "app",
            Grant::HardwareAuthority => "hardware_authority",
            Grant::IdentityAuthority => "identity_authority",
            Grant::LogSource => "log_source",
            Grant::Framebuffer => "framebuffer",
            Grant::Private => "private",
            Grant::CodeAuthority => "code_authority",
            Grant::ProcessList => "process_list",
            Grant::ClockAuthority => "clock_authority",
        }
    }
}

/// A service's own storage (phase 10 stage 3, Task 11; KuraFS spec §10.1): `storage = own`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Storage {
    /// A Kura volume of its own, `service/NAME` in `kurafsd`'s pool, which `init` adds to its
    /// view at `/var/private/NAME` and hands over as the start handle `storage`.
    Own,
    /// As `Own`, with a persistent volume limit in bytes.
    OwnLimited(u64),
}

/// The devices a driver is for (§13.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Match {
    /// `pci:vvvv:dddd`: a PCI function with this vendor and device id (4 hex digits each).
    Pci { vendor: u16, device: u16 },
    /// `pci:vvvv:dddd@bb:ss.f` additionally fixes the bus, slot and function.
    PciAt { vendor: u16, device: u16, bdf: u16 },
    /// `isa:name`: a fixed ISA device the device manager knows by name.
    Isa(String),
}

impl Match {
    pub fn accepts_pci(&self, vid: u16, did: u16, requester: u16) -> bool {
        match *self {
            Self::Pci { vendor, device } => (vendor, device) == (vid, did),
            Self::PciAt {
                vendor,
                device,
                bdf,
            } => (vendor, device, bdf) == (vid, did, requester),
            Self::Isa(_) => false,
        }
    }
}

/// A frames or kernel-bytes amount in `limits`: exact (`frames:8192`), or a share of the same
/// kind's cap in force at the parent when the job is made (`frames:75%`, hardening spec §4.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Amount {
    Exact(u64),
    /// 1 to 100 percent.
    Percent(u8),
}

impl Amount {
    /// The amount against `in_force`, the same kind's cap in force at the parent: a share is
    /// `floor(in_force × p / 100)`, computed in `u128` so it never overflows.
    pub fn of(self, in_force: u64) -> u64 {
        match self {
            Amount::Exact(n) => n,
            Amount::Percent(p) => share(in_force, p),
        }
    }
}

/// `floor(in_force × percent / 100)`; at most `in_force` for a percent of at most 100.
fn share(in_force: u64, percent: u8) -> u64 {
    let n = u128::from(in_force) * u128::from(percent) / 100;
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// A node's job limits (`limits = kernel_bytes:8M frames:75% reserve_frames:512 …`); `None` =
/// not given.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    /// Kernel memory in bytes. The sizes (this and `reserve_kernel_bytes`) are the only items
    /// taking `K` (KiB) or `M` (MiB).
    pub kernel_bytes: Option<Amount>,
    pub frames: Option<Amount>,
    /// What the job reserves at its parent (hardening spec §4.2): a share is of the same
    /// kind's cap in force.
    pub reserve_kernel_bytes: Option<Amount>,
    pub reserve_frames: Option<Amount>,
    pub processes: Option<u64>,
    pub threads: Option<u64>,
    /// At most [`PRIORITY_MAX`].
    pub max_priority: Option<u64>,
}

impl Limits {
    /// The limits for `job_create` below a parent whose caps in force (`job_info`) are
    /// `in_force`. A share resolves against the same kind's cap in force. A missing `frames` or
    /// `kernel_bytes` is `default_share` of the cap in force when given, else `u64::MAX` (no
    /// limit beyond the parent's), as is any other missing cap. A missing reserve is 0.
    pub fn to_job_limits(&self, in_force: &JobLimits, default_share: Option<u8>) -> JobLimits {
        let cap = |amount: Option<Amount>, in_force: u64| match (amount, default_share) {
            (Some(a), _) => a.of(in_force),
            (None, Some(p)) => share(in_force, p),
            (None, None) => u64::MAX,
        };
        let reserve = |amount: Option<Amount>, in_force: u64| amount.map_or(0, |a| a.of(in_force));
        let or_none = |v: Option<u64>| v.unwrap_or(u64::MAX);
        JobLimits {
            kernel_bytes: cap(self.kernel_bytes, in_force.kernel_bytes),
            frames: cap(self.frames, in_force.frames),
            processes: or_none(self.processes),
            threads: or_none(self.threads),
            max_priority: or_none(self.max_priority),
            reserve_kernel_bytes: reserve(self.reserve_kernel_bytes, in_force.kernel_bytes),
            reserve_frames: reserve(self.reserve_frames, in_force.frames),
        }
    }

    /// For a node with `keep_reserve`: the limits of its held job (caps and reserves, as
    /// [`Limits::to_job_limits`]) and of each instance's job below it (the same caps, reserves
    /// 0: the held job keeps the reserve, so no instance's exit gives it back, invariant J9).
    pub fn held_and_instance(
        &self,
        in_force: &JobLimits,
        default_share: Option<u8>,
    ) -> (JobLimits, JobLimits) {
        let held = self.to_job_limits(in_force, default_share);
        let instance = JobLimits {
            reserve_kernel_bytes: 0,
            reserve_frames: 0,
            ..held
        };
        (held, instance)
    }
}

/// The lines of the keys [`Config::check`] and [`Config::check_drivers`] can complain about,
/// so their errors point at the key; 0 = not given (the error names the section's line).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyLines {
    pub parent: u32,
    pub program: u32,
    pub ns: u32,
    pub bind: u32,
    pub publish: u32,
    pub grants: u32,
    pub limits: u32,
    pub keep_reserve: u32,
    pub storage: u32,
    pub stop_wait: u32,
    pub raw_disk: u32,
    pub ns_optional: u32,
    pub identity: u32,
    pub raw_net: u32,
    pub net_listen: u32,
}

/// Who a node's process acts as, when not as its supervisor (`identity`, KuraFS 6J-6b): one
/// fixed identity per value, never an account's, so the configuration names no uid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeIdentity {
    /// `identity = rescue`: the recovery console's own unprivileged identity (owner ruling of
    /// 2026-12-19), uid `sumi_proto::rescue::RESCUE_UID`, gid `RESCUE_GID`, no supplementary
    /// groups. [`rescue_stage`] requires it on [`RESCUE_LOGIN`] and allows it nowhere else.
    Rescue,
}

impl NodeIdentity {
    pub fn word(self) -> &'static str {
        match self {
            NodeIdentity::Rescue => "rescue",
        }
    }

    pub fn uid(self) -> u32 {
        match self {
            NodeIdentity::Rescue => sumi_proto::rescue::RESCUE_UID,
        }
    }

    /// Its primary group.
    pub fn gid(self) -> u32 {
        match self {
            NodeIdentity::Rescue => sumi_proto::rescue::RESCUE_GID,
        }
    }

    /// Its supplementary groups: none.
    pub fn groups(self) -> &'static [u32] {
        match self {
            NodeIdentity::Rescue => &[],
        }
    }
}

/// Start policy for the optional windowd and appd services.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Desktop {
    Off,
    FirstF6,
    Boot,
}

/// One section of a configuration.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Node {
    pub kind: Kind,
    pub name: String,
    /// The line of its `[kind name]` header.
    pub line: u32,
    /// `init` or a supervisor's name (services.conf); a driver has none.
    pub parent: Option<String>,
    /// The ELF to start, a path below `/boot`, or in the second stage below `/sys` ([`two_stage`])
    /// (a supervisor runs `supervisor`, so it has none).
    pub program: Option<String>,
    /// A service's or a supervisor's `args`: the arguments its supervisor passes after the
    /// program's own name (at most [`ARGS_MAX`] words of at most [`ARG_LEN_MAX`] bytes; no
    /// quoting). A supervisor's go to `supervisor` (its test argument `stop_after_ms`).
    pub args: Vec<String>,
    pub desktop: Option<Desktop>,
    pub restart: Restart,
    pub max_restarts: u32,
    pub window_s: u32,
    pub backoff_min_ms: u32,
    pub backoff_max_ms: u32,
    /// The paths its view keeps from its parent's (§12.2 step 2), as written: a supervisor's
    /// implicit `/boot` is not in it ([`Node::view_keeps`] adds it).
    pub ns: Vec<String>,
    /// `ns_optional` (KuraFS 6J-6): the paths of its `ns` its start does not need. The keep
    /// wait still waits for them, but past it (`KEEP_WAIT_NS`) the start goes on without those
    /// still unbound, which its view then lacks; a required path still unbound fails the start
    /// as before. Each is one of `ns`, so every rule on `ns` holds for it; none is `/boot`, a
    /// path in it or one holding it. Services of the rescue stage only ([`rescue_stage`];
    /// [`Config::check`] and [`two_stage`] refuse it), but for two devices a machine may lack:
    /// [`NET_HOLDER`]'s [`RAW_NET`] and [`CLOCK_AUTHORITY_HOLDER`]'s [`CLOCK_DEVICE`]. The
    /// recovery console's `rescued` takes everything but `/boot` this way, so that it appears
    /// when the rescue storage service or `ramfsd` never binds.
    pub ns_optional: Vec<String>,
    /// `identity = rescue` (KuraFS 6J-6b): the identity its supervisor spawns it as, with the
    /// identity authority, instead of the supervisor's own; `None` acts as its supervisor
    /// does. Only `init` holds that authority, and only [`RESCUE_LOGIN`] in the rescue stage
    /// takes the key ([`rescue_stage`]; every other check refuses it), so the programs the
    /// recovery console starts inherit an identity that owns nothing on the pool.
    pub identity: Option<NodeIdentity>,
    /// The bind scope it is given, as `ns_bind`.
    pub bind: Option<String>,
    /// `(node, path)` pairs. A service's `publish = /svc/x` is `("", "/svc/x")`; a driver's
    /// `kbd:/dev/kbd0` is `("kbd", "/dev/kbd0")`. A service may list node pairs beside at most
    /// one bare path (`/svc/devices admin:/admin/devices`).
    pub publish: Vec<(String, String)>,
    pub grants: Vec<Grant>,
    pub limits: Limits,
    /// A service's `keep_reserve = yes`: its supervisor keeps one held job that owns the
    /// reserve in `limits`, and each instance's job runs below it, so a restart never has to
    /// find the reserve again (spec §21 item 8). It needs a reserve in `limits`. The held job
    /// would be closed when a node is removed (nodes are never removed today).
    pub keep_reserve: bool,
    /// A service's `storage = own` (phase 10 stage 3, Task 11): `init`'s direct children only,
    /// with an earlier node publishing `storage:` at [`STORAGE_NODE`], and no keep at or inside
    /// `/var` (see [`Config::check`]).
    pub storage: Option<Storage>,
    /// `raw_disk = yes` (phase 10 stage 4, R85): its view may keep [`RAW_DISK`], `/dev` whole
    /// or paths below the disk. Only in a configuration without [`DISK_HOLDER`] (the services
    /// boot's tests), and never on [`DISK_HOLDER`] itself. A child's view is derived from its
    /// supervisor's, so a supervisor above such a node needs it too.
    pub raw_disk: bool,
    /// `raw_net = yes` (phase 11, NET1): its view may keep [`RAW_NET`], `/dev` whole or paths
    /// below the device, as `raw_disk` does for the disk. Only in a configuration without
    /// [`NET_HOLDER`] (the services boot's tests), and never on [`NET_HOLDER`] itself.
    pub raw_net: bool,
    /// A service's `net_listen = tcp:N udp:M …` (phase 11 networking spec §5.4, NET4): the
    /// protocols and ports it may listen on outside loopback, in the order written, at most
    /// [`NET_LISTEN_MAX`], none twice. `init`'s direct children only, with [`NET_HOLDER`], an
    /// earlier direct child of `init`, publishing [`NET_ADMIN_NODE`], never in the rescue
    /// stage (see [`Config::check`]): `init` asks `netd` for one listen grant per item for the
    /// child's app before it spawns it, and passes them as the start handles `net_listen`,
    /// `net_listen:1`, ... in that order (`sumi_supervise::net_listen`).
    pub net_listen: Vec<(Proto, u16)>,
    /// How long its supervisor waits for it to stop when asked, in seconds (`stop_wait`,
    /// 1..=[`STOP_WAIT_MAX_S`]): [`DEFAULT_STOP_WAIT_S`] for a service or a driver; for a
    /// supervisor that does not say, one more than the sum of its children's, worked out by
    /// [`parse`] (children first, so a nested supervisor counts its own), and a written one
    /// below that is refused by [`Config::check`].
    pub stop_wait_s: u32,
    /// A driver's `match`.
    pub matches: Option<Match>,
    pub key_lines: KeyLines,
}

impl Node {
    /// The paths to keep when deriving its view (`Derive`'s `keep` list): its `ns`, and for a
    /// supervisor `/boot` too (§12.2 step 6), but only when no `ns` path already covers it
    /// (ruling F34: a supervisor that lists `/boot`, or `/`, must not get `/boot` a second
    /// time, which `Derive` would refuse as nested keep paths).
    pub fn view_keeps(&self) -> Vec<&str> {
        let mut keeps: Vec<&str> = self.ns.iter().map(String::as_str).collect();
        if self.kind == Kind::Supervisor && !self.ns.iter().any(|p| inside(BOOT, p)) {
            keeps.push(BOOT);
        }
        keeps
    }

    /// Whether its process runs in a reserved leaf job of its own below its job (hardening
    /// spec §4.5): a supervisor's, and a `grants = job` node's (it makes jobs below its own,
    /// which could fill its cap). Its `job` handle still names its job.
    pub fn runs_in_leaf(&self) -> bool {
        self.kind == Kind::Supervisor || self.grants.contains(&Grant::Job)
    }

    /// The line of a key, or the section's when the key was not given.
    fn at(&self, key_line: u32) -> u32 {
        if key_line == 0 { self.line } else { key_line }
    }
}

/// A parsed configuration: its sections in file order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config {
    pub nodes: Vec<Node>,
}

/// Is `path` at or below `scope`? Both are checked absolute paths.
fn inside(path: &str, scope: &str) -> bool {
    scope == "/" || path == scope || path.strip_prefix(scope).is_some_and(|r| r.starts_with('/'))
}

/// Is `path` strictly below `scope`?
fn below(path: &str, scope: &str) -> bool {
    path != scope && inside(path, scope)
}

/// A node name: 1–32 bytes of `[a-z0-9-]`.
fn valid_name(name: &str) -> bool {
    (1..=NAME_LEN_MAX).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// The keys of the grammar.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Key {
    Parent,
    Program,
    Restart,
    MaxRestarts,
    WindowS,
    BackoffMinMs,
    BackoffMaxMs,
    Ns,
    Bind,
    Publish,
    Grants,
    Limits,
    Match,
    Args,
    Desktop,
    KeepReserve,
    Storage,
    StopWait,
    RawDisk,
    NsOptional,
    Identity,
    RawNet,
    NetListen,
}

impl Key {
    const ALL: [(&'static str, Key); 23] = [
        ("parent", Key::Parent),
        ("program", Key::Program),
        ("restart", Key::Restart),
        ("max_restarts", Key::MaxRestarts),
        ("window_s", Key::WindowS),
        ("backoff_min_ms", Key::BackoffMinMs),
        ("backoff_max_ms", Key::BackoffMaxMs),
        ("ns", Key::Ns),
        ("bind", Key::Bind),
        ("publish", Key::Publish),
        ("grants", Key::Grants),
        ("limits", Key::Limits),
        ("match", Key::Match),
        ("args", Key::Args),
        ("desktop", Key::Desktop),
        ("keep_reserve", Key::KeepReserve),
        ("storage", Key::Storage),
        ("raw_disk", Key::RawDisk),
        ("raw_net", Key::RawNet),
        ("net_listen", Key::NetListen),
        ("stop_wait", Key::StopWait),
        ("ns_optional", Key::NsOptional),
        ("identity", Key::Identity),
    ];

    fn from_word(word: &str) -> Option<Key> {
        Key::ALL.iter().find(|(w, _)| *w == word).map(|&(_, k)| k)
    }

    /// Whether a section of `kind` takes this key. A supervisor runs `supervisor`, so it has no
    /// `program` (its `args` go to `supervisor`: the test argument `stop_after_ms`); only
    /// drivers `match`; drivers get an empty namespace and no grants (since KuraFS 6K-1 they
    /// take `args`: the export disk's `virtio-blk` takes `end-on-change`); only services
    /// take `keep_reserve`, `storage` and `net_listen`. A driver takes `parent` in the grammar
    /// only so that `check_drivers` can name the line.
    fn allowed(self, kind: Kind) -> bool {
        match (self, kind) {
            (Key::Match, k) => k == Kind::Driver,
            (
                Key::Desktop
                | Key::KeepReserve
                | Key::Storage
                | Key::NsOptional
                | Key::Identity
                | Key::NetListen,
                k,
            ) => k == Kind::Service,
            (Key::Program, k) => k != Kind::Supervisor,
            (Key::Ns | Key::Bind | Key::Grants, k) => k != Kind::Driver,
            _ => true,
        }
    }
}

/// An absolute path by `sumi-proto`'s rules (§10.3): `/`, or `/` and valid components.
fn path(value: &str) -> Result<String, String> {
    if value.starts_with('/') && sumi_proto::path::check(value, true).is_ok() {
        Ok(value.to_string())
    } else {
        Err(format!("bad path \"{value}\""))
    }
}

/// Exactly one absolute path.
fn one_path(key: &str, value: &str) -> Result<String, String> {
    let mut words = value.split_whitespace();
    match (words.next(), words.next()) {
        (Some(p), None) => path(p),
        _ => Err(format!("{key} takes one path")),
    }
}

/// A decimal number without sign; `None` on anything else or overflow. Bounded by the length.
fn number(digits: &str) -> Option<u64> {
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.bytes().try_fold(0u64, |acc, b| {
        acc.checked_mul(10)?.checked_add(u64::from(b - b'0'))
    })
}

fn number_u32(key: &str, value: &str) -> Result<u32, String> {
    number(value)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| format!("bad value \"{value}\" for {key}"))
}

/// A service's `args`: whitespace-separated words, no quoting, at most [`ARGS_MAX`] of at
/// most [`ARG_LEN_MAX`] bytes. Stops at the first word past the limit.
fn args(value: &str) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    for word in value.split_whitespace() {
        if args.len() == ARGS_MAX {
            return Err(format!("args takes at most {ARGS_MAX} words"));
        }
        if word.len() > ARG_LEN_MAX {
            return Err(format!("an argument takes at most {ARG_LEN_MAX} bytes"));
        }
        args.push(word.to_string());
    }
    Ok(args)
}

fn restart(value: &str) -> Result<Restart, String> {
    match value {
        "always" => Ok(Restart::Always),
        "on-crash" => Ok(Restart::OnCrash),
        "never" => Ok(Restart::Never),
        _ => Err(format!(
            "bad restart \"{value}\" (always, on-crash or never)"
        )),
    }
}

fn grants(value: &str) -> Result<Vec<Grant>, String> {
    let mut grants = Vec::new();
    for word in value.split_whitespace() {
        let grant = [
            Grant::Job,
            Grant::App,
            Grant::HardwareAuthority,
            Grant::IdentityAuthority,
            Grant::LogSource,
            Grant::Framebuffer,
            Grant::Private,
            Grant::CodeAuthority,
            Grant::ProcessList,
            Grant::ClockAuthority,
        ]
        .into_iter()
        .find(|g| g.word() == word)
        .ok_or_else(|| format!("unknown grant \"{word}\""))?;
        if grants.contains(&grant) {
            return Err(format!("duplicate grant {word}"));
        }
        grants.push(grant);
    }
    if grants.contains(&Grant::App) && !grants.contains(&Grant::Job) {
        return Err("grant app needs job".to_string());
    }
    Ok(grants)
}

/// Persistent pool bytes, independent of the service's memory limits.
fn storage_size(text: &str) -> Option<Storage> {
    let mut args = text.split_whitespace();
    if args.next()? != "own" {
        return None;
    }
    let size = args.next()?;
    if args.next().is_some() {
        return None;
    }
    let digits = size.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    if !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let n = digits
        .parse::<u64>()
        .ok()?
        .checked_mul(match size.strip_prefix(digits)? {
            "" => 1,
            "K" | "KiB" => 1024,
            "M" | "MiB" => 1 << 20,
            "G" | "GiB" => 1 << 30,
            _ => return None,
        })?;
    (n >= 8192).then_some(Storage::OwnLimited(n))
}

fn limits(value: &str) -> Result<Limits, String> {
    let mut limits = Limits::default();
    for item in value.split_whitespace() {
        let bad = || format!("bad limits item \"{item}\"");
        let (key, text) = item.split_once(':').ok_or_else(bad)?;
        // Sizes take `K` and `M`; frames and kernel bytes (caps and reserves) take `%`.
        let (sizes, shares) = match key {
            "kernel_bytes" | "reserve_kernel_bytes" => (true, true),
            "frames" | "reserve_frames" => (false, true),
            "processes" | "threads" | "max_priority" => (false, false),
            _ => return Err(bad()),
        };
        let amount = match text.strip_suffix('%') {
            Some(digits) if shares => match number(digits) {
                Some(p @ 1..=100) => Amount::Percent(p as u8),
                _ => return Err(bad()),
            },
            _ => {
                let (digits, unit) = match text.as_bytes().last() {
                    Some(b'K') if sizes => (&text[..text.len() - 1], 1 << 10),
                    Some(b'M') if sizes => (&text[..text.len() - 1], 1 << 20),
                    _ => (text, 1),
                };
                let n = number(digits)
                    .and_then(|n| n.checked_mul(unit))
                    .ok_or_else(bad)?;
                if key == "max_priority" && n > PRIORITY_MAX {
                    return Err(bad());
                }
                Amount::Exact(n)
            }
        };
        let duplicate = || format!("duplicate limits item \"{item}\"");
        let slot = match key {
            "kernel_bytes" => &mut limits.kernel_bytes,
            "frames" => &mut limits.frames,
            "reserve_kernel_bytes" => &mut limits.reserve_kernel_bytes,
            "reserve_frames" => &mut limits.reserve_frames,
            _ => {
                // A count: never a share (refused above), so always exact.
                let Amount::Exact(n) = amount else {
                    return Err(bad());
                };
                let slot = match key {
                    "processes" => &mut limits.processes,
                    "threads" => &mut limits.threads,
                    _ => &mut limits.max_priority,
                };
                if slot.is_some() {
                    return Err(duplicate());
                }
                *slot = Some(n);
                continue;
            }
        };
        if slot.is_some() {
            return Err(duplicate());
        }
        *slot = Some(amount);
    }
    Ok(limits)
}

fn match_(value: &str) -> Result<Match, String> {
    let bad = || format!("bad match \"{value}\" (pci:vvvv:dddd or isa:name)");
    let hex4 = |s: &str| {
        if s.len() == 4 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
            u16::from_str_radix(s, 16).ok()
        } else {
            None
        }
    };
    if let Some(ids) = value.strip_prefix("pci:") {
        let (ids, at) = ids
            .split_once('@')
            .map_or((ids, None), |(ids, at)| (ids, Some(at)));
        let (vendor, device) = ids.split_once(':').ok_or_else(bad)?;
        match (hex4(vendor), hex4(device)) {
            (Some(vendor), Some(device)) => {
                let Some(at) = at else {
                    return Ok(Match::Pci { vendor, device });
                };
                let (bus, rest) = at.split_once(':').ok_or_else(bad)?;
                let (slot, function) = rest.split_once('.').ok_or_else(bad)?;
                let hex = |s: &str, len, max| {
                    (s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit()))
                        .then(|| u16::from_str_radix(s, 16).ok())
                        .flatten()
                        .filter(|&n| n <= max)
                };
                let bdf = (hex(bus, 2, 255).ok_or_else(bad)? << 8)
                    | (hex(slot, 2, 31).ok_or_else(bad)? << 3)
                    | hex(function, 1, 7).ok_or_else(bad)?;
                Ok(Match::PciAt {
                    vendor,
                    device,
                    bdf,
                })
            }
            _ => Err(bad()),
        }
    } else if let Some(name) = value.strip_prefix("isa:") {
        if valid_name(name) {
            Ok(Match::Isa(name.to_string()))
        } else {
            Err(bad())
        }
    } else {
        Err(bad())
    }
}

/// A supervisor's `publish`: one path, as `("", path)`. A driver's: one or more `node:path`
/// pairs, `node` a valid path component. A service's: one or more items, each a `node:path`
/// pair or a bare path (one starting with `/`, as `("", path)`), at most one of them bare
/// (hardening spec §5: `publish = /svc/devices admin:/admin/devices`), in the order written.
fn publish(kind: Kind, value: &str) -> Result<Vec<(String, String)>, String> {
    if kind == Kind::Supervisor {
        return Ok(vec![(String::new(), one_path("publish", value)?)]);
    }
    let mut pairs = Vec::new();
    for item in value.split_whitespace() {
        if kind == Kind::Service && item.starts_with('/') {
            if pairs
                .iter()
                .any(|(node, _): &(String, String)| node.is_empty())
            {
                return Err("publish takes at most one bare path".to_string());
            }
            pairs.push((String::new(), path(item)?));
            continue;
        }
        let bad = || format!("bad publish item \"{item}\" (node:/path)");
        let (node, p) = item.split_once(':').ok_or_else(bad)?;
        if sumi_proto::path::check_name(node).is_err() {
            return Err(bad());
        }
        pairs.push((node.to_string(), path(p).map_err(|_| bad())?));
    }
    if kind == Kind::Service && pairs.is_empty() {
        return Err("publish takes at least one path".to_string());
    }
    Ok(pairs)
}

/// A `net_listen` value: `tcp:N` and `udp:N` items, N a decimal port from 1 to 65535 with no
/// leading zero (`tcp:022` is refused, not read as 22), in order; at most [`NET_LISTEN_MAX`],
/// and no item twice. An empty value never comes here (`missing value`).
fn net_listen(value: &str) -> Result<Vec<(Proto, u16)>, String> {
    let mut items: Vec<(Proto, u16)> = Vec::new();
    for item in value.split_whitespace() {
        let bad = || format!("bad net_listen item \"{item}\" (tcp:PORT or udp:PORT, 1-65535)");
        let (proto, port) = item.split_once(':').ok_or_else(bad)?;
        let proto = match proto {
            "tcp" => Proto::Tcp,
            "udp" => Proto::Udp,
            _ => return Err(bad()),
        };
        if port.is_empty() || port.starts_with('0') || !port.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad());
        }
        let port = port
            .parse::<u16>()
            .ok()
            .filter(|&p| p != 0)
            .ok_or_else(bad)?;
        if items.contains(&(proto, port)) {
            return Err(format!("net_listen lists {item} twice"));
        }
        items.push((proto, port));
    }
    if items.len() > NET_LISTEN_MAX {
        return Err(format!("net_listen lists at most {NET_LISTEN_MAX} ports"));
    }
    Ok(items)
}

/// Sets `key` on `node` from `value`; the reason on a bad value.
fn set(node: &mut Node, key: Key, value: &str, line: u32) -> Result<(), String> {
    let lines = &mut node.key_lines;
    match key {
        Key::Parent => {
            if !valid_name(value) {
                return Err(format!("bad parent name \"{value}\""));
            }
            node.parent = Some(value.to_string());
            lines.parent = line;
        }
        Key::Program => {
            node.program = Some(one_path("program", value)?);
            lines.program = line;
        }
        Key::Restart => node.restart = restart(value)?,
        Key::MaxRestarts => {
            node.max_restarts = number_u32("max_restarts", value)?;
            if node.max_restarts > MAX_RESTARTS_MAX {
                return Err(format!("max_restarts must be at most {MAX_RESTARTS_MAX}"));
            }
        }
        Key::WindowS => {
            node.window_s = number_u32("window_s", value)?;
            if node.window_s == 0 {
                return Err("window_s must be at least 1".to_string());
            }
        }
        Key::BackoffMinMs => node.backoff_min_ms = number_u32("backoff_min_ms", value)?,
        Key::BackoffMaxMs => node.backoff_max_ms = number_u32("backoff_max_ms", value)?,
        Key::Ns => {
            node.ns = value
                .split_whitespace()
                .map(path)
                .collect::<Result<_, _>>()?;
            lines.ns = line;
        }
        Key::NsOptional => {
            node.ns_optional = value
                .split_whitespace()
                .map(path)
                .collect::<Result<_, _>>()?;
            lines.ns_optional = line;
        }
        Key::Bind => {
            node.bind = Some(one_path("bind", value)?);
            lines.bind = line;
        }
        Key::Publish => {
            node.publish = publish(node.kind, value)?;
            lines.publish = line;
        }
        Key::Grants => {
            node.grants = grants(value)?;
            lines.grants = line;
        }
        Key::Limits => {
            node.limits = limits(value)?;
            lines.limits = line;
        }
        Key::Match => node.matches = Some(match_(value)?),
        Key::Desktop => {
            node.desktop = Some(match value {
                "off" => Desktop::Off,
                "first-f6" => Desktop::FirstF6,
                "boot" => Desktop::Boot,
                _ => return Err("desktop must be off, first-f6 or boot".to_string()),
            });
        }
        Key::Args => node.args = args(value)?,
        Key::KeepReserve => {
            node.keep_reserve = match value {
                "yes" => true,
                "no" => false,
                _ => return Err(format!("bad keep_reserve \"{value}\" (yes or no)")),
            };
            lines.keep_reserve = line;
        }
        Key::StopWait => {
            node.stop_wait_s = number(value)
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| (1..=STOP_WAIT_MAX_S).contains(n))
                .ok_or_else(|| {
                    format!("bad stop_wait \"{value}\" (1 to {STOP_WAIT_MAX_S} seconds)")
                })?;
            lines.stop_wait = line;
        }
        Key::Storage => {
            node.storage = match value {
                "own" => Some(Storage::Own),
                x if x.split_whitespace().next() == Some("own") => {
                    Some(storage_size(x).ok_or_else(|| format!("bad storage \"{value}\" (own)"))?)
                }
                _ => return Err(format!("bad storage \"{value}\" (own)")),
            };
            lines.storage = line;
        }
        Key::RawDisk => {
            node.raw_disk = match value {
                "yes" => true,
                "no" => false,
                _ => return Err(format!("bad raw_disk \"{value}\" (yes or no)")),
            };
            lines.raw_disk = line;
        }
        Key::Identity => {
            node.identity = match value {
                "rescue" => Some(NodeIdentity::Rescue),
                _ => return Err(format!("bad identity \"{value}\" (rescue)")),
            };
            lines.identity = line;
        }
        Key::RawNet => {
            node.raw_net = match value {
                "yes" => true,
                "no" => false,
                _ => return Err(format!("bad raw_net \"{value}\" (yes or no)")),
            };
            lines.raw_net = line;
        }
        Key::NetListen => {
            node.net_listen = net_listen(value)?;
            lines.net_listen = line;
        }
    }
    Ok(())
}

/// A new section from its header's inside (between `[` and `]`).
fn section(inner: &str, line: u32) -> Result<Node, ConfigError> {
    let mut words = inner.split_whitespace();
    let (Some(kind), Some(name), None) = (words.next(), words.next(), words.next()) else {
        return error(
            line,
            format!("bad section header \"[{inner}]\" (expected [kind name])"),
        );
    };
    let kind = match kind {
        "service" => Kind::Service,
        "supervisor" => Kind::Supervisor,
        "driver" => Kind::Driver,
        _ => return error(line, format!("unknown kind \"{kind}\"")),
    };
    if !valid_name(name) {
        return error(
            line,
            format!("bad name \"{name}\" (1-32 bytes of a-z, 0-9 and -)"),
        );
    }
    Ok(Node {
        kind,
        name: name.to_string(),
        line,
        restart: if kind == Kind::Driver {
            Restart::Always
        } else {
            Restart::OnCrash
        },
        max_restarts: DEFAULT_MAX_RESTARTS,
        window_s: DEFAULT_WINDOW_S,
        backoff_min_ms: DEFAULT_BACKOFF_MIN_MS,
        backoff_max_ms: DEFAULT_BACKOFF_MAX_MS,
        stop_wait_s: DEFAULT_STOP_WAIT_S,
        ..Node::default()
    })
}

/// Checks a finished section on its own.
fn finish(node: &Node) -> Result<(), ConfigError> {
    if let Some(p) = node.ns_optional.iter().find(|p| !node.ns.contains(p)) {
        return error(
            node.at(node.key_lines.ns_optional),
            format!("ns_optional path \"{p}\" is not one of ns"),
        );
    }
    if node
        .ns_optional
        .iter()
        .any(|p| inside(p, BOOT) || inside(BOOT, p))
    {
        return error(
            node.at(node.key_lines.ns_optional),
            format!("ns_optional holds {BOOT}: a start always needs the boot module"),
        );
    }
    if node.backoff_min_ms > node.backoff_max_ms {
        return error(
            node.line,
            "backoff_min_ms is above backoff_max_ms".to_string(),
        );
    }
    if node.keep_reserve
        && node.limits.reserve_frames.is_none()
        && node.limits.reserve_kernel_bytes.is_none()
    {
        return error(
            node.at(node.key_lines.keep_reserve),
            "keep_reserve needs reserve_frames or reserve_kernel_bytes".to_string(),
        );
    }
    Ok(())
}

/// Parses a configuration (the grammar only; see [`Config::check`] and
/// [`Config::check_drivers`] for the rules between nodes).
pub fn parse(text: &str) -> Result<Config, ConfigError> {
    let mut nodes: Vec<Node> = Vec::new();
    // The keys the current section has set (bit = index in `Key::ALL`).
    let mut seen: u32 = 0;
    for (index, raw) in text.lines().enumerate() {
        let line = u32::try_from(index).map_or(u32::MAX, |i| i.saturating_add(1));
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('[') {
            let Some(inner) = rest.strip_suffix(']') else {
                return error(
                    line,
                    format!("bad section header \"{trimmed}\" (expected [kind name])"),
                );
            };
            if let Some(last) = nodes.last() {
                finish(last)?;
            }
            nodes.push(section(inner, line)?);
            seen = 0;
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            return error(
                line,
                "expected \"key = value\" or \"[kind name]\"".to_string(),
            );
        };
        let (key, value) = (key.trim(), value.trim());
        if key.is_empty() {
            return error(
                line,
                "expected \"key = value\" or \"[kind name]\"".to_string(),
            );
        }
        let Some(node) = nodes.last_mut() else {
            return error(line, format!("key \"{key}\" outside a section"));
        };
        let Some(k) = Key::from_word(key) else {
            return error(line, format!("unknown key \"{key}\""));
        };
        if !k.allowed(node.kind) {
            return error(
                line,
                format!("key \"{key}\" is not allowed in a {}", node.kind.word()),
            );
        }
        let bit = 1u32 << Key::ALL.iter().position(|&(_, x)| x == k).unwrap_or(0);
        if seen & bit != 0 {
            return error(line, format!("duplicate key \"{key}\""));
        }
        seen |= bit;
        if value.is_empty() {
            return error(line, format!("missing value for \"{key}\""));
        }
        if let Err(reason) = set(node, k, value, line) {
            return error(line, reason);
        }
    }
    if let Some(last) = nodes.last() {
        finish(last)?;
    }
    work_out_stop_waits(&mut nodes);
    Ok(Config { nodes })
}

/// The two stages of the service configuration (phase 10 stage 4, R93): `first`, the text of
/// [`BOOT_CONFIG`], and `second`, the text of [`SYSTEM_CONFIG`]. Each is parsed, and the two
/// are checked as one configuration ([`Config::check`] with `/` as `init`'s bind scope, the
/// second stage's nodes after the first's), so every rule between nodes (names, the raw disk,
/// the code authority, storage, publish paths) holds across them; then:
/// - a first-stage node's `program` lies below `/boot` (it starts before `/sys` is served),
///   a second-stage node's below `/boot` or [`SYS`];
/// - a second-stage node's `parent` is `init` or a supervisor of the second stage (a
///   first-stage supervisor read its children before the second stage existed).
///
/// An error's line is in the file of the node it is about. Returns the two stages apart.
pub fn two_stage(first: &str, second: &str) -> Result<(Config, Config), ConfigError> {
    let first = parse(first)?;
    let second = parse(second)?;
    let both = Config {
        nodes: first.nodes.iter().chain(&second.nodes).cloned().collect(),
    };
    both.check_stages("/", first.nodes.len(), true, false)?;
    Ok((first, second))
}

/// The rescue stage of the service configuration (KuraFS 6J-5; recovery contract "Entry and
/// trust"): what `init` starts from the boot module instead of the first stage's storage
/// service when the start goes to rescue. Its programs lie below `/boot` alone: rescue runs
/// with no installed system.
pub const RESCUE_CONFIG: &str = "/boot/etc/rescue.conf";
/// The one argument a rescue-stage [`DISK_HOLDER`] takes: `kurafsd rescue` (6J-4b), which
/// opens the disk without `WRITE` and the pool read-only (invariant K-R2).
pub const RESCUE_ARG: &str = "rescue";
/// Where a rescue-stage [`DISK_HOLDER`] publishes its tree's nodes (recovery contract "Entry
/// and trust": authorized read-only mounts under `/pool`): below it, never at `/sys` and the
/// other paths of the installed system, which rescue does not run.
pub const RESCUE_POOL: &str = "/pool";
/// The nodes a rescue-stage [`DISK_HOLDER`] may publish: the tree's and the storage node
/// (6J-4b; `kurafsd`'s `rescue::rescue_node`, which answers every other one `NOT_FOUND`). No
/// homes node (`admin`) and no control node (`control`).
pub const RESCUE_NODES: [&str; 8] = [
    "sys",
    "bin",
    "usr",
    "applications",
    "home",
    "etc",
    "var",
    STORAGE_NODE_NAME,
];

/// The nodes the rescue stage may add, beyond those that replace a first-stage node (KuraFS
/// 6J-5b; recovery contract "Entry and trust": rescue starts only what the contract lists).
/// Since 6J-6 the one local console's pieces: `ramfsd` for the volatile `/tmp` (owner ruling
/// Q7), the login piece [`RESCUE_LOGIN`] and the console `console1` that hands its session to
/// it. Stage 7B adds a boot-only password verifier with a private
/// bootstrap connection. No installed account service, login service,
/// network service or graphical session runs here.
pub const RESCUE_ADDED: &[&str] = &["ramfsd", RESCUE_LOGIN, "console1", RESCUE_VERIFIER];
/// This binary shares accountd's password policy and exposes no login service.
pub const RESCUE_VERIFIER: &str = "account-check";

/// The recovery console's login piece (KuraFS 6J-6; owner ruling Q2, 2026-12-19): the rescue
/// stage's node that takes a console's session at [`LOGIN_NODE`], as `logind` does on a normal
/// start, shows why the start went to rescue and starts the menu or the recovery shell on it.
/// Physical console access is the authority (recovery contract "Entry and trust"): it asks for
/// no password and holds no identity authority. Since 6J-6b `init` spawns it as the recovery
/// console's own unprivileged identity (`identity = rescue`, [`NodeIdentity::Rescue`]), which
/// every program it starts inherits.
pub const RESCUE_LOGIN: &str = "rescued";
/// The bootstrap handle `init` gives each start of [`RESCUE_LOGIN`] (KuraFS 6J-6): a channel on
/// which `init` writes the cause and access of the rescue (`sumi_proto::rescue::RescueBoot`).
pub const RESCUE_HANDOFF: &str = "rescue";
/// A separate, single-use channel back to init. This is never published in
/// a namespace and must not be passed to any program started by rescued.
pub const RESCUE_CONTROL: &str = "rescue:control";
/// Where a console hands its session over (consoles spec §12.2): `logind`'s node on a normal
/// start, [`RESCUE_LOGIN`]'s in rescue.
pub const LOGIN_NODE: &str = "/admin/login";
/// The directory of the nodes only system services reach; [`RESCUE_LOGIN`]'s view keeps
/// nothing at, in or above it (6J-6b).
const ADMIN: &str = "/admin";

/// The first stage and the rescue stage, checked together ([`rescue_stage`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rescue {
    /// The first stage, as parsed.
    pub first: Config,
    /// The rescue stage, as parsed.
    pub rescue: Config,
}

impl Rescue {
    /// Whether the first stage's node `name` is held back until `init` has decided how the
    /// system starts: the rescue stage replaces it (a node of the same name), so it starts
    /// only on a normal start. The held nodes are the first stage's last direct children of
    /// `init`, so holding them keeps the start order.
    pub fn held(&self, name: &str) -> bool {
        self.rescue.nodes.iter().any(|n| n.name == name)
    }
}

/// The rescue stage (KuraFS 6J-5): `first`, the text of [`BOOT_CONFIG`] or
/// [`RECOVERY_CONFIG`], and `rescue`, the
/// text of [`RESCUE_CONFIG`]. A rescue-stage node whose name a first-stage node has replaces
/// that node; any other is added. Both are parsed, then:
/// - the first stage passes [`Config::check`] alone, holds [`DISK_HOLDER`] as a direct child of
///   `init` and publishes [`STORAGE_NODE`] (the boot decision reads the storage report there);
/// - the rescue stage holds [`DISK_HOLDER`] with exactly `args = rescue` ([`RESCUE_ARG`]),
///   publishing only [`RESCUE_NODES`] and the storage node at [`STORAGE_NODE`]. Inspection
///   is read-only and has no code authority. Under K-R2, only `kurafsd` can retire the mount
///   and open a separate exclusive writer for a confirmed trial decision, rewind or
///   preserving reinstall. Blank installation requires a confirmed, verified empty target
///   with no pool mounted. If the service keeps [`EXPORT_DISK`],
///   that path must be optional. [`RAW_DISK`] is the only other path it may make
///   optional so it can report a missing source (KuraFS 7B).
/// - its tree's nodes are published below [`RESCUE_POOL`];
/// - every rescue-stage node is a service and a direct child of `init` (a supervisor reads its
///   children from `services.conf`, which does not name them), and takes no `storage = own`
///   (rescue opens no service's own volume);
/// - a replaced node is a direct child of `init`, publishes no [`STARTUP_KEY_NODE`] (the
///   decision waits for that answer), and every direct child of `init` after it in the first
///   stage is replaced too, so the held nodes are the first stage's last;
/// - the first stage without the replaced nodes, then the rescue stage, pass [`Config::check`]
///   as one configuration with programs below `/boot` alone;
/// - every rescue-stage node replaces a first-stage node, or is named in [`RESCUE_ADDED`];
/// - no rescue-stage node takes `code_authority` (KuraFS 6J-6, invariant K-R4: in rescue only
///   the boot module's programs run, nothing written to `/tmp` and nothing on the pool), and a
///   node that replaces nothing takes no grant but `job`;
/// - [`LOGIN_NODE`] is published in the rescue stage only by [`RESCUE_LOGIN`], which publishes
///   it and nothing else (6J-6: a console hands its session to the recovery console alone);
///   every keep of [`RESCUE_LOGIN`]'s but `/boot` is in its `ns_optional`, so that the console
///   starts when the rescue storage service or `ramfsd` never binds;
/// - [`RESCUE_LOGIN`] takes `identity = rescue` ([`NodeIdentity::Rescue`]) and no grant but
///   `job`, and no other node takes `identity` (6J-6b, owner ruling of 2026-12-19: `init`
///   spawns the recovery console as its own unprivileged identity, and every program it starts
///   inherits it; it holds no authority to act as anyone else).
///
/// An error's line is the rescue stage's, but for a first-stage node's own rule.
pub fn rescue_stage(first: &str, rescue: &str) -> Result<Rescue, ConfigError> {
    rescue_stage_with(first, rescue, RESCUE_ADDED)
}

/// The rescue stage's rules for one node (KuraFS 6J-6, invariant K-R4), `replaces` whether it
/// replaces a first-stage node: no code authority; an added node takes no grant but `job`;
/// [`LOGIN_NODE`] is [`RESCUE_LOGIN`]'s alone, and it publishes nothing else; its start waits
/// for `/boot` alone; it runs as [`NodeIdentity::Rescue`] with no grant but `job` (6J-6b),
/// and no other node takes `identity`.
fn check_rescue_node(node: &Node, replaces: bool) -> Result<(), ConfigError> {
    // The verifier survives rescans. Only its bootstrap channel may
    // connect it to storage, and a crash must not reset its limiter.
    if node.name == RESCUE_VERIFIER
        && (replaces
            || node.parent.as_deref() != Some(ROOT)
            || node.program.as_deref() != Some("/boot/bin/account-check")
            || node.restart != Restart::Never
            || !node.args.is_empty()
            || node.ns != [BOOT]
            || !node.ns_optional.is_empty()
            || !node.grants.is_empty()
            || node.bind.is_some()
            || node.storage.is_some()
            || !node.publish.is_empty()
            || node.keep_reserve
            || node.raw_disk
            || node.raw_net)
    {
        return error(
            node.line,
            "account-check requires the isolated verification profile".into(),
        );
    }
    let grants = node.at(node.key_lines.grants);
    if node.grants.contains(&Grant::CodeAuthority) {
        return error(
            grants,
            format!(
                "\"{}\" in the rescue stage takes no code_authority: only the boot module's \
                 programs run in rescue",
                node.name
            ),
        );
    }
    if !replaces && let Some(g) = node.grants.iter().find(|&&g| g != Grant::Job) {
        return error(
            grants,
            format!(
                "\"{}\" in the rescue stage takes grant {}: a node the rescue stage adds takes \
                 job alone",
                node.name,
                g.word()
            ),
        );
    }
    let login = node.publish.iter().any(|(_, p)| p == LOGIN_NODE);
    let publish = node.at(node.key_lines.publish);
    if node.name == RESCUE_LOGIN {
        if !login || node.publish.len() != 1 {
            return error(
                publish,
                format!("{RESCUE_LOGIN} publishes {LOGIN_NODE} and nothing else"),
            );
        }
        // The console must appear when storage fails: its start waits for `/boot` alone.
        if let Some(k) = node
            .ns
            .iter()
            .find(|k| k.as_str() != BOOT && !node.ns_optional.contains(k))
        {
            return error(
                node.at(node.key_lines.ns),
                format!(
                    "{RESCUE_LOGIN} needs \"{k}\" in ns_optional: its start waits for {BOOT} \
                     alone, so that the console appears when storage fails"
                ),
            );
        }
        // 6J-6b: nothing below `/admin` in its view, which every program it starts derives
        // from; it reaches its own node only through its publish.
        if let Some(k) = node
            .ns
            .iter()
            .find(|k| inside(k, ADMIN) || inside(ADMIN, k))
        {
            return error(
                node.at(node.key_lines.ns),
                format!(
                    "{RESCUE_LOGIN} keeps \"{k}\": its view holds nothing of {ADMIN}, and it \
                     reaches {LOGIN_NODE} only through its own publish"
                ),
            );
        }
    } else if login {
        return error(
            publish,
            format!("only {RESCUE_LOGIN} publishes {LOGIN_NODE} in the rescue stage"),
        );
    }
    let identity = node.at(node.key_lines.identity);
    if node.name == RESCUE_LOGIN && node.identity != Some(NodeIdentity::Rescue) {
        return error(
            identity,
            format!(
                "{RESCUE_LOGIN} takes identity = rescue: the recovery console runs as its own \
                 unprivileged identity, never as init's"
            ),
        );
    }
    if node.name != RESCUE_LOGIN && node.identity.is_some() {
        return error(
            identity,
            format!(
                "\"{}\" takes identity: in the rescue stage only {RESCUE_LOGIN} does",
                node.name
            ),
        );
    }
    // A node spawned with an identity holds no authority: with one it could act as another.
    if node.identity.is_some()
        && let Some(g) = node.grants.iter().find(|&&g| g != Grant::Job)
    {
        return error(
            grants,
            format!(
                "\"{}\" takes identity and grant {}: a node with an identity takes job alone",
                node.name,
                g.word()
            ),
        );
    }
    Ok(())
}

/// [`rescue_stage`] with `added` as the nodes the rescue stage may add.
fn rescue_stage_with(first: &str, rescue: &str, added: &[&str]) -> Result<Rescue, ConfigError> {
    let first = parse(first)?;
    first.check("/")?;
    let rescue = parse(rescue)?;
    let holder = |c: &Config| c.nodes.iter().find(|n| n.name == DISK_HOLDER).cloned();
    match holder(&first) {
        Some(n) if n.parent.as_deref() == Some(ROOT) && first.publishes(STORAGE_NODE) => {}
        _ => {
            return error(
                1,
                format!(
                    "a rescue stage needs {DISK_HOLDER} in the first stage, a direct child of \
                     {ROOT} publishing {STORAGE_NODE}"
                ),
            );
        }
    }
    let Some(store) = holder(&rescue) else {
        return error(1, format!("the rescue stage has no {DISK_HOLDER}"));
    };
    if store.args != [RESCUE_ARG] {
        return error(
            store.line,
            format!("{DISK_HOLDER} in the rescue stage takes exactly args = {RESCUE_ARG}"),
        );
    }
    if store.grants.contains(&Grant::CodeAuthority) {
        return error(
            store.at(store.key_lines.grants),
            format!(
                "{DISK_HOLDER} in the rescue stage takes no code_authority: nothing on the \
                 read-only pool runs"
            ),
        );
    }
    // Both disk names share a single bounded keep wait. If the pool disk
    // never binds, starting without it lets kurafsd rescue report NoDevice.
    // The usual namespace checks still apply to every optional path. The
    // ordinary writer is checked separately and has no optional disk keeps.
    let keeps_export = store.ns.iter().any(|k| k == EXPORT_DISK);
    if keeps_export && !store.ns_optional.iter().any(|k| k == EXPORT_DISK) {
        return error(
            store.at(store.key_lines.ns),
            format!(
                "{DISK_HOLDER} in the rescue stage keeps {EXPORT_DISK} only as ns_optional: it \
                 starts without an export disk"
            ),
        );
    }
    if let Some(k) = store
        .ns_optional
        .iter()
        .find(|&k| k != RAW_DISK && k != EXPORT_DISK)
    {
        return error(
            store.at(store.key_lines.ns_optional),
            format!(
                "{DISK_HOLDER} in the rescue stage takes \"{k}\" as ns_optional: only \
                 {RAW_DISK} and {EXPORT_DISK} may be missing at its start"
            ),
        );
    }
    if let Some((name, _)) = store
        .publish
        .iter()
        .find(|(name, _)| !RESCUE_NODES.contains(&name.as_str()))
    {
        return error(
            store.at(store.key_lines.publish),
            format!(
                "{DISK_HOLDER} in the rescue stage publishes \"{name}\": only its tree's nodes and {STORAGE_NODE_NAME}"
            ),
        );
    }
    if let Some((name, path)) = store
        .publish
        .iter()
        .find(|(name, path)| name != STORAGE_NODE_NAME && !below(path, RESCUE_POOL))
    {
        return error(
            store.at(store.key_lines.publish),
            format!(
                "{DISK_HOLDER} in the rescue stage publishes \"{name}\" at {path}: the \
                 read-only pool goes below {RESCUE_POOL}, never where the installed system \
                 stands"
            ),
        );
    }
    if !rescue.publishes(STORAGE_NODE) {
        return error(
            store.at(store.key_lines.publish),
            format!(
                "{DISK_HOLDER} in the rescue stage must publish {STORAGE_NODE_NAME}:{STORAGE_NODE}"
            ),
        );
    }
    let direct: Vec<&Node> = first.children_of(ROOT).collect();
    for node in &rescue.nodes {
        check_rescue_node(node, first.nodes.iter().any(|f| f.name == node.name))?;
        if node.kind == Kind::Supervisor {
            return error(
                node.line,
                "the rescue stage starts services only: a supervisor would read its children \
                 from a file that does not name them"
                    .to_string(),
            );
        }
        if node.storage.is_some() {
            return error(
                node.at(node.key_lines.storage),
                "the rescue stage opens no service's own storage".to_string(),
            );
        }
        let Some(at) = first.nodes.iter().position(|n| n.name == node.name) else {
            continue;
        };
        let replaced = &first.nodes[at];
        if replaced.parent.as_deref() != Some(ROOT) || node.parent.as_deref() != Some(ROOT) {
            return error(
                node.line,
                format!(
                    "\"{}\" replaces a first-stage node: both must be direct children of {ROOT}",
                    node.name
                ),
            );
        }
        if replaced.publish.iter().any(|(_, p)| p == STARTUP_KEY_NODE) {
            return error(
                node.line,
                format!(
                    "\"{}\" publishes {STARTUP_KEY_NODE}, which the boot decision waits for: \
                     it cannot be replaced",
                    node.name
                ),
            );
        }
        let from = direct.iter().position(|n| n.name == node.name).unwrap_or(0);
        if let Some(kept) = direct[from..]
            .iter()
            .find(|n| !rescue.nodes.iter().any(|r| r.name == n.name))
        {
            return error(
                node.line,
                format!(
                    "first-stage node \"{}\" comes after \"{}\", which the rescue stage \
                     replaces: the replaced nodes must be the first stage's last",
                    kept.name, node.name
                ),
            );
        }
    }
    let kept: Vec<Node> = first
        .nodes
        .iter()
        .filter(|n| !rescue.nodes.iter().any(|r| r.name == n.name))
        .cloned()
        .collect();
    let kept_len = kept.len();
    let both = Config {
        nodes: kept
            .into_iter()
            .chain(rescue.nodes.iter().cloned())
            .collect(),
    };
    both.check_stages("/", kept_len, false, true)?;
    if let Some(node) = rescue.nodes.iter().find(|n| {
        !first.nodes.iter().any(|f| f.name == n.name) && !added.contains(&n.name.as_str())
    }) {
        return error(
            node.line,
            format!(
                "\"{}\" replaces no first-stage node: the rescue stage starts only what the \
                 recovery contract lists (RESCUE_ADDED: {})",
                node.name,
                if added.is_empty() {
                    "none yet".to_string()
                } else {
                    added.join(", ")
                }
            ),
        );
    }
    Ok(Rescue { first, rescue })
}

/// Fills in the `stop_wait` of each supervisor that does not write one: one more than the sum
/// of its children's. A child comes after its parent in a checked file, so going backwards
/// finishes the children first and a nested supervisor counts its own worked-out value.
fn work_out_stop_waits(nodes: &mut [Node]) {
    for at in (0..nodes.len()).rev() {
        if nodes[at].kind != Kind::Supervisor || nodes[at].key_lines.stop_wait != 0 {
            continue;
        }
        let name = nodes[at].name.clone();
        nodes[at].stop_wait_s = children_stop_wait(nodes, &name);
    }
}

/// One more than the sum of the `stop_wait`s of the nodes whose parent is `name`.
fn children_stop_wait(nodes: &[Node], name: &str) -> u32 {
    nodes
        .iter()
        .filter(|n| n.parent.as_deref() == Some(name))
        .fold(1u32, |sum, n| sum.saturating_add(n.stop_wait_s))
}

/// Where a node's parent stands, for [`Config::check`].
enum Parent<'a> {
    /// `init`: the whole system view, and the root bind scope.
    Root,
    Supervisor(&'a Node),
}

impl Config {
    /// services.conf's rules (§12.3), with `root_scope` as `init`'s bind scope (`/`):
    /// - only kinds `service` and `supervisor`; names unique, and neither `nsd` (`init` starts
    ///   it itself) nor `init`;
    /// - `parent` is `init` or a supervisor defined earlier;
    /// - a service has a `program`, and every `program` lies below `/boot`;
    /// - `grants` other than `job` and `app` only for `init`'s direct children (`app` needs
    ///   `job` in the same list, checked as it is parsed); `process_list` only for
    ///   [`PROCESS_LIST_HOLDER`], `code_authority` only for [`CODE_AUTHORITY_HOLDERS`],
    ///   `clock_authority` only for [`CLOCK_AUTHORITY_HOLDER`];
    /// - `ns_optional` only for [`NET_HOLDER`]'s [`RAW_NET`] and [`CLOCK_AUTHORITY_HOLDER`]'s
    ///   [`CLOCK_DEVICE`]: every other start waits for what its view names;
    /// - no reserve above the same node's cap of its kind (when both are exact, or both
    ///   shares), and no exact kernel-bytes cap below [`JOB_KERNEL_BYTES_MIN`];
    /// - a node's view keeps ([`Node::view_keeps`]) at most 64 paths, none inside another
    ///   (`Derive` refuses nested keeps), each inside its parent's view (`init`'s is the whole
    ///   system view);
    /// - no keep strictly below `/boot` or below a path the config publishes: those are mounts,
    ///   and `Derive` cannot keep what another server holds (`NOT_FOUND` at start);
    /// - `bind` at or below, and each `publish` path below, the parent's bind scope;
    /// - no `publish` path equal to, inside or above another node's (two services would fight
    ///   over one mount, or one would bind inside the other's);
    /// - no view keeps [`STORAGE_NODE`], `/admin` or `/` (only `init`'s view reaches the storage
    ///   node: phase 10 stage 3, decision C2);
    /// - `storage` only for `init`'s direct children, with an earlier node publishing the node
    ///   `storage` at [`STORAGE_NODE`], and with no keep at or inside `/var` (the add at
    ///   [`STORAGE_VIEW_PREFIX`]`NAME` would lie inside it);
    /// - no view keeps [`RAW_DISK`], a path below it, `/dev` whole or `/`, but
    ///   [`DISK_HOLDER`]'s, which keeps [`RAW_DISK`] exactly, and a `raw_disk = yes` node's;
    ///   `raw_disk` only in a configuration without [`DISK_HOLDER`], and never on it (R85);
    ///   the same for [`EXPORT_DISK`], which only the rescue stage's [`DISK_HOLDER`] keeps
    ///   (KuraFS 6K-1).
    /// - the same for [`RAW_NET`], [`NET_HOLDER`] and `raw_net` (NET1), checked after the disk;
    /// - no view keeps [`NET_ADMIN_NODE`] or a path inside it but [`NET_ADMIN_HOLDER`]'s, which
    ///   keeps it exactly (NET4); `net_listen` only for `init`'s direct children, with
    ///   [`NET_HOLDER`], an earlier direct child of `init`, publishing [`NET_ADMIN_NODE`], and
    ///   never in the rescue stage;
    /// - no node publishes at, inside or above [`POWER_NODE`] (`init` binds it), and no view
    ///   keeps it, a path inside it or one above it (`/admin`, `/`) but [`POWER_NODE_HOLDER`]'s,
    ///   which may keep it and what lies inside it, and none keeps [`NOTICE_NODE`] or
    ///   [`STARTUP_KEY_NODE`], or a path inside or above either (only `init`'s view reaches
    ///   them);
    /// - no node's bind scope lies at, inside or above [`POWER_NODE`] or [`SETUP_NODE`];
    /// - only [`SETUP_NODE_PUBLISHER`] publishes [`SETUP_NODE`], and no node publishes inside
    ///   or above it; only [`SETUP_NODE_HOLDER`]'s view keeps it, exactly, and only when a node
    ///   of the configuration publishes it (KuraFS 6M-3b);
    /// - each `stop_wait` is 1..=[`STOP_WAIT_MAX_S`], and a supervisor's is at least one more
    ///   than the sum of its children's.
    pub fn check(&self, root_scope: &str) -> Result<(), ConfigError> {
        self.check_stages(root_scope, self.nodes.len(), false, false)
    }

    /// [`Config::check`] of two stages in one list (R93, [`two_stage`]): the nodes from
    /// `second_from` on are the second stage's, whose programs may also lie below [`SYS`] and
    /// whose parents are `init` or a supervisor of their own stage. `second_sys`: whether the
    /// second stage's programs may lie below [`SYS`] ([`two_stage`]: yes; [`rescue_stage`]: no,
    /// rescue runs with no installed system). `second_rescue`: whether the second stage is the
    /// rescue stage ([`rescue_stage`] alone), whose nodes may take `ns_optional` (KuraFS 6J-6:
    /// no other start goes on without what its view names; the two exceptions are
    /// [`NET_HOLDER`]'s [`RAW_NET`], [`net_device_optional`], and [`CLOCK_AUTHORITY_HOLDER`]'s
    /// [`CLOCK_DEVICE`], [`clock_device_optional`]) and `identity` (6J-6b: no other node is
    /// spawned as anyone but its supervisor).
    fn check_stages(
        &self,
        root_scope: &str,
        second_from: usize,
        second_sys: bool,
        second_rescue: bool,
    ) -> Result<(), ConfigError> {
        let disk_holder = self.nodes.iter().any(|n| n.name == DISK_HOLDER);
        let net_holder = self.nodes.iter().any(|n| n.name == NET_HOLDER);
        for (at, node) in self.nodes.iter().enumerate() {
            let earlier = &self.nodes[..at];
            check_name(node, earlier)?;
            let rescue = second_rescue && at >= second_from;
            if !node.ns_optional.is_empty()
                && !rescue
                && !net_device_optional(node)
                && !clock_device_optional(node)
            {
                return error(
                    node.at(node.key_lines.ns_optional),
                    format!(
                        "ns_optional is for the rescue stage alone (and {NET_HOLDER}'s \
                         {RAW_NET} and {CLOCK_AUTHORITY_HOLDER}'s {CLOCK_DEVICE}): every other \
                         start waits for what its view names"
                    ),
                );
            }
            if node.identity.is_some() && !rescue {
                return error(
                    node.at(node.key_lines.identity),
                    "identity is for the rescue stage alone: every other node acts as its \
                     supervisor"
                        .to_string(),
                );
            }
            if node.kind == Kind::Driver {
                return error(node.line, "a driver belongs in drivers.conf".to_string());
            }
            let parent_line = node.at(node.key_lines.parent);
            let parent = match node.parent.as_deref() {
                None => return error(node.line, "missing parent".to_string()),
                Some(ROOT) => Parent::Root,
                Some(name) if name == node.name => {
                    return error(parent_line, "a node cannot be its own parent".to_string());
                }
                Some(name) => match earlier.iter().find(|n| n.name == name) {
                    Some(p) if p.kind == Kind::Supervisor => Parent::Supervisor(p),
                    Some(_) => {
                        return error(
                            parent_line,
                            format!("parent \"{name}\" is not a supervisor"),
                        );
                    }
                    None if self.nodes[at + 1..].iter().any(|n| n.name == name) => {
                        return error(parent_line, format!("parent \"{name}\" is defined later"));
                    }
                    None => return error(parent_line, format!("unknown parent \"{name}\"")),
                },
            };
            let second = at >= second_from;
            if second
                && let Parent::Supervisor(p) = parent
                && !self.nodes[second_from..at].iter().any(|n| n.name == p.name)
            {
                return error(
                    parent_line,
                    format!(
                        "parent \"{}\" is a supervisor of the first stage, which has read its \
                         children before the second stage is read",
                        p.name
                    ),
                );
            }
            if node.kind == Kind::Service && node.program.is_none() {
                return error(node.line, "missing program".to_string());
            }
            if node.desktop.is_some()
                && (node.name != "windowd"
                    || node.program.as_deref() != Some("/boot/bin/windowd")
                    || node.parent.as_deref() != Some(ROOT)
                    || !earlier.iter().any(|d| {
                        d.name == "dispd"
                            && d.parent.as_deref() == Some(ROOT)
                            && d.program.as_deref() == Some("/boot/bin/dispd")
                    }))
            {
                return error(
                    node.line,
                    "desktop requires init's windowd after dispd".to_string(),
                );
            }
            check_program(node, second && second_sys)?;
            check_reserves(node)?;
            // The process list sees every process on the system: `privd` alone, which shows
            // it only as a snapshot after the admin box (spec §5.4).
            if node.grants.contains(&Grant::ProcessList) && node.name != PROCESS_LIST_HOLDER {
                return error(
                    node.at(node.key_lines.grants),
                    format!(
                        "grant {} is only for {PROCESS_LIST_HOLDER}",
                        Grant::ProcessList.word()
                    ),
                );
            }
            // The code authority makes code of bytes someone wrote: only the file services
            // that snapshot files with their execute bit (phase 10 stage 3, Task 10).
            if node.grants.contains(&Grant::CodeAuthority)
                && !CODE_AUTHORITY_HOLDERS.contains(&node.name.as_str())
            {
                return error(
                    node.at(node.key_lines.grants),
                    format!(
                        "grant {} is only for {}",
                        Grant::CodeAuthority.word(),
                        CODE_AUTHORITY_HOLDERS.join(" and ")
                    ),
                );
            }
            // The clock authority sets the time every program reads: one small service alone
            // (phase 12 part A).
            if node.grants.contains(&Grant::ClockAuthority) && node.name != CLOCK_AUTHORITY_HOLDER {
                return error(
                    node.at(node.key_lines.grants),
                    format!(
                        "grant {} is only for {CLOCK_AUTHORITY_HOLDER}",
                        Grant::ClockAuthority.word()
                    ),
                );
            }
            if let Parent::Supervisor(_) = parent
                && let Some(g) = node
                    .grants
                    .iter()
                    .find(|&&g| g != Grant::Job && g != Grant::App)
            {
                return error(
                    node.at(node.key_lines.grants),
                    format!("grant {} is only for {ROOT}'s direct children", g.word()),
                );
            }
            check_keeps(node, &parent, &self.nodes)?;
            check_raw_disk(node, disk_holder, rescue)?;
            check_raw_net(node, net_holder)?;
            check_storage(node, &parent, earlier)?;
            check_net_listen(node, &parent, earlier, rescue)?;
            let (scope_owner, scope) = match parent {
                Parent::Root => (ROOT, Some(root_scope)),
                Parent::Supervisor(p) => (p.name.as_str(), p.bind.as_deref()),
            };
            if let Some(bind) = &node.bind
                && !scope.is_some_and(|s| inside(bind, s))
            {
                return error(
                    node.at(node.key_lines.bind),
                    format!("bind scope \"{bind}\" is not inside {scope_owner}'s bind scope"),
                );
            }
            for (_, path) in &node.publish {
                if !scope.is_some_and(|s| below(path, s)) {
                    return error(
                        node.at(node.key_lines.publish),
                        format!("publish path \"{path}\" is not below {scope_owner}'s bind scope"),
                    );
                }
            }
            check_publish_overlap(node, earlier)?;
            check_power_publish(node)?;
            check_setup_publish(node)?;
        }
        // Validate parentage across stages before summing child deadlines.
        for node in &self.nodes {
            check_stop_wait(node, &self.nodes)?;
        }
        Ok(())
    }

    /// drivers.conf's rules (§13.1): only kind `driver`, names unique, no `parent`, a `match`
    /// and a `program` (below `/boot`), no reserve above its cap (as in [`Config::check`]), and
    /// every `publish` path below `/dev`, and each `stop_wait` in range. No PCI function is
    /// named twice by address, and no vendor and device id are matched by ids alone beside a
    /// driver that names one of their functions by address, nor by ids alone twice (KuraFS
    /// 6K-1: which disk is which never depends on the order functions are found in). A
    /// driver's `args` are empty or exactly [`END_ON_CHANGE`], and only [`VIRTIO_BLK`] takes it
    /// (6K-1b: a word a driver does not know would stop it at its start, after the boot went
    /// on).
    pub fn check_drivers(&self) -> Result<(), ConfigError> {
        for (at, node) in self.nodes.iter().enumerate() {
            if node.kind != Kind::Driver {
                return error(node.line, "only drivers belong in drivers.conf".to_string());
            }
            check_name(node, &self.nodes[..at])?;
            if node.parent.is_some() {
                return error(
                    node.at(node.key_lines.parent),
                    "a driver has no parent".to_string(),
                );
            }
            if let Some(Match::PciAt { bdf, .. }) = &node.matches
                && self.nodes[..at].iter().any(|other|
                    matches!(&other.matches, Some(Match::PciAt { bdf: used, .. }) if used == bdf))
            {
                return error(node.line, "duplicate PCI function".to_string());
            }
            if node.matches.is_none() {
                return error(node.line, "missing match".to_string());
            }
            // KuraFS 6K-1: a function named by address is never another driver's by order,
            // so the export disk can never be published as the system disk.
            if let Some((plain, (vendor, device))) = self.nodes[..=at].iter().find_map(|n| {
                let ids = |m: &Match| match *m {
                    Match::Pci { vendor, device } => Some((false, (vendor, device))),
                    Match::PciAt { vendor, device, .. } => Some((true, (vendor, device))),
                    Match::Isa(_) => None,
                };
                let (addressed, mine) = ids(node.matches.as_ref()?)?;
                let (other, theirs) = ids(n.matches.as_ref()?)?;
                (n.name != node.name && mine == theirs && addressed != other)
                    .then_some((if addressed { n } else { node }, mine))
            }) {
                return error(
                    node.line,
                    format!(
                        "\"{}\" matches pci:{vendor:04x}:{device:04x} by ids alone beside a \
                         driver that names a function of it by address: name every one by \
                         address",
                        plain.name
                    ),
                );
            }
            // KuraFS 6K-1b: two drivers by the same ids alone would take its functions in the
            // order they are found.
            if let Some(Match::Pci { vendor, device }) = node.matches
                && let Some(other) = self.nodes[..at]
                    .iter()
                    .find(|n| n.matches == Some(Match::Pci { vendor, device }))
            {
                return error(
                    node.line,
                    format!(
                        "\"{}\" and \"{}\" both match pci:{vendor:04x}:{device:04x} by ids \
                         alone: name each function by address",
                        other.name, node.name
                    ),
                );
            }
            if node.program.is_none() {
                return error(node.line, "missing program".to_string());
            }
            check_program(node, false)?;
            if !node.args.is_empty()
                && (node.args != [END_ON_CHANGE] || node.program.as_deref() != Some(VIRTIO_BLK))
            {
                return error(
                    node.line,
                    format!(
                        "\"{}\" has args \"{}\" and program {}: a driver's only args are \
                         \"{END_ON_CHANGE}\", for {VIRTIO_BLK}",
                        node.name,
                        node.args.join(" "),
                        node.program.as_deref().unwrap_or("(none)")
                    ),
                );
            }
            check_reserves(node)?;
            for (_, path) in &node.publish {
                if !below(path, DEV) {
                    return error(
                        node.at(node.key_lines.publish),
                        format!("publish path \"{path}\" is not below {DEV}/"),
                    );
                }
            }
            check_publish_overlap(node, &self.nodes[..at])?;
            check_stop_wait(node, &self.nodes)?;
        }
        Ok(())
    }

    /// Whether a node publishes `path` itself (a bare path or a node pair's path; not a path
    /// below or above one): `init` reads the second stage only if the first publishes [`SYS`].
    pub fn publishes(&self, path: &str) -> bool {
        self.nodes
            .iter()
            .any(|n| n.publish.iter().any(|(_, p)| p == path))
    }

    /// The nodes whose `parent` is `name`, in file order.
    pub fn children_of<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.nodes
            .iter()
            .filter(move |n| n.parent.as_deref() == Some(name))
    }
}

/// A node's name: valid (again: a `Config` need not come from `parse`), not reserved, and not
/// taken by an earlier node.
fn check_name(node: &Node, earlier: &[Node]) -> Result<(), ConfigError> {
    let name = &node.name;
    if !valid_name(name) {
        return error(
            node.line,
            format!("bad name \"{name}\" (1-32 bytes of a-z, 0-9 and -)"),
        );
    }
    if name == NAMESPACE || name == ROOT {
        return error(node.line, format!("the name \"{name}\" is reserved"));
    }
    if earlier.iter().any(|n| n.name == *name) {
        return error(node.line, format!("duplicate name \"{name}\""));
    }
    Ok(())
}

/// A node's `program` lies below `/boot`, or with `sys` (a second-stage node, R93) below
/// `/boot` or [`SYS`].
fn check_program(node: &Node, sys: bool) -> Result<(), ConfigError> {
    match &node.program {
        Some(p) if !below(p, BOOT) && !(sys && below(p, SYS)) => error(
            node.at(node.key_lines.program),
            if sys {
                format!("program \"{p}\" is not under {BOOT}/ or {SYS}/")
            } else {
                format!("program \"{p}\" is not under {BOOT}/")
            },
        ),
        _ => Ok(()),
    }
}

/// No reserve above the node's own cap of its kind where both are known before the job is
/// made: both exact, or both shares (of the same cap in force); and no exact kernel-bytes cap
/// below [`JOB_KERNEL_BYTES_MIN`]. The kernel refuses the job (`Invalid`) otherwise; a config
/// is refused earlier, naming its `limits` line.
fn check_reserves(node: &Node) -> Result<(), ConfigError> {
    let l = &node.limits;
    if let Some(Amount::Exact(cap)) = l.kernel_bytes
        && cap < JOB_KERNEL_BYTES_MIN
    {
        return error(
            node.at(node.key_lines.limits),
            format!(
                "the kernel_bytes cap is below the least a job may have ({}K)",
                JOB_KERNEL_BYTES_MIN >> 10
            ),
        );
    }
    for (reserve, cap, kind) in [
        (l.reserve_frames, l.frames, "frames"),
        (l.reserve_kernel_bytes, l.kernel_bytes, "kernel_bytes"),
    ] {
        let above = match (reserve, cap) {
            (Some(Amount::Exact(r)), Some(Amount::Exact(c))) => r > c,
            (Some(Amount::Percent(r)), Some(Amount::Percent(c))) => r > c,
            _ => false,
        };
        if above {
            return error(
                node.at(node.key_lines.limits),
                format!("reserve_{kind} is above the {kind} cap"),
            );
        }
    }
    Ok(())
}

/// The node's `publish` paths: none equal to, inside or above another of its own or one of an
/// `earlier` node's. The error names the node's `publish` line.
fn check_publish_overlap(node: &Node, earlier: &[Node]) -> Result<(), ConfigError> {
    let line = node.at(node.key_lines.publish);
    for (i, (_, path)) in node.publish.iter().enumerate() {
        let overlaps = |other: &str| inside(path, other) || inside(other, path);
        if let Some((_, other)) = node.publish[..i].iter().find(|(_, p)| overlaps(p)) {
            return error(
                line,
                format!("publish paths \"{other}\" and \"{path}\" overlap"),
            );
        }
        for n in earlier {
            if let Some((_, other)) = n.publish.iter().find(|(_, p)| overlaps(p)) {
                return error(
                    line,
                    format!(
                        "publish path \"{path}\" overlaps \"{other}\", published by {}",
                        n.name
                    ),
                );
            }
        }
    }
    Ok(())
}

/// No node publishes at, inside or above [`POWER_NODE`], and no node's bind scope lies at,
/// inside or above it (KuraFS 6M-3b-2): it is `init`'s alone.
fn check_power_publish(node: &Node) -> Result<(), ConfigError> {
    if let Some(bind) = &node.bind
        && (inside(bind, POWER_NODE) || inside(POWER_NODE, bind))
    {
        return error(
            node.at(node.key_lines.bind),
            format!("bind scope \"{bind}\" overlaps {POWER_NODE}, which {ROOT} binds"),
        );
    }
    for (_, path) in &node.publish {
        if inside(path, POWER_NODE) || inside(POWER_NODE, path) {
            return error(
                node.at(node.key_lines.publish),
                format!("publish path \"{path}\" overlaps {POWER_NODE}, which {ROOT} binds"),
            );
        }
    }
    Ok(())
}

/// Only [`SETUP_NODE_PUBLISHER`] publishes [`SETUP_NODE`], and nobody publishes inside or above
/// it (KuraFS 6M-3b): whoever served it would receive the first administrator's password. No
/// node's bind scope lies at, inside or above it either (6M-3b-2): a supervisor binding there
/// could serve the path itself.
fn check_setup_publish(node: &Node) -> Result<(), ConfigError> {
    if let Some(bind) = &node.bind
        && (inside(bind, SETUP_NODE) || inside(SETUP_NODE, bind))
    {
        return error(
            node.at(node.key_lines.bind),
            format!(
                "bind scope \"{bind}\" overlaps {SETUP_NODE}, which only \
                 {SETUP_NODE_PUBLISHER} publishes"
            ),
        );
    }
    for (_, path) in &node.publish {
        let overlaps = inside(path, SETUP_NODE) || inside(SETUP_NODE, path);
        if overlaps && (node.name != SETUP_NODE_PUBLISHER || path != SETUP_NODE) {
            return error(
                node.at(node.key_lines.publish),
                format!(
                    "publish path \"{path}\" overlaps {SETUP_NODE}, which only \
                     {SETUP_NODE_PUBLISHER} publishes"
                ),
            );
        }
    }
    Ok(())
}

/// A node's `stop_wait` is in range, and a supervisor's covers its children's: at least one
/// more than the sum of theirs (spec §6.4.1). The children's are already worked out or
/// checked, as a child comes after its parent.
fn check_stop_wait(node: &Node, all: &[Node]) -> Result<(), ConfigError> {
    let line = node.at(node.key_lines.stop_wait);
    if !(1..=STOP_WAIT_MAX_S).contains(&node.stop_wait_s) {
        return error(
            line,
            format!(
                "stop_wait {} is outside 1 to {STOP_WAIT_MAX_S} seconds",
                node.stop_wait_s
            ),
        );
    }
    if node.kind == Kind::Supervisor {
        let least = children_stop_wait(all, &node.name);
        if node.stop_wait_s < least {
            return error(
                line,
                format!(
                    "stop_wait {} is below {least}: its children's stop_waits and 1 more",
                    node.stop_wait_s
                ),
            );
        }
    }
    Ok(())
}

/// A node's `storage` (decision C2): only below `init`, with an earlier node that publishes
/// the node `storage` at [`STORAGE_NODE`], and with no keep at or inside `/var`.
fn check_storage(node: &Node, parent: &Parent<'_>, earlier: &[Node]) -> Result<(), ConfigError> {
    if node.storage.is_none() {
        return Ok(());
    }
    let line = node.at(node.key_lines.storage);
    if let Parent::Supervisor(_) = parent {
        return error(
            line,
            format!("storage is only for {ROOT}'s direct children"),
        );
    }
    let published = earlier.iter().any(|n| {
        n.publish
            .iter()
            .any(|(name, path)| name == STORAGE_NODE_NAME && path == STORAGE_NODE)
    });
    if !published {
        return error(
            line,
            format!(
                "storage needs an earlier node that publishes {STORAGE_NODE_NAME}:{STORAGE_NODE}"
            ),
        );
    }
    let keeps = node.view_keeps();
    if let Some(k) = keeps
        .iter()
        .find(|k| inside(k, STORAGE_VIEW_TOP) || inside(STORAGE_VIEW_TOP, k))
    {
        return error(
            node.at(node.key_lines.ns),
            format!(
                "storage and an ns path in {STORAGE_VIEW_TOP} (\"{k}\"): the storage is added \
                 at {STORAGE_VIEW_PREFIX}{}",
                node.name
            ),
        );
    }
    Ok(())
}

/// A node's `net_listen` (phase 11 milestone 2, decision 5): never in the rescue stage
/// (`rescue`), which starts no listening service as it opens no service's own storage; only
/// below `init`, which alone reaches [`NET_ADMIN_NODE`] to ask for the grants; and with
/// [`NET_HOLDER`], an earlier direct child of `init`, publishing that node (any other
/// publisher would be the one `init` asked for the grants).
fn check_net_listen(
    node: &Node,
    parent: &Parent<'_>,
    earlier: &[Node],
    rescue: bool,
) -> Result<(), ConfigError> {
    if node.net_listen.is_empty() {
        return Ok(());
    }
    let line = node.at(node.key_lines.net_listen);
    if rescue {
        return error(
            line,
            "the rescue stage starts no listening service (net_listen)".to_string(),
        );
    }
    if let Parent::Supervisor(_) = parent {
        return error(
            line,
            format!("net_listen is only for {ROOT}'s direct children"),
        );
    }
    if !earlier.iter().any(|n| {
        n.name == NET_HOLDER
            && n.parent.as_deref() == Some(ROOT)
            && n.publish.iter().any(|(_, path)| path == NET_ADMIN_NODE)
    }) {
        return error(
            line,
            format!(
                "net_listen needs {NET_HOLDER}, an earlier child of {ROOT}, publishing \
                 {NET_ADMIN_NODE}"
            ),
        );
    }
    Ok(())
}

/// The raw disks (R81, R85; KuraFS 6K-1): `raw_disk` only in a configuration without
/// [`DISK_HOLDER`] (`disk_holder`) and not on it; then no keep of [`RAW_DISK`] or
/// [`EXPORT_DISK`], below either, or above either (`/dev`, `/`), but [`DISK_HOLDER`]'s keep of
/// [`RAW_DISK`] itself, the rescue stage's (`rescue`) [`DISK_HOLDER`]'s keep of [`EXPORT_DISK`]
/// itself, and any keep of a `raw_disk` node.
fn check_raw_disk(node: &Node, disk_holder: bool, rescue: bool) -> Result<(), ConfigError> {
    if node.raw_disk {
        let line = node.at(node.key_lines.raw_disk);
        if node.name == DISK_HOLDER {
            return error(
                line,
                format!("raw_disk on {DISK_HOLDER}: it keeps the raw disk {RAW_DISK} by name"),
            );
        }
        if disk_holder {
            return error(
                line,
                format!(
                    "raw_disk in a configuration with {DISK_HOLDER}: only its view keeps the raw \
                     disk {RAW_DISK}"
                ),
            );
        }
        return Ok(());
    }
    let holder = node.name == DISK_HOLDER;
    let raw = node
        .view_keeps()
        .into_iter()
        .find(|&k| (inside(RAW_DISK, k) || inside(k, RAW_DISK)) && !(holder && k == RAW_DISK));
    if let Some(k) = raw {
        return error(
            node.at(node.key_lines.ns),
            format!(
                "ns path \"{k}\" holds the raw disk {RAW_DISK}, which only {DISK_HOLDER}'s view \
                 keeps (as {RAW_DISK} exactly)"
            ),
        );
    }
    let export = node.view_keeps().into_iter().find(|&k| {
        (inside(EXPORT_DISK, k) || inside(k, EXPORT_DISK))
            && !(holder && rescue && k == EXPORT_DISK)
    });
    match export {
        Some(k) => error(
            node.at(node.key_lines.ns),
            format!(
                "ns path \"{k}\" holds the export disk {EXPORT_DISK}, which only the rescue \
                 stage's {DISK_HOLDER} keeps (as {EXPORT_DISK} exactly)"
            ),
        ),
        None => Ok(()),
    }
}

/// Whether `node` is [`NET_HOLDER`] taking exactly [`RAW_NET`] as `ns_optional` (phase 11
/// milestone 2, Task 6): with [`clock_device_optional`]'s, the only optional keeps outside the
/// rescue stage. A machine without a network card, or whose driver failed, starts `netd` after
/// the keep wait without the device, and it serves loopback alone; the path must still be in
/// its `ns` ([`finish`]), so NET1's [`check_raw_net`] sees it as a keep.
fn net_device_optional(node: &Node) -> bool {
    node.name == NET_HOLDER && node.ns_optional.iter().all(|p| p == RAW_NET)
}

/// Whether `node` is [`CLOCK_AUTHORITY_HOLDER`] taking exactly [`CLOCK_DEVICE`] as
/// `ns_optional` (phase 12 part A). On a machine without a clock, or whose clock's driver
/// failed, it must still start: it is the one that tells the kernel that there is no date, so
/// that no program waits for one.
fn clock_device_optional(node: &Node) -> bool {
    node.name == CLOCK_AUTHORITY_HOLDER && node.ns_optional.iter().all(|p| p == CLOCK_DEVICE)
}

/// The network device (NET1), as [`check_raw_disk`] for the disk: `raw_net` only in a
/// configuration without [`NET_HOLDER`] (`net_holder`) and not on it; then no keep of
/// [`RAW_NET`], below it, or above it (`/dev`, `/`), but [`NET_HOLDER`]'s keep of [`RAW_NET`]
/// itself and any keep of a `raw_net` node.
fn check_raw_net(node: &Node, net_holder: bool) -> Result<(), ConfigError> {
    if node.raw_net {
        let line = node.at(node.key_lines.raw_net);
        if node.name == NET_HOLDER {
            return error(
                line,
                format!("raw_net on {NET_HOLDER}: it keeps the network device {RAW_NET} by name"),
            );
        }
        if net_holder {
            return error(
                line,
                format!(
                    "raw_net in a configuration with {NET_HOLDER}: only its view keeps the network \
                     device {RAW_NET}"
                ),
            );
        }
        return Ok(());
    }
    let holder = node.name == NET_HOLDER;
    let raw = node
        .view_keeps()
        .into_iter()
        .find(|&k| (inside(RAW_NET, k) || inside(k, RAW_NET)) && !(holder && k == RAW_NET));
    match raw {
        Some(k) => error(
            node.at(node.key_lines.ns),
            format!(
                "ns path \"{k}\" holds the network device {RAW_NET}, which only {NET_HOLDER}'s \
                 view keeps (as {RAW_NET} exactly)"
            ),
        ),
        None => Ok(()),
    }
}

/// The node's view: at most [`KEEP_MAX`] keeps, none holding [`STORAGE_NODE`], none inside
/// another, none strictly below `/boot` or a path one of `all` publishes (mounts: `Derive` cannot keep what another server
/// holds), each in its parent's view.
fn check_keeps(node: &Node, parent: &Parent<'_>, all: &[Node]) -> Result<(), ConfigError> {
    let line = node.at(node.key_lines.ns);
    let keeps = node.view_keeps();
    if keeps.len() > KEEP_MAX {
        return error(line, format!("too many ns paths (at most {KEEP_MAX})"));
    }
    for k in &keeps {
        // Only `init`'s view reaches the storage node (decision C2).
        if inside(STORAGE_NODE, k) {
            return error(
                line,
                format!("ns path \"{k}\" holds {STORAGE_NODE}, which only {ROOT}'s view keeps"),
            );
        }
        if (inside("/admin/kurafs", k) || inside(k, "/admin/kurafs"))
            && (node.name != "privd" || *k != "/admin/kurafs")
        {
            return error(line, "only privd may keep /admin/kurafs".to_string());
        }
        // `netd`'s administration node (NET4): `privd`'s view alone keeps it, as itself.
        if (inside(NET_ADMIN_NODE, k) || inside(k, NET_ADMIN_NODE))
            && (node.name != NET_ADMIN_HOLDER || *k != NET_ADMIN_NODE)
        {
            return error(
                line,
                format!(
                    "ns path \"{k}\" holds or lies in {NET_ADMIN_NODE}, which only \
                     {NET_ADMIN_HOLDER}'s view keeps"
                ),
            );
        }
        // The setup node (KuraFS 6M-3b): `logind`'s view alone keeps it, as itself; no view
        // keeps a path above it (`/admin/accounts` whole), which would hold it.
        if (inside(SETUP_NODE, k) || inside(k, SETUP_NODE))
            && (node.name != SETUP_NODE_HOLDER || *k != SETUP_NODE)
        {
            return error(
                line,
                format!(
                    "ns path \"{k}\" holds or lies in {SETUP_NODE}, which only \
                     {SETUP_NODE_HOLDER}'s view keeps"
                ),
            );
        }
        // ... and only when a node publishes it: no view keeps a setup node nobody serves.
        if *k == SETUP_NODE
            && !all.iter().any(|n| {
                n.name == SETUP_NODE_PUBLISHER && n.publish.iter().any(|(_, p)| p == SETUP_NODE)
            })
        {
            return error(
                line,
                format!("ns path \"{k}\" is kept, but {SETUP_NODE_PUBLISHER} does not publish it"),
            );
        }
        // Only `init`'s view reaches the notice node (shutdown spec §8) and the startup-key
        // node (KuraFS 6J-3).
        for only_init in [NOTICE_NODE, STARTUP_KEY_NODE] {
            if inside(only_init, k) || inside(k, only_init) {
                return error(
                    line,
                    format!("ns path \"{k}\" overlaps {only_init}, which only {ROOT}'s view keeps"),
                );
            }
        }
        // The power node: `privd`'s view alone keeps it (or a path inside it); no view keeps
        // `/admin` or `/`, which would hold it.
        let holds_power = inside(POWER_NODE, k);
        let in_power = inside(k, POWER_NODE);
        if (holds_power && k != &POWER_NODE) || (in_power && node.name != POWER_NODE_HOLDER) {
            return error(
                line,
                format!(
                    "ns path \"{k}\" holds {POWER_NODE}, which only {POWER_NODE_HOLDER}'s view keeps"
                ),
            );
        }
        if below(k, BOOT) {
            return error(
                line,
                format!("ns path \"{k}\" lies inside {BOOT}, a mount (keep {BOOT} itself)"),
            );
        }
        let published = all
            .iter()
            .flat_map(|n| n.publish.iter().map(move |(_, p)| (n, p)));
        if let Some((n, p)) = published.into_iter().find(|(_, p)| below(k, p)) {
            return error(
                line,
                format!(
                    "ns path \"{k}\" lies inside \"{p}\", a mount {} publishes (keep \"{p}\" itself)",
                    n.name
                ),
            );
        }
    }
    for (i, a) in keeps.iter().enumerate() {
        for b in &keeps[..i] {
            if inside(a, b) || inside(b, a) {
                return error(
                    line,
                    format!("ns paths \"{b}\" and \"{a}\": one lies inside the other"),
                );
            }
        }
    }
    if let Parent::Supervisor(p) = parent {
        let view = p.view_keeps();
        if let Some(outside) = keeps.iter().find(|k| !view.iter().any(|v| inside(k, v))) {
            return error(
                line,
                format!("ns path \"{outside}\" is not in {}'s view", p.name),
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
