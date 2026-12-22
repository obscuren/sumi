//! The kernel's authorities: objects whose handles allow what no user id does.
//!
//! - The **hardware authority** ([`HardwareAuthority`]): one, made at boot ([`init`]) and given
//!   to init, which passes it to the device manager alone. With `HARDWARE`, its holder creates
//!   hardware objects (interrupts, I/O ports, MMIO and DMA objects) and reaches PCI
//!   configuration space (spec §6.1).
//! - The **identity authority** ([`IdentityAuthority`]): one, made at boot ([`init`]) and given
//!   to init. With `SPAWN_AS`, its holder spawns processes acting as any identity.
//! - The **code authority** ([`CodeAuthority`], phase 7.8): one, made at boot ([`init`]) and
//!   given to init, which passes it only to direct children granted `code_authority`. With
//!   `CODE`, its holder freezes a memory object into code (`vmo_freeze`,
//!   [`CodeAuthority::freeze`]): nobody writes the object again, and the holder gets a handle
//!   that maps it executable. It is how bytes someone wrote become a program, and the only
//!   way (invariants M6, M15).
//! - The **power authority** ([`PowerAuthority`], the shutdown phase): one, made at boot
//!   ([`init`]) and given to init alone, with `POWER` and nothing else (no `DUPLICATE`, no
//!   `TRANSFER`: init cannot pass it on). With `POWER`, its holder powers the machine off or
//!   restarts it (`system_power`, invariant O1).
//! - The **clock authority** ([`ClockAuthority`], phase 12 part A): one, made at boot
//!   ([`init`]) and given to init, which passes it on to the one service that sets the clock.
//!   With `SET_CLOCK`, its holder sets the wall clock (`wall_clock_set`): no user id does.
//! - The **debug authority** ([`DebugAuthority`]): turns any pid into a process handle with
//!   `INSPECT` (`debug_open_process`). It exists only when the kernel was booted with
//!   `sumi.sip=off`, system integrity protection off: [`init`] makes it then and only then,
//!   and nothing else can make one (its constructor is private to this module). So with SIP on
//!   no handle to it can exist, and only a spawner can read a process's memory.
//!
//! None has any state: what a handle to one allows lies in its rights. What each allows is
//! a method on it, so only code holding one (from a handle) can do it. The wall clock's one
//! value ([`WALL_AT_BOOT`]) is here for that reason: nothing but [`ClockAuthority::set`]
//! writes it, and anyone may read it ([`wall_clock`]).

use alloc::sync::Arc;
#[cfg(target_arch = "x86_64")]
use core::sync::atomic::AtomicBool;
use core::sync::atomic::{AtomicU64, Ordering};

use sumi_abi::{Error, rights};

#[cfg(target_arch = "x86_64")]
use crate::arch::interrupts;

use crate::arch::pci;
#[cfg(target_arch = "x86_64")]
use crate::arch::{acpi, reset, smp};
use crate::boot;
#[cfg(target_arch = "x86_64")]
use crate::klog;
use crate::klog::{kinfo, kwarn};
use crate::object::dma::Dma;
use crate::object::ioport::IoPorts;
use crate::object::irq::Irq;
use crate::object::job::Job;
use crate::object::memory::MemoryObject;
use crate::time;
use crate::user::identity::Identity;
use crate::user::process::Process;

/// Holding it with `SPAWN_AS` allows spawning as any identity.
#[derive(Debug)]
pub struct IdentityAuthority {
    _private: (),
}

/// Holding it with `HARDWARE` allows creating hardware objects.
#[derive(Debug)]
pub struct HardwareAuthority {
    _private: (),
}

impl HardwareAuthority {
    /// The interrupt of ISA line `line`, charged to `job` ([`Irq::new_isa`]).
    pub fn irq_isa(&self, job: &Arc<Job>, line: u8) -> Result<Arc<Irq>, Error> {
        Irq::new_isa(job, line)
    }

    /// A message-signalled interrupt, charged to `job` ([`Irq::new_msi`]).
    pub fn irq_msi(&self, job: &Arc<Job>) -> Result<Arc<Irq>, Error> {
        Irq::new_msi(job)
    }

    #[cfg(target_arch = "aarch64")]
    pub fn irq_pci(&self, job: &Arc<Job>, bdf: u16) -> Result<Arc<Irq>, Error> {
        Irq::new_pci(job, bdf)
    }

    /// The I/O ports `base .. base + count`, charged to `job` ([`IoPorts::new`]).
    pub fn ioports(&self, job: &Arc<Job>, base: u64, count: u64) -> Result<Arc<IoPorts>, Error> {
        IoPorts::new(job, base, count)
    }

    /// A physical memory object for the device memory `phys .. phys + size`, charged to `job`
    /// ([`MemoryObject::create_physical`]).
    pub fn mmio(&self, job: &Arc<Job>, phys: u64, size: u64) -> Result<Arc<MemoryObject>, Error> {
        MemoryObject::create_physical(job, phys, size)
    }

    /// Reads `width` bytes at `offset` of function `bdf`'s PCI configuration space
    /// ([`pci::config_read`]).
    pub fn pci_config_read(&self, bdf: u64, offset: u64, width: u64) -> Result<u32, Error> {
        pci::config_read(bdf, offset, width)
    }

    /// Writes `width` bytes of `value` at `offset` of function `bdf`'s PCI configuration space
    /// ([`pci::config_write`]).
    pub fn pci_config_write(
        &self,
        bdf: u64,
        offset: u64,
        width: u64,
        value: u64,
    ) -> Result<(), Error> {
        pci::config_write(bdf, offset, width, value)
    }

    /// The DMA object of PCI function `bdf`, charged to `job` ([`Dma::create`]).
    pub fn dma(&self, job: &Arc<Job>, bdf: u64) -> Result<Arc<Dma>, Error> {
        Dma::create(job, bdf)
    }
}

/// Holding it with `CODE` allows freezing a memory object into code.
#[derive(Debug)]
pub struct CodeAuthority {
    _private: (),
}

impl CodeAuthority {
    /// Freezes `vmo` for good ([`MemoryObject::freeze`]: `Invalid` or `Busy`, and nothing
    /// changed, if it cannot be).
    pub fn freeze(&self, vmo: &MemoryObject, tag: u64) -> Result<(), Error> {
        if tag == 0 {
            return vmo.freeze();
        }
        if sumi_abi::system_image(tag).is_none() {
            return Err(Error::Invalid);
        }
        vmo.freeze_image(tag)
    }
}

/// Holding it with `POWER` allows powering the machine off or restarting it.
#[derive(Debug)]
pub struct PowerAuthority {
    _private: (),
}

impl PowerAuthority {
    /// Turns the machine off through ACPI S5 ([`acpi::power_off`]). Never returns: logs
    /// `power  powering off`, turns interrupts off and stops every other core (as a panic
    /// does), then writes the sleep registers; if the machine still runs a second later, logs
    /// `power  power off did not take; halted` and halts this core for good.
    pub fn power_off(&self) -> ! {
        kinfo!(tag: "power", "powering off");
        #[cfg(target_arch = "aarch64")]
        crate::arch::power::shutdown(false);
        #[cfg(target_arch = "x86_64")]
        {
            stop_the_machine();
            acpi::power_off();
            klog::panic_line("power", format_args!("power off did not take; halted"));
            smp::halt_here()
        }
    }

    /// Restarts the machine ([`reset::restart_tagged`], its lines tagged `power`). Never
    /// returns: logs `power  restarting`, turns interrupts off and stops every other core
    /// first.
    pub fn restart(&self) -> ! {
        kinfo!(tag: "power", "restarting");
        #[cfg(target_arch = "aarch64")]
        {
            kinfo!(tag: "power", "restarting through PSCI SYSTEM_RESET");
            crate::arch::power::shutdown(true);
        }
        #[cfg(target_arch = "x86_64")]
        {
            stop_the_machine();
            reset::restart_tagged("power")
        }
    }
}

/// Set by the first [`stop_the_machine`]; never cleared.
#[cfg(target_arch = "x86_64")]
static STOPPING: AtomicBool = AtomicBool::new(false);

/// Turns interrupts off and stops every other core (`smp::stop_other_cores`, as the panic
/// handler does), so nothing else runs while the machine is turned off or restarted. From
/// here on only lock-free output is used (`klog::panic_line`): a stopped core may hold the
/// log's lock. A second caller (another thread of the holder, at the same time) halts its own
/// core instead: the first one acts, and two cores stopping each other would leave none.
#[cfg(target_arch = "x86_64")]
fn stop_the_machine() {
    interrupts::disable();
    if STOPPING.swap(true, Ordering::SeqCst) {
        smp::halt_here();
    }
    let (stopped, running) = smp::stop_other_cores();
    if running != 0 {
        klog::panic_line(
            "power",
            format_args!("cores {} did not stop", smp::display_cores(running)),
        );
    } else if stopped != 0 {
        // A stopped core may have been in the middle of a serial line: start a fresh one.
        crate::arch::serial::write_bytes(b"\n");
    }
}

/// Holding it with `SET_CLOCK` allows setting the wall clock.
#[derive(Debug)]
pub struct ClockAuthority {
    _private: (),
}

/// [`WALL_AT_BOOT`] while nobody has said what the time is. No time set is this large: they
/// end at `i64::MAX`.
const WALL_NOT_YET: u64 = u64::MAX;

/// [`WALL_AT_BOOT`] when the system has no date. No time set is 0: they are after boot.
const WALL_NO_DATE: u64 = 0;

/// The wall time when the machine started, in nanoseconds since 1970 (UTC), or
/// [`WALL_NOT_YET`] or [`WALL_NO_DATE`]. The wall time now is this plus the monotonic clock, so
/// it runs on by itself once it is set. One word, for all three: a core that reads while
/// another sets gets the old value or the new one, never a mix. Nothing else is published with
/// it, so `Relaxed` is enough.
static WALL_AT_BOOT: AtomicU64 = AtomicU64::new(WALL_NOT_YET);

impl ClockAuthority {
    /// Makes the wall time `ns` at the moment `now` of the monotonic clock
    /// ([`time::nanos_since_boot`]), or says that there is no date (`ns` 0). `Invalid`, and
    /// the time as it was, for any other `ns` that is not after boot (`ns <= now`) or is past
    /// `i64::MAX`, where a system call's result ends.
    pub fn set(&self, ns: u64, now: u64) -> Result<(), Error> {
        let at_boot = if ns == 0 {
            WALL_NO_DATE
        } else if ns <= now || ns > i64::MAX as u64 {
            return Err(Error::Invalid);
        } else {
            ns - now
        };
        WALL_AT_BOOT.store(at_boot, Ordering::Relaxed);
        Ok(())
    }
}

/// The wall time now, in nanoseconds since 1970 (UTC), held at `i64::MAX`; 0 when the system
/// has no date, `ShouldWait` while nobody has said. Needs no authority: anyone may read it.
pub fn wall_clock() -> Result<u64, Error> {
    match WALL_AT_BOOT.load(Ordering::Relaxed) {
        WALL_NOT_YET => Err(Error::ShouldWait),
        WALL_NO_DATE => Ok(0),
        at_boot => Ok(at_boot
            .saturating_add(time::nanos_since_boot())
            .min(i64::MAX as u64)),
    }
}

/// Hooks for the wall clock's tests (ktest builds only): the raw [`WALL_AT_BOOT`], which they
/// compare, put at "not yet" (no call goes back there) and put back at their end.
#[cfg(feature = "ktest")]
pub mod wall_hooks {
    use super::*;

    pub const NOT_YET: u64 = WALL_NOT_YET;

    pub fn raw() -> u64 {
        WALL_AT_BOOT.load(Ordering::Relaxed)
    }

    pub fn put(raw: u64) {
        WALL_AT_BOOT.store(raw, Ordering::Relaxed);
    }
}

/// Holding it with `INSPECT` allows opening any process with `INSPECT`. Exists only with SIP
/// off.
#[derive(Debug)]
pub struct DebugAuthority {
    _private: (),
}

impl IdentityAuthority {
    /// The identity `uid`, `gid`, `groups` to spawn a process as; `Invalid` for more than
    /// `MAX_GROUPS` groups.
    pub fn identity(&self, uid: u32, gid: u32, groups: &[u32]) -> Result<Identity, Error> {
        Identity::new(uid, gid, groups)
    }
}

impl DebugAuthority {
    /// The live process `pid`, wherever it is.
    pub fn find_process(&self, pid: u64) -> Option<Arc<Process>> {
        Job::root().find_process(pid)
    }
}

/// The rights of init's identity-authority handle.
pub const IDENTITY_AUTHORITY_RIGHTS: u32 = rights::SPAWN_AS | rights::DUPLICATE | rights::TRANSFER;

/// The rights of init's code-authority handle (phase 7.8).
pub const CODE_AUTHORITY_RIGHTS: u32 = sumi_abi::CODE_AUTHORITY_RIGHTS;

/// The rights of init's power-authority handle (the shutdown phase): `POWER` alone.
pub const POWER_AUTHORITY_RIGHTS: u32 = sumi_abi::POWER_AUTHORITY_RIGHTS;

/// The rights of init's clock-authority handle (phase 12 part A).
pub const CLOCK_AUTHORITY_RIGHTS: u32 = sumi_abi::CLOCK_AUTHORITY_RIGHTS;

/// The rights of init's debug-authority handle (with SIP off).
pub const DEBUG_AUTHORITY_RIGHTS: u32 = rights::INSPECT | rights::DUPLICATE | rights::TRANSFER;

static IDENTITY: spin::Once<IdentityAuthority> = spin::Once::new();
static HARDWARE: spin::Once<HardwareAuthority> = spin::Once::new();
static CODE: spin::Once<CodeAuthority> = spin::Once::new();
static POWER: spin::Once<PowerAuthority> = spin::Once::new();
static CLOCK: spin::Once<ClockAuthority> = spin::Once::new();
static DEBUG: spin::Once<Option<DebugAuthority>> = spin::Once::new();

/// Makes the identity, hardware, code, power and clock authorities, and the debug authority if
/// the kernel command line turns SIP off (logging a warning then). Call once, at boot, before any
/// process starts.
pub fn init() {
    IDENTITY.call_once(|| IdentityAuthority { _private: () });
    HARDWARE.call_once(|| HardwareAuthority { _private: () });
    CODE.call_once(|| CodeAuthority { _private: () });
    POWER.call_once(|| PowerAuthority { _private: () });
    CLOCK.call_once(|| ClockAuthority { _private: () });
    DEBUG.call_once(|| {
        boot::sip_off(boot::cmdline()).then(|| {
            kwarn!(tag: "sip", "system integrity protection is off");
            DebugAuthority { _private: () }
        })
    });
}

/// The identity authority.
pub fn identity_authority() -> &'static IdentityAuthority {
    IDENTITY.get().expect("authority: used before init")
}

/// The hardware authority.
pub fn hardware_authority() -> &'static HardwareAuthority {
    HARDWARE.get().expect("authority: used before init")
}

/// The code authority.
pub fn code_authority() -> &'static CodeAuthority {
    CODE.get().expect("authority: used before init")
}

/// The power authority.
pub fn power_authority() -> &'static PowerAuthority {
    POWER.get().expect("authority: used before init")
}

/// The clock authority.
pub fn clock_authority() -> &'static ClockAuthority {
    CLOCK.get().expect("authority: used before init")
}

/// The debug authority, if SIP is off.
pub fn debug_authority() -> Option<&'static DebugAuthority> {
    DEBUG.get().expect("authority: used before init").as_ref()
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::string::String;
    use alloc::vec;
    use alloc::vec::Vec;

    use sumi_abi::{JOB_RIGHTS, JobLimits, KILL_BY_MANAGE};

    use super::*;
    use crate::klog;
    use crate::ktest::ktest;
    use crate::object::channel::{self, END_RIGHTS, Message};
    use crate::object::handle::HandleTable;
    use crate::object::job::Job;
    use crate::object::{DEBUG_LOG_RIGHTS, Object};
    use crate::sched::ExitStatus;
    use crate::user::identity::Identity;
    use crate::user::process::{Process, spawn};
    use crate::user::{
        INITRD_RIGHTS, TEST_AUTHORITY_RULES_ELF, TEST_SPAWN_AS_ELF, init_bootstrap, initrd,
    };

    const KILLED: ExitStatus = ExitStatus::Killed {
        vector: KILL_BY_MANAGE,
    };

    fn child_job() -> crate::object::job::LiveJob {
        Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).expect("room for a job")
    }

    /// A memory object charged to `job` holding `elf`, frozen (`test_hooks::code_file`), and
    /// the rights a program that starts it through `spawn` is given: it runs only code, and
    /// without `MAP` the loader copies it, as before (phase 7.8 Task 4).
    fn elf_object(job: &alloc::sync::Arc<Job>, elf: &[u8]) -> (Object, u32) {
        (
            Object::Memory(crate::user::test_hooks::code_file(job, elf)),
            crate::user::test_hooks::COPIED_CODE_RIGHTS,
        )
    }

    /// The names in init's bootstrap.
    fn init_names() -> Vec<String> {
        let (_, names) = init_bootstrap(initrd().0);
        names
            .split(|&b| b == 0)
            .filter(|n| !n.is_empty())
            .map(|n| String::from_utf8(n.to_vec()).expect("UTF-8"))
            .collect()
    }

    /// Starts an idle copy of `authority_rules` (no handles) in `job`.
    fn idle(job: &alloc::sync::Arc<Job>) -> (u64, alloc::sync::Arc<Process>) {
        spawn(
            job,
            TEST_AUTHORITY_RULES_ELF,
            "idle",
            Identity::ROOT,
            vec![],
            b"",
        )
        .expect("authority_rules loads")
    }

    /// Runs `authority_rules` as root in a job of its own, beside an idle sibling, with an idle
    /// process in another job, the identity authority without `SPAWN_AS`, and `debug` (the
    /// debug authority) if given. Checks that it exited with 0, then that everything it and the
    /// idle processes held was released; returns its log.
    fn run_authority_rules(debug: Option<Object>) -> String {
        let (job, other) = (child_job(), child_job());
        let (sibling_pid, sibling) = idle(&job);
        let (outside_pid, outside) = idle(&other);
        let (ours, theirs) = channel::create(&Job::root()).expect("room for a channel");
        let mut pids = Message::new(&ours, Identity::ROOT.stamp(0, 0), 16, 0).unwrap();
        pids.bytes_mut()[..8].copy_from_slice(&sibling_pid.to_ne_bytes());
        pids.bytes_mut()[8..].copy_from_slice(&outside_pid.to_ne_bytes());
        ours.write(pids, &mut HandleTable::new(&Job::root()), &[])
            .expect("room in the queue");
        let mut handles = vec![
            (Object::DebugLog, DEBUG_LOG_RIGHTS),
            (Object::Job(job.clone()), JOB_RIGHTS),
            elf_object(&job, TEST_AUTHORITY_RULES_ELF),
            (
                Object::IdentityAuthority(identity_authority()),
                IDENTITY_AUTHORITY_RIGHTS & !rights::SPAWN_AS,
            ),
            (Object::Channel(theirs), END_RIGHTS),
        ];
        let mut names = b"debug_log\0job\0self_elf\0weak_authority\0pids\0".to_vec();
        if let Some(debug) = debug {
            handles.push((debug, DEBUG_AUTHORITY_RIGHTS));
            names.extend_from_slice(b"debug_authority\0");
        }
        let mut status = None;
        let log = klog::capture(|| {
            let (_, rules) = spawn(
                &job,
                TEST_AUTHORITY_RULES_ELF,
                "authority_rules",
                Identity::ROOT,
                handles,
                &names,
            )
            .expect("authority_rules loads");
            status = Some(rules.wait_exit());
        });
        assert_eq!(
            status,
            Some(ExitStatus::Exited(0)),
            "number of the first check that failed; log:\n{log}"
        );
        // Root without INSPECT read nothing of the idle processes; they still run.
        assert_eq!((sibling.status(), outside.status()), (None, None));
        sibling.kill();
        outside.kill();
        assert_eq!((sibling.wait_exit(), outside.wait_exit()), (KILLED, KILLED));
        drop((sibling, outside, ours));
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(other.usage(), JobLimits::default());
        log
    }

    ktest!(sip_switch_reads_whole_words, {
        assert!(boot::sip_off("sumi.sip=off"));
        assert!(boot::sip_off("quiet sumi.sip=off ktest=a::b"));
        assert!(!boot::sip_off(""));
        assert!(!boot::sip_off("sumi.sip=on"));
        assert!(!boot::sip_off("sumi.sip=offx xsumi.sip=off"));
    });

    ktest!(no_debug_authority_by_default, {
        // The test boots do not turn SIP off (but the one for `debug_authority_reads_any`).
        assert!(!boot::sip_off(boot::cmdline()), "this boot turned SIP off");
        assert!(debug_authority().is_none());
        assert_eq!(
            init_names(),
            [
                "debug_log",
                "root_job",
                "identity_authority",
                "hardware_authority",
                "code_authority",
                "initrd",
                "log_source",
                "power_authority",
                "clock_authority",
                #[cfg(target_arch = "aarch64")]
                "boot_time",
                "framebuffer"
            ],
            "init's bootstrap"
        );
        let (handles, _) = init_bootstrap(initrd().0);
        assert!(
            !handles
                .iter()
                .any(|(object, _)| matches!(object, Object::DebugAuthority(_)))
        );
        assert!(handles.iter().any(|&(ref object, rights)| {
            matches!(object, Object::IdentityAuthority(_)) && rights == IDENTITY_AUTHORITY_RIGHTS
        }));
        assert!(handles.iter().any(|&(ref object, rights)| {
            matches!(object, Object::HardwareAuthority(_))
                && rights == sumi_abi::HARDWARE_AUTHORITY_RIGHTS
        }));
        // The code authority (invariant M15): init holds it, with CODE, and passes it only
        // to direct children granted `code_authority`.
        assert!(handles.iter().any(|&(ref object, rights)| {
            matches!(object, Object::CodeAuthority(_)) && rights == CODE_AUTHORITY_RIGHTS
        }));
        assert_eq!(
            CODE_AUTHORITY_RIGHTS & sumi_abi::rights::CODE,
            sumi_abi::rights::CODE
        );
        // The root job, with `APP`: init starts apps (hardening §4.6).
        assert!(handles.iter().any(|&(ref object, rights)| {
            matches!(object, Object::Job(j) if j.is_root()) && rights == sumi_abi::APP_JOB_RIGHTS
        }));
        // The ramdisk: readable and mappable, never writable.
        assert!(handles.iter().any(|&(ref object, rights)| {
            matches!(object, Object::Memory(_)) && rights == INITRD_RIGHTS
        }));
        assert_eq!(INITRD_RIGHTS & sumi_abi::rights::WRITE, 0);
        // No handle of init's carries EXECUTE (invariant B3): the system image's was the one
        // until it retired (phase 10 stage 4, Task 10); code comes from frozen objects alone.
        assert!(
            handles
                .iter()
                .all(|&(_, rights)| rights & sumi_abi::rights::EXECUTE == 0)
        );
        // The log source (invariant B11): readers of the system log are made from it.
        assert!(handles.iter().any(|&(ref object, rights)| {
            matches!(object, Object::LogSource(_)) && rights == sumi_abi::LOG_SOURCE_RIGHTS
        }));
        // The framebuffer (invariant B12): the display manager claims the screen through it.
        assert!(handles.iter().any(|&(ref object, rights)| {
            matches!(object, Object::Framebuffer(_)) && rights == sumi_abi::FRAMEBUFFER_RIGHTS
        }));
    });

    // Invariant O1: the power authority is given to init alone, once, with `POWER` and
    // nothing else (no `DUPLICATE`, no `TRANSFER`: init cannot pass it on), named
    // `power_authority`, right after `log_source`.
    ktest!(power_authority_only_in_init_bootstrap, {
        let (handles, _) = init_bootstrap(initrd().0);
        let names = init_names();
        assert_eq!(handles.len(), names.len(), "a name per handle");
        let power: Vec<(&str, u32)> = handles
            .iter()
            .zip(&names)
            .filter(|((object, _), _)| matches!(object, Object::PowerAuthority(_)))
            .map(|((_, rights), name)| (name.as_str(), *rights))
            .collect();
        assert_eq!(
            power,
            [("power_authority", rights::POWER)],
            "init's bootstrap"
        );
        assert_eq!(POWER_AUTHORITY_RIGHTS, rights::POWER);
        let log_source = names.iter().position(|n| n == "log_source");
        let power_at = names.iter().position(|n| n == "power_authority");
        assert_eq!(power_at, log_source.map(|i| i + 1), "after log_source");
        // The authority is one object, made once at boot.
        assert!(core::ptr::eq(power_authority(), power_authority()));
    });

    // Phase 12 part A: the clock authority is given to init, once, with `SET_CLOCK` and what
    // init needs to pass it on, named `clock_authority`, right after `power_authority`.
    ktest!(clock_authority_only_in_init_bootstrap, {
        let (handles, _) = init_bootstrap(initrd().0);
        let names = init_names();
        assert_eq!(handles.len(), names.len(), "a name per handle");
        let clock: Vec<(&str, u32)> = handles
            .iter()
            .zip(&names)
            .filter(|((object, _), _)| matches!(object, Object::ClockAuthority(_)))
            .map(|((_, rights), name)| (name.as_str(), *rights))
            .collect();
        assert_eq!(
            clock,
            [("clock_authority", CLOCK_AUTHORITY_RIGHTS)],
            "init's bootstrap"
        );
        assert_eq!(
            CLOCK_AUTHORITY_RIGHTS,
            rights::SET_CLOCK | rights::DUPLICATE | rights::TRANSFER
        );
        // No other handle of init's carries the right.
        let may_set = handles
            .iter()
            .filter(|(_, rights)| rights & rights::SET_CLOCK != 0);
        assert_eq!(may_set.count(), 1, "handles with SET_CLOCK");
        let power_at = names.iter().position(|n| n == "power_authority");
        let clock_at = names.iter().position(|n| n == "clock_authority");
        assert!(power_at.is_some());
        assert_eq!(clock_at, power_at.map(|i| i + 1), "after power_authority");
    });

    ktest!(authority_rules_hold, {
        let log = run_authority_rules(None);
        assert!(log.contains("authority_rules rules held"), "log:\n{log}");
        assert!(!log.contains("debug reads ok"), "log:\n{log}");
    });

    ktest!(spawn_as_sets_identity, {
        let job = child_job();
        let mut status = None;
        let log = klog::capture(|| {
            let handles = vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                (Object::Job(job.clone()), JOB_RIGHTS),
                elf_object(&job, TEST_SPAWN_AS_ELF),
                (
                    Object::IdentityAuthority(identity_authority()),
                    IDENTITY_AUTHORITY_RIGHTS,
                ),
            ];
            let (_, spawner) = spawn(
                &job,
                TEST_SPAWN_AS_ELF,
                "spawn_as",
                Identity::ROOT,
                handles,
                b"debug_log\0job\0self_elf\0identity_authority\0",
            )
            .expect("spawn_as loads");
            status = Some(spawner.wait_exit());
        });
        assert_eq!(
            status,
            Some(ExitStatus::Exited(0)),
            "number of the first check that failed; log:\n{log}"
        );
        assert!(
            log.contains("spawn_as stamp uid 1000 gid 1000 groups [100]\n"),
            "log:\n{log}"
        );
        assert_eq!(job.usage(), JobLimits::default());
    });

    // Runs alone in a boot with `sumi.sip=off` (xtask, ruling R5); in the full run, with SIP
    // on, it checks that there is no debug authority.
    ktest!(debug_authority_reads_any, {
        let Some(debug) = debug_authority() else {
            assert!(!boot::sip_off(boot::cmdline()), "SIP is off without one");
            assert!(!init_names().iter().any(|n| n == "debug_authority"));
            return;
        };
        assert!(boot::sip_off(boot::cmdline()));
        assert_eq!(
            init_names(),
            [
                "debug_log",
                "root_job",
                "identity_authority",
                "hardware_authority",
                "code_authority",
                "initrd",
                "log_source",
                "power_authority",
                "clock_authority",
                #[cfg(target_arch = "aarch64")]
                "boot_time",
                "framebuffer",
                "debug_authority"
            ],
            "init's bootstrap"
        );
        let log = run_authority_rules(Some(Object::DebugAuthority(debug)));
        assert!(
            log.contains("authority_rules debug reads ok"),
            "log:\n{log}"
        );
        assert!(log.contains("authority_rules rules held"), "log:\n{log}");
    });
}
