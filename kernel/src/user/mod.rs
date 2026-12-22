//! User processes: loading programs, the system calls they make, and the checked copies
//! between user and kernel memory.

pub mod fault;
pub mod identity;
pub mod loader;
pub mod process;
pub mod syscalls;
pub mod usercopy;

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use sumi_abi::{FRAMEBUFFER_RIGHTS, HARDWARE_AUTHORITY_RIGHTS, LOG_SOURCE_RIGHTS, rights};
use sumi_initrd::Archive;

use crate::boot;
use crate::object::authority::{
    self, CLOCK_AUTHORITY_RIGHTS, CODE_AUTHORITY_RIGHTS, DEBUG_AUTHORITY_RIGHTS,
    IDENTITY_AUTHORITY_RIGHTS, POWER_AUTHORITY_RIGHTS,
};
use crate::object::framebuffer;
use crate::object::job::{Job, LiveJob};
use crate::object::log;
use crate::object::memory::MemoryObject;
use crate::object::{APP_JOB_RIGHTS, DEBUG_LOG_RIGHTS, Object};

/// Test fixture: the cores demo (`user/cores`, also `bin/cores` in the ramdisk): one thread
/// per core adding to a counter under a futex mutex.
#[cfg(feature = "ktest")]
pub static CORES_ELF: &[u8] = include_bytes!(env!("SUMI_CORES_ELF"));

/// Test fixture (`user/testprogs`): dereferences a null pointer.
#[cfg(feature = "ktest")]
pub static TEST_FAULT_NULL_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_FAULT_NULL_ELF"));
/// Test fixture (`user/testprogs`): passes hostile pointers to `debug_write`; exits with 0 if
/// all were rejected with `Error::Fault`.
#[cfg(feature = "ktest")]
pub static TEST_BAD_PTR_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_BAD_PTR_ELF"));

/// Test fixture (`user/testprogs`): exercises the handle table through its debug-log handle;
/// exits with 0 if every rule held, else with the number of the first check that failed.
#[cfg(feature = "ktest")]
pub static TEST_HANDLE_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_HANDLE_RULES_ELF"));

/// Test fixture (`user/testprogs`): exits with 0 at once.
#[cfg(feature = "ktest")]
pub static TEST_EXIT_ZERO_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_EXIT_ZERO_ELF"));

/// Test fixture (`user/testprogs`): `exit_zero` built as a fixed-address file (`ET_EXEC`,
/// linked at `0x400000` by `user/testprogs/exec.ld`), the one program Sumi builds that way:
/// such files are still accepted (invariant M9).
#[cfg(feature = "ktest")]
pub static TEST_EXIT_ZERO_EXEC_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_EXIT_ZERO_EXEC_ELF"));

/// Test fixture (`user/testprogs`): a stand-in for a run-time linker. Loaded as the second
/// object of a program that names one, it checks what the kernel entered it with (ending
/// with 61 to 64 if that is wrong, or with the number a test stored in the program's
/// header) and jumps to the program; run as a plain program it ends with 70 if every
/// register was zero, else 71.
#[cfg(feature = "ktest")]
pub static TEST_INTERP_STUB_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_INTERP_STUB_ELF"));

/// Test fixture (`user/testprogs`): recurses through 4 MiB of its main stack, then exits
/// with 0.
#[cfg(feature = "ktest")]
pub static TEST_DEEP_MAIN_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_DEEP_MAIN_ELF"));

/// Test fixture (`user/testprogs`): asks for a 300 MiB main stack in its file, more than the
/// most: it never starts.
#[cfg(feature = "ktest")]
pub static TEST_STACK_BIG_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_STACK_BIG_ELF"));

/// Test fixture (`user/testprogs`): asks for a 16 KiB main stack in its file, gets 64 KiB,
/// uses 48 KiB of them and exits with 0 (128 KiB, running into the guard page, if started
/// with a handle named `overflow`).
#[cfg(feature = "ktest")]
pub static TEST_STACK_SMALL_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_STACK_SMALL_ELF"));

/// Test fixture (`user/testprogs`): exercises channels; exits with 0 if every rule held, else
/// with the number of the first check that failed.
#[cfg(feature = "ktest")]
pub static TEST_CHAN_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_CHAN_RULES_ELF"));

/// Test fixture (`user/testprogs`): exercises signals and waiting; exits with 0 if every rule
/// held, else with the number of the first check that failed.
#[cfg(feature = "ktest")]
pub static TEST_WAIT_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_WAIT_RULES_ELF"));

/// Test fixture (`user/testprogs`): exercises memory objects; exits with 0 if every rule held,
/// else with the number of the first check that failed.
#[cfg(feature = "ktest")]
pub static TEST_VMO_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_VMO_RULES_ELF"));

/// Test fixture (`user/testprogs`): exercises fill-on-touch memory objects; exits with 0 if
/// every rule held, else with the number of the first check that failed.
#[cfg(feature = "ktest")]
pub static TEST_TOUCH_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_TOUCH_RULES_ELF"));

/// Test fixture (`user/testprogs`): exercises memory-object slices (`vmo_slice`); its
/// bootstrap names its part; exits with 0 if every rule held, else with the number of the
/// first check that failed.
#[cfg(feature = "ktest")]
pub static TEST_SLICE_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_SLICE_RULES_ELF"));

/// Test fixture (`user/testprogs`): the system image's object refuses every write, writable
/// mapping and DMA pin through the system calls, whatever its handle's rights (phase 7.8
/// Task 1); exits with 0 if every rule held, else with the number of the first check that
/// failed.
#[cfg(feature = "ktest")]
pub static TEST_FROZEN_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_FROZEN_RULES_ELF"));

/// Test fixture (`user/testprogs`): `vmo_freeze` and the code authority (phase 7.8 Task 3;
/// invariant M15) through the system calls; its bootstrap names its part; exits with 0 if
/// every rule held, else with the number of the first check that failed.
#[cfg(feature = "ktest")]
pub static TEST_FREEZE_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_FREEZE_RULES_ELF"));

/// Test fixture (`user/testprogs`): `vmo_freeze` against a writable `vmo_map` of one object,
/// on two cores; exactly one wins each round.
#[cfg(feature = "ktest")]
pub static TEST_FREEZE_RACE_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_FREEZE_RACE_ELF"));

/// Test fixture (`user/testprogs`): mappings by page range (`vmo_map_range`, `vm_unmap`,
/// `vm_protect`; invariants M13 and M14). Its bootstrap names its part; exits with 0 if every
/// rule held, else with the number of the first check that failed (two parts end in a page
/// fault instead).
#[cfg(feature = "ktest")]
pub static TEST_RANGE_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_RANGE_RULES_ELF"));

/// Test fixture (`user/testprogs`): races between the range calls and a thread on another
/// core that uses the page.
#[cfg(feature = "ktest")]
pub static TEST_RANGE_RACE_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_RANGE_RACE_ELF"));

/// Test fixture (`user/testprogs`): writes into its own RELRO run after start (to a constant
/// table of function pointers, or with a handle named `last` to the run's last word), which
/// must kill it (invariant M6).
#[cfg(feature = "ktest")]
pub static TEST_RELRO_WRITE_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_RELRO_WRITE_ELF"));

/// Test fixture (`user/testprogs`): touches a fill-on-touch object in ways that must kill it.
#[cfg(feature = "ktest")]
pub static TEST_TOUCH_HOG_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_TOUCH_HOG_ELF"));

/// Test fixture (`user/testprogs`): races on a fill-on-touch object between its threads.
#[cfg(feature = "ktest")]
pub static TEST_TOUCH_RACE_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_TOUCH_RACE_ELF"));

/// Test fixture (`user/testprogs`): races between `vm_give_back` and the other users of a
/// fill-on-touch mapping.
#[cfg(feature = "ktest")]
pub static TEST_TOUCH_GIVEBACK_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_TOUCH_GIVEBACK_ELF"));

/// Test fixture (`user/testprogs`): spawns `handle_rules` from a memory object and checks the
/// process calls (ruling R3); exits with 0, with the first spawn's error code, or with the
/// number of the first check that failed.
#[cfg(feature = "ktest")]
pub static TEST_SPAWNER_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_SPAWNER_ELF"));

/// Test fixture (`user/testprogs`): exercises the checks of `spawn`; exits with 0 if every
/// rule held, else with the number of the first check that failed.
#[cfg(feature = "ktest")]
pub static TEST_SPAWN_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_SPAWN_RULES_ELF"));

/// Test fixture (`user/testprogs`): spins forever without a system call.
#[cfg(feature = "ktest")]
pub static TEST_SPIN_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_SPIN_ELF"));

/// Test fixture (`user/testprogs`): blocks in `wait_one` on its bootstrap's `chan`.
#[cfg(feature = "ktest")]
pub static TEST_BLOCKER_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_BLOCKER_ELF"));

/// Test fixture (`user/testprogs`): takes hold of handles, messages, a mapping and a wait
/// set, writes `ready` on its bootstrap's `report`, and blocks.
#[cfg(feature = "ktest")]
pub static TEST_HOARDER_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_HOARDER_ELF"));

/// Test fixture (`user/testprogs`): checks the identity authority, job handles, `INSPECT` and
/// the debug authority; exits with 0 if every rule held, else with the number of the first
/// check that failed. Started without a debug log, it idles until killed.
#[cfg(feature = "ktest")]
pub static TEST_AUTHORITY_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_AUTHORITY_RULES_ELF"));

/// Test fixture (`user/testprogs`): spawns copies of itself as other identities through the
/// identity authority and checks their stamps (ruling R20); exits with 0 if every check held.
#[cfg(feature = "ktest")]
pub static TEST_SPAWN_AS_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_SPAWN_AS_ELF"));

/// Test fixture (`user/testprogs`): one side of a ping-pong of 2000 numbered messages over a
/// channel (`first` or `second`); exits with the number it received.
#[cfg(feature = "ktest")]
pub static TEST_PINGPONG_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_PINGPONG_ELF"));

/// Test fixture (`user/testprogs`): one process of a ring passing 500 numbered messages from
/// `prev` to `next`; exits with the number it received in order.
#[cfg(feature = "ktest")]
pub static TEST_CHAN_STORM_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_CHAN_STORM_ELF"));

/// Test fixture (`user/testprogs`): hands system calls unmapped and read-only user ranges; exits
/// with 0 if each was `Fault`, else with the number of the first case that was not.
#[cfg(feature = "ktest")]
pub static TEST_COPY_FAULT_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_COPY_FAULT_ELF"));

/// Test fixture (`user/testprogs`): reads channel messages into unmapped memory; exits with 0
/// if no message or handle was lost, else with the number of the first check that failed.
#[cfg(feature = "ktest")]
pub static TEST_READ_FAULT_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_READ_FAULT_ELF"));

/// Test fixture (`user/testprogs`): spawns with `out_process` unmapped; exits with 0 if the
/// spawn was `Fault` and started nothing, else with the number of the first check that failed.
#[cfg(feature = "ktest")]
pub static TEST_SPAWN_FAULT_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_SPAWN_FAULT_ELF"));

/// Test fixture (`user/testprogs`): checks that its XMM registers, MXCSR and FS base survive
/// switches and moves between cores; seeded through its `args` channel end, to which it reports
/// the cores it ran on. Exits with 0 if every check passed.
#[cfg(feature = "ktest")]
pub static TEST_FPU_TLS_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_FPU_TLS_ELF"));

/// Test fixture (`user/testprogs`): divides by zero with the exception unmasked, on SSE (#XM),
/// or on the x87 unit (#MF) if its bootstrap passes `x87`. Exits with 1 if it survives.
#[cfg(feature = "ktest")]
pub static TEST_SIMD_FAULT_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_SIMD_FAULT_ELF"));

/// Test fixture (`user/testprogs`): exercises user threads (creating, joining, detaching,
/// statuses, priorities and job ceilings, the thread limit, and how a process ends), in the
/// mode its bootstrap names; exits with 0 if every check held.
#[cfg(feature = "ktest")]
pub static TEST_THREAD_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_THREAD_RULES_ELF"));

/// Test fixture (`user/testprogs`): races between the threads of one process (`create`,
/// `syscall` or `unmap`, as its bootstrap names).
#[cfg(feature = "ktest")]
pub static TEST_THREAD_RACE_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_THREAD_RACE_ELF"));

/// Test fixture (`user/testprogs`): sets its priority to 31 and spins for 300 ms.
#[cfg(feature = "ktest")]
pub static TEST_PRIO_SPIN_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_PRIO_SPIN_ELF"));

/// Test fixture (`user/testprogs`): exercises futexes and the `sumi-rt` mutex (`rules`,
/// `mutex`, `pingpong` or `kill`, as its bootstrap names, with a `ctl` channel to the test).
#[cfg(feature = "ktest")]
pub static TEST_FUTEX_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_FUTEX_RULES_ELF"));

/// Test fixture (`user/testprogs`): one process of the thread storm (`next`, `prev`, `job`,
/// `elf` and `debug_log`), or a victim it starts and kills (`victim`).
#[cfg(feature = "ktest")]
pub static TEST_THREAD_STORM_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_THREAD_STORM_ELF"));

/// Test fixture (`user/testprogs`): exercises ports, `wait_async` and signal packets
/// (`debug_log`, `job` and `exit_zero`, an image it spawns).
#[cfg(feature = "ktest")]
pub static TEST_PORT_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_PORT_RULES_ELF"));

/// Test fixture (`user/testprogs`): exercises timers, directly and through a port
/// (`debug_log`).
#[cfg(feature = "ktest")]
pub static TEST_TIMER_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_TIMER_RULES_ELF"));

/// Test fixture (`user/testprogs`): exercises quotas and charged memory objects as a client
/// (`debug_log`, `hook`, `job` and `server`, its own image) and the server it spawns
/// (`serve`).
#[cfg(feature = "ktest")]
pub static TEST_QUOTA_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_QUOTA_RULES_ELF"));

/// Test fixture (`user/testprogs`): exercises job caps, reserves and `job_info` in the job it
/// is given (`debug_log` and `job`).
#[cfg(feature = "ktest")]
pub static TEST_JOB_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_JOB_RULES_ELF"));

/// Test fixture (`user/testprogs`): `READ` on jobs and `process_info` (phase 7.6), one part
/// per run, named by its bootstrap (`kernel/src/user/tests/procinfo.rs`).
#[cfg(feature = "ktest")]
pub static TEST_PROCINFO_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_PROCINFO_RULES_ELF"));

/// Test fixture (`user/testprogs`): what `serve::Server` does before and after its handler
/// (phase 7.6 Task 7: refused write flags, wiped messages).
#[cfg(feature = "ktest")]
pub static TEST_SERVE_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_SERVE_RULES_ELF"));

/// Test fixture (`user/testprogs`): one side of the W^X-across-mappings test, stepped by the
/// test through `ctl`: the `writer`, which maps the object writable, or the `executor`, which
/// is given `EXECUTE` and maps it executable once it may.
#[cfg(feature = "ktest")]
pub static TEST_WX_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_WX_RULES_ELF"));

/// Test fixture (`user/testprogs`): exercises interrupt and I/O port objects on the i8042
/// controller (`debug_log`, `hardware_authority`); exits with 0 if every rule held.
#[cfg(feature = "ktest")]
pub static TEST_IRQ_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_IRQ_RULES_ELF"));

/// Test fixture (`user/testprogs`): exercises MMIO objects, PCI configuration access and DMA
/// objects on QEMU's virtio disk (`debug_log`, `hardware_authority`); exits with 0 if every
/// rule held.
#[cfg(feature = "ktest")]
pub static TEST_HW_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_HW_RULES_ELF"));

/// Test fixture (`user/testprogs`): exercises `sumi-rt`'s heap and address allocator
/// (`debug_log`, `job` and `elf`, its own image, for the child it starts in a small job);
/// exits with 0 if every rule held.
#[cfg(feature = "ktest")]
pub static TEST_HEAP_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_HEAP_RULES_ELF"));

/// Test fixture (`user/testprogs`): exercises `sumi_rt::call` between two of its threads
/// (`debug_log`); exits with 0 if every rule held.
#[cfg(feature = "ktest")]
pub static TEST_CALL_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_CALL_RULES_ELF"));

/// Test fixture (`user/testprogs`): the copy-cost measurement (spec §6.4), writing to the
/// framebuffer it claims (`debug_log`, `framebuffer`); exits with 0 if every copy's CRC
/// matched.
#[cfg(feature = "ktest")]
pub static TEST_BLIT_COST_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_BLIT_COST_ELF"));

/// Test fixture (`user/testprogs`): exercises the system log through `log_write`, log readers
/// and `log_read` (`debug_log`, `log_source`); exits with 0 if every rule held.
#[cfg(feature = "ktest")]
pub static TEST_LOG_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_LOG_RULES_ELF"));

/// Test fixture (`user/testprogs`): exercises the claim of the screen (`debug_log`,
/// `framebuffer`); exits with 0 if every rule held.
#[cfg(feature = "ktest")]
pub static TEST_FB_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_FB_RULES_ELF"));

/// Test fixture (`user/testprogs`): exercises streams through the system calls (`debug_log`);
/// exits with 0 if every rule held.
#[cfg(feature = "ktest")]
pub static TEST_STREAM_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_STREAM_RULES_ELF"));

/// Test fixture (`user/testprogs`): writes 1000 bytes of `a` or `b` to the stream end passed as
/// that name, after a message on `go` if it has one; exits with 0 once they are written.
#[cfg(feature = "ktest")]
pub static TEST_STREAMWRITER_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_STREAMWRITER_ELF"));

/// Test fixture (`user/testprogs`): exercises job suspend tokens through the system calls
/// (`debug_log`, `job`, `elf`: `counter`); exits with 0 if every rule held.
#[cfg(feature = "ktest")]
pub static TEST_SUSPEND_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_SUSPEND_RULES_ELF"));

/// Test fixture (`user/testprogs`): adds 1 to the first `u64` of the memory object passed as
/// `counter` forever, without a system call; with a `port`, only after a packet arrives there.
#[cfg(feature = "ktest")]
pub static TEST_COUNTER_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_COUNTER_ELF"));

/// Test fixture (`user/testprogs`): suspends the job passed as `job`, logs `holding the token`
/// and waits forever.
#[cfg(feature = "ktest")]
pub static TEST_SUSPENDER_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_SUSPENDER_ELF"));

/// The namespace service (`user/nsd`, also `bin/nsd` in the ramdisk), for `ns_end_to_end`.
#[cfg(feature = "ktest")]
pub static NSD_ELF: &[u8] = include_bytes!(env!("SUMI_NSD_ELF"));

/// Test fixture (`user/testprogs`): checks `nsd` end to end over its admin connection
/// (`debug_log`, `admin`); exits with 0 if every check held.
#[cfg(feature = "ktest")]
pub static TEST_NS_RULES_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_NS_RULES_ELF"));

/// Test fixture (`user/testprogs`): serves `hello` as `nsd`'s `/boot` (`debug_log`,
/// `outgoing`); never exits on its own.
#[cfg(feature = "ktest")]
pub static TEST_NS_BOOTSTUB_ELF: &[u8] = include_bytes!(env!("SUMI_TEST_NS_BOOTSTUB_ELF"));

/// The rights of init's `initrd` handle (spec §8.2): it can read, map and pass the ramdisk on,
/// never write it.
pub const INITRD_RIGHTS: u32 = rights::READ | rights::MAP | rights::DUPLICATE | rights::TRANSFER;

/// The ramdisk module's path ends in this.
const INITRD_SUFFIX: &str = "/sumi.initrd";

/// The bytes of the ramdisk module, the one whose path ends in `/sumi.initrd`, if the
/// bootloader loaded it.
pub fn initrd_module() -> Option<&'static [u8]> {
    boot::modules()
        .find(|m| m.path.ends_with(INITRD_SUFFIX))
        .map(|m| m.bytes)
}

/// The initial ramdisk (spec §8.1): a memory object over the module's own frames, in place
/// and frozen (`MemoryObject::over_module`: nothing is copied and no job pays a frame for
/// it; phase 7.8), for init's `initrd` handle, and the archive over the module's bytes, which
/// the kernel reads in place. Panics if the bootloader loaded no ramdisk, or its memory does
/// not start on a page boundary: a boot failure, not a user-reachable path.
pub fn initrd() -> (Arc<MemoryObject>, Archive<'static>) {
    let bytes = initrd_module().unwrap_or_else(|| panic!("no initrd module"));
    (MemoryObject::over_module(bytes), Archive::new(bytes))
}

/// What init is started with (ruling R4, spec §8.2): its bootstrap handles, and their names
/// (each followed by a NUL). They are `debug_log`, `root_job` (with [`APP_JOB_RIGHTS`]),
/// `identity_authority`, `hardware_authority`, `code_authority` (with
/// [`CODE_AUTHORITY_RIGHTS`], phase 7.8: init passes it only to direct children granted
/// `code_authority`), `initrd` (the ramdisk's memory object `initrd`, with
/// [`INITRD_RIGHTS`]; no handle here has `EXECUTE` since the system image retired, phase 10
/// stage 4), `log_source` (the system log's source, with `LOG_SOURCE_RIGHTS`: init
/// passes it only to direct children granted `log_source`), `power_authority` (with
/// POWER_AUTHORITY_RIGHTS, held only by init), `clock_authority` (with
/// [`CLOCK_AUTHORITY_RIGHTS`]: init passes it on to the one service that sets the wall clock),
/// `framebuffer` (with `FRAMEBUFFER_RIGHTS`, only if the kernel kept a framebuffer: init passes
/// it only to direct children granted `framebuffer`, the display manager), then
/// `debug_authority` only if SIP is off (see [`authority`]).
pub fn init_bootstrap(initrd: Arc<MemoryObject>) -> (Vec<(Object, u32)>, Vec<u8>) {
    let mut handles = alloc::vec![
        (Object::DebugLog, DEBUG_LOG_RIGHTS),
        // `APP`: init starts `nsd` and the supervisors as apps of their own (hardening §4.6).
        (Object::Job(LiveJob::new(Job::root())), APP_JOB_RIGHTS),
        (
            Object::IdentityAuthority(authority::identity_authority()),
            IDENTITY_AUTHORITY_RIGHTS,
        ),
        (
            Object::HardwareAuthority(authority::hardware_authority()),
            HARDWARE_AUTHORITY_RIGHTS,
        ),
        (
            Object::CodeAuthority(authority::code_authority()),
            CODE_AUTHORITY_RIGHTS,
        ),
        (Object::Memory(initrd), INITRD_RIGHTS),
        (Object::LogSource(log::log_source()), LOG_SOURCE_RIGHTS),
        (
            Object::PowerAuthority(authority::power_authority()),
            POWER_AUTHORITY_RIGHTS,
        ),
        (
            Object::ClockAuthority(authority::clock_authority()),
            CLOCK_AUTHORITY_RIGHTS,
        ),
    ];
    let mut names = b"debug_log\0root_job\0identity_authority\0hardware_authority\0\
        code_authority\0initrd\0log_source\0power_authority\0clock_authority\0"
        .to_vec();
    // Give the clock service a read-only boot epoch. The common monotonic
    // clock supplies elapsed time, including time across driver restarts.
    #[cfg(target_arch = "aarch64")]
    if let Some(epoch) = boot::firmware_time() {
        let time = MemoryObject::create(&Job::root(), 4096).expect("firmware time");
        time.write(0, &epoch.to_le_bytes()).unwrap();
        time.freeze().unwrap();
        handles.push((
            Object::Memory(time),
            rights::READ | rights::DUPLICATE | rights::TRANSFER,
        ));
        names.extend_from_slice(b"boot_time\0");
    }
    if let Some(fb) = framebuffer::framebuffer() {
        handles.push((Object::Framebuffer(fb), FRAMEBUFFER_RIGHTS));
        names.extend_from_slice(if crate::klog::graphical_boot() {
            b"graphical-fb\0"
        } else {
            b"framebuffer\0"
        });
    }
    if let Some(debug) = authority::debug_authority() {
        handles.push((Object::DebugAuthority(debug), DEBUG_AUTHORITY_RIGHTS));
        names.extend_from_slice(b"debug_authority\0");
    }
    (handles, names)
}

/// Hooks for kernel tests into what no system call allows (ktest builds only).
#[cfg(feature = "ktest")]
pub mod test_hooks {
    use alloc::sync::Arc;
    use alloc::vec::Vec;

    use sumi_abi::{
        CLOCK_AUTHORITY_RIGHTS, CODE_AUTHORITY_RIGHTS, Error, HARDWARE_AUTHORITY_RIGHTS, Handle,
        POWER_AUTHORITY_RIGHTS, VMO_FROZEN_RIGHTS, rights,
    };

    use crate::object::job::Job;
    use crate::object::memory::MemoryObject;
    use crate::object::{Object, authority};
    use crate::user::process::Process;

    /// The rights of a [`code_file`] handed to a test program as `init` hands out its
    /// programs (phase 7.8 Task 4): [`VMO_FROZEN_RIGHTS`] without `MAP`, so `spawn` takes it
    /// (it has `EXECUTE`) and the loader copies every page, as before.
    pub const COPIED_CODE_RIGHTS: u32 = VMO_FROZEN_RIGHTS & !rights::MAP;

    /// `elf` in a memory object charged to `job` and frozen, as `vmo_freeze` freezes one:
    /// what a test gives a program that starts `elf` through the system call, which runs
    /// only objects handed over as code (phase 7.8 Task 4, invariant M6). Hand it with
    /// [`COPIED_CODE_RIGHTS`] (copied) or `VMO_FROZEN_RIGHTS` (shared).
    pub fn code_file(job: &Arc<Job>, elf: &[u8]) -> Arc<MemoryObject> {
        let vmo = MemoryObject::create(job, elf.len() as u64).expect("room for the image");
        vmo.write(0, elf).expect("in range");
        vmo.freeze().expect("a new object freezes");
        vmo
    }

    /// `elf` as a file that names a run-time linker: its first program header that is no
    /// segment (`PT_PHDR` in what Sumi's linker scripts make, which nothing at run time
    /// reads) turned into a `PT_INTERP` header. The kernel reads only that there is one.
    pub fn naming_a_linker(elf: &[u8]) -> Vec<u8> {
        let mut elf = elf.to_vec();
        let phoff = u64::from_le_bytes(elf[32..40].try_into().expect("8 bytes")) as usize;
        let phnum = usize::from(u16::from_le_bytes([elf[56], elf[57]]));
        let header = (0..phnum)
            .map(|i| phoff + 56 * i)
            .find(|&p| u32::from_le_bytes(elf[p..p + 4].try_into().expect("4 bytes")) != 1)
            .expect("a header that is no PT_LOAD");
        elf[header..header + 4].copy_from_slice(&3u32.to_le_bytes());
        assert!(
            sumi_elf::parse(&elf).is_ok_and(|image| image.interp),
            "the patched header"
        );
        elf
    }

    /// `elf` as a file of an image, as a file server hands out a file cut from one bigger
    /// object it holds (the system image's file service did, phase 7.7): a slice (the file's whole pages) of an object charged to `holder` that holds it from
    /// its page `skip` on, among other bytes (`0xee`) before and after. The object and the
    /// slice.
    pub fn image_file(
        holder: &Arc<Job>,
        elf: &[u8],
        skip: u64,
    ) -> (Arc<MemoryObject>, Arc<MemoryObject>) {
        let pages = (elf.len() as u64).div_ceil(4096);
        let image = MemoryObject::create(holder, (skip + pages + 1) * 4096).expect("room");
        for page in 0..skip + pages + 1 {
            image.write(page * 4096, &[0xee; 4096]).expect("in range");
        }
        // The file ends in zeros up to its last page's end, as in a tar archive.
        image
            .write(skip * 4096, &alloc::vec![0u8; (pages * 4096) as usize])
            .expect("in range");
        image.write(skip * 4096, elf).expect("in range");
        let file = image
            .slice(holder, skip * 4096, pages * 4096)
            .expect("room for the slice");
        (image, file)
    }

    /// The hardware authority, with the rights init gets, for a test program's bootstrap.
    pub fn hardware_authority() -> (Object, u32) {
        (
            Object::HardwareAuthority(authority::hardware_authority()),
            HARDWARE_AUTHORITY_RIGHTS,
        )
    }

    /// The code authority, with the rights init gets, for a test program's bootstrap.
    pub fn code_authority() -> (Object, u32) {
        (
            Object::CodeAuthority(authority::code_authority()),
            CODE_AUTHORITY_RIGHTS,
        )
    }

    /// The power authority, with the rights init gets ([`POWER_AUTHORITY_RIGHTS`]), for a
    /// test's handle table.
    pub fn power_authority() -> (Object, u32) {
        (
            Object::PowerAuthority(authority::power_authority()),
            POWER_AUTHORITY_RIGHTS,
        )
    }

    /// The clock authority, with the rights init gets ([`CLOCK_AUTHORITY_RIGHTS`]), for a
    /// test's handle table.
    pub fn clock_authority() -> (Object, u32) {
        (
            Object::ClockAuthority(authority::clock_authority()),
            CLOCK_AUTHORITY_RIGHTS,
        )
    }

    /// Adds `EXECUTE` to the memory-object handle `handle` of `process`, which nothing in this
    /// phase hands out (spec §8.3): so the tests can reach W^X across mappings. `BadHandle` if
    /// `handle` names nothing there, `WrongType` if it names no memory object.
    pub fn grant_execute(process: &Process, handle: Handle) -> Result<(), Error> {
        process
            .handles
            .lock()
            .grant(handle, rights::EXECUTE, |object| {
                matches!(object, Object::Memory(_))
            })
    }
}

/// The next process id; ids start at 1 and are never reused during a boot.
static NEXT_PID: AtomicU64 = AtomicU64::new(1);

/// A fresh process id, never handed out before.
pub fn next_pid() -> u64 {
    NEXT_PID.fetch_add(1, Ordering::Relaxed)
}

#[cfg(feature = "ktest")]
pub(crate) mod tests {
    use sumi_abi::{
        Error, Handle, SIG_EXITED, SIG_PEER_CLOSED, SIG_READABLE, SYS_DEBUG_WRITE, SYS_EXIT,
        SYS_YIELD, rights,
    };

    use alloc::sync::Arc;

    use crate::arch::vm::{PhysAddr,VirtAddr,PageTableFlags};
    use super::*;
    use crate::boot;
    use crate::ktest::ktest;
    use crate::mm::pmm;
    use crate::mm::vmm::AddressSpace;
    use crate::object::channel::{End, Message};
    use crate::object::handle::HandleTable;
    use crate::object::job::{Job, SuspendToken};
    use crate::object::memory::{self, MemoryObject};
    use crate::object::wait::{self, Waitable};
    use crate::object::{JOB_RIGHTS, Object, channel, debug_log_initial, stream};
    use crate::sched::ExitStatus::{self, Exited, Killed};
    use crate::user::identity::Identity;
    use crate::user::process::{Process, run_program, spawn_with_log};
    use crate::user::syscalls::SYS_TEST_IRQ_ENABLED;
    use crate::{sched, time};

    mod freeze;
    mod modules;
    mod procinfo;
    mod ranges;
    mod slices;

    /// How long a test sleeps between looks at a program it waits for. It sleeps rather than
    /// yields: its kernel level would keep the CPU from the program's user level.
    const NAP_NS: u64 = 1_000_000;

    /// Where the test programs below are copied, and a user-readable data page after them.
    const CODE: u64 = 0x40_0000;

    fn fault_address(address: u64) -> alloc::string::String {
        let reg = if cfg!(target_arch = "aarch64") {
            "far"
        } else {
            "cr2"
        };
        alloc::format!(", {reg} {address:#x}\n")
    }
    const FLAG: u64 = 0x40_1000;
    const STACK_TOP: u64 = 0x40_3000;

    // Tiny ring-3 programs: assembled into kernel rodata (never executed there), copied to CODE
    // and entered there. They use no stack and only absolute addresses.
    #[cfg(target_arch = "aarch64")]
    core::arch::global_asm!(include_str!("../arch/aarch64/test_programs.S"),
        flag = const FLAG,
        stack = const STACK_TOP - 0x1000,
        exit = const SYS_EXIT,
        yield_ = const SYS_YIELD,
        write = const SYS_DEBUG_WRITE,
        chan_write = const sumi_abi::SYS_CHANNEL_WRITE,
        chan_read = const sumi_abi::SYS_CHANNEL_READ,
        read_memory = const sumi_abi::SYS_PROCESS_READ_MEMORY,
        job_kill = const sumi_abi::SYS_JOB_KILL,
        job_suspend = const sumi_abi::SYS_JOB_SUSPEND,
        futex_wait = const sumi_abi::SYS_FUTEX_WAIT,
        vmo_create = const sumi_abi::SYS_VMO_CREATE,
        vmo_map = const sumi_abi::SYS_VMO_MAP,
        vmo_unmap = const sumi_abi::SYS_VMO_UNMAP,
        map_write = const sumi_abi::MAP_WRITE,
        vmo_addr = const VMO_ADDR,
        access_denied = const Error::AccessDenied as i64,
        watch_max = const WATCH_MAX,
        loop_max = const VMO_LOOP_MAX,
        preserve_max = const PRESERVE_ROUNDS_MAX,
        irq = const SYS_TEST_IRQ_ENABLED,
        max_writes = const LONG_WRITE_MAX,
    );

    #[cfg(target_arch = "x86_64")]
    core::arch::global_asm!(
        ".pushsection .rodata.sumi_user_tests, \"a\"",
        // Spins until the kernel sets the byte at FLAG, then exits with 7.
        "sumi_user_spin:",
        "1: cmp byte ptr [{flag}], 0",
        "   je 1b",
        "   mov eax, {exit}",
        "   mov edi, 7",
        "   syscall",
        "   ud2",
        "sumi_user_spin_end:",
        // Checks the system call ABI; exits with 0, or with the number of the failed check.
        "sumi_user_abi:",
        "   mov rdi, 0x11",
        "   mov rsi, 0x12",
        "   mov rdx, 0x13",
        "   mov r10, 0x14",
        "   mov r8, 0x15",
        "   mov r9, 0x16",
        "   mov rbx, 0x17",
        "   mov rbp, 0x18",
        "   mov r12, 0x19",
        "   mov r13, 0x1a",
        "   mov r14, 0x1b",
        "   mov r15, 0x1c",
        "   mov eax, {yield_}",
        "   syscall",
        "   mov ecx, 1",
        "   test rax, rax",
        "   jnz 9f",
        "   mov ecx, 2",
        "   cmp rdi, 0x11",
        "   jne 9f",
        "   cmp rsi, 0x12",
        "   jne 9f",
        "   cmp rdx, 0x13",
        "   jne 9f",
        "   cmp r10, 0x14",
        "   jne 9f",
        "   cmp r8, 0x15",
        "   jne 9f",
        "   cmp r9, 0x16",
        "   jne 9f",
        "   mov ecx, 3",
        "   cmp rbx, 0x17",
        "   jne 9f",
        "   cmp rbp, 0x18",
        "   jne 9f",
        "   cmp r12, 0x19",
        "   jne 9f",
        "   cmp r13, 0x1a",
        "   jne 9f",
        "   cmp r14, 0x1b",
        "   jne 9f",
        "   cmp r15, 0x1c",
        "   jne 9f",
        // Unknown call number → BadSyscall (-1).
        "   mov eax, 999",
        "   syscall",
        "   mov ecx, 4",
        "   cmp rax, -1",
        "   jne 9f",
        // A kernel pointer → Fault (-2).
        "   mov eax, {write}",
        "   mov edi, 1",
        "   movabs rsi, 0xffff800000000000",
        "   mov edx, 8",
        "   syscall",
        "   mov ecx, 5",
        "   cmp rax, -2",
        "   jne 9f",
        // Too long → Invalid (-3).
        "   mov eax, {write}",
        "   mov edi, 1",
        "   mov esi, {flag}",
        "   mov edx, 4097",
        "   syscall",
        "   mov ecx, 6",
        "   cmp rax, -3",
        "   jne 9f",
        // Readable user memory (the kernel put "abi ok" at FLAG) → len.
        "   mov eax, {write}",
        "   mov edi, 1",
        "   mov esi, {flag}",
        "   mov edx, 6",
        "   syscall",
        "   mov ecx, 7",
        "   cmp rax, 6",
        "   jne 9f",
        "   xor ecx, ecx",
        "9: mov eax, {exit}",
        "   mov edi, ecx",
        "   syscall",
        "   ud2",
        "sumi_user_abi_end:",
        // Logs the bytes at FLAG + 8 (their count is the quadword at FLAG); exits with the
        // result of `debug_write`.
        "sumi_user_write:",
        "   mov eax, {write}",
        "   mov edi, 1",
        "   mov esi, {flag} + 8",
        "   mov rdx, qword ptr [{flag}]",
        "   syscall",
        "   mov rdi, rax",
        "   mov eax, {exit}",
        "   syscall",
        "   ud2",
        "sumi_user_write_end:",
        // Sets RFLAGS.AC, NT and TF, makes a system call, and exits with the bits among AC,
        // NT, TF and IF that `sysretq` did not leave as expected (AC, NT and TF clear, IF set).
        // `syscall` directly follows the `popfq` that sets TF: TF takes effect after the next
        // instruction, and `syscall` masks it (SFMASK), so no single-step trap is taken. Had
        // `sysretq` restored TF, the instruction after it would raise #DB and kill the thread.
        "sumi_user_rflags:",
        "   mov eax, {yield_}",
        "   pushfq",
        "   or qword ptr [rsp], {ac_nt_tf}",
        "   popfq",
        "   syscall",
        "   pushfq",
        "   pop rdi",
        "   and rdi, {ac_nt_tf_if}",
        "   xor rdi, {if_}",
        "   mov eax, {exit}",
        "   syscall",
        "   ud2",
        "sumi_user_rflags_end:",
        // Exits with -142.
        "sumi_user_exit_neg:",
        "   mov eax, {exit}",
        "   mov rdi, -142",
        "   syscall",
        "   ud2",
        "sumi_user_exit_neg_end:",
        // Exceptions in ring 3: #UD and, for a privileged instruction, #GP.
        "sumi_user_ud2:",
        "   ud2",
        "sumi_user_ud2_end:",
        "sumi_user_hlt:",
        "   hlt",
        "sumi_user_hlt_end:",
        // #DE: divides by zero.
        "sumi_user_div0:",
        "   xor ecx, ecx",
        "   div ecx",
        "sumi_user_div0_end:",
        // `int3` from ring 3 is #GP: every IDT gate has DPL 0.
        "sumi_user_int3:",
        "   int3",
        "sumi_user_int3_end:",
        // Exits with the result of the test-only system call that reports whether the system
        // call body ran with interrupts enabled.
        "sumi_user_irq:",
        "   mov eax, {irq}",
        "   syscall",
        "   mov rdi, rax",
        "   mov eax, {exit}",
        "   syscall",
        "   ud2",
        "sumi_user_irq_end:",
        // Fills its stack page with 0x01 and logs the whole page with `debug_write`, again
        // and again, until the kernel sets the byte at FLAG or LONG_WRITE_MAX writes are done.
        // Exits with the number of writes, or with -1 if one did not return 4096.
        "sumi_user_long_write:",
        "   mov edi, {stack}",
        "   mov ecx, 4096",
        "   mov al, 1",
        "   rep stosb",
        "   xor ebx, ebx",
        "1: mov eax, {write}",
        "   mov edi, 1",
        "   mov esi, {stack}",
        "   mov edx, 4096",
        "   syscall",
        "   cmp rax, 4096",
        "   jne 8f",
        "   inc ebx",
        "   cmp ebx, {max_writes}",
        "   jae 2f",
        "   cmp byte ptr [{flag}], 0",
        "   je 1b",
        "2: mov edi, ebx",
        "   jmp 9f",
        "8: mov rdi, -1",
        "9: mov eax, {exit}",
        "   syscall",
        "   ud2",
        "sumi_user_long_write_end:",
        // Writes an empty message on Handle(2); exits with the result.
        "sumi_user_chan_send:",
        "   mov eax, {chan_write}",
        "   mov edi, 2",
        "   xor esi, esi",
        "   xor edx, edx",
        "   xor r10d, r10d",
        "   xor r8d, r8d",
        "   syscall",
        "   mov rdi, rax",
        "   mov eax, {exit}",
        "   syscall",
        "   ud2",
        "sumi_user_chan_send_end:",
        // Creates a one-page memory object, maps it writable at VMO_ADDR, writes to it and
        // logs the 6 bytes at FLAG; then unmaps it and writes to it again, which must kill it
        // with #PF. Exits with the number of the step that failed, or 4 if it was not killed.
        "sumi_user_vmo_unmap_touch:",
        "   mov eax, {vmo_create}",
        "   mov edi, 4096",
        "   syscall",
        "   mov ecx, 1",
        "   test rax, rax",
        "   js 9f",
        "   mov rdi, rax",
        "   mov esi, {vmo_addr}",
        "   mov edx, {map_write}",
        "   mov eax, {vmo_map}",
        "   syscall",
        "   mov ecx, 2",
        "   cmp rax, {vmo_addr}",
        "   jne 9f",
        "   mov byte ptr [{vmo_addr}], 1",
        "   mov eax, {write}",
        "   mov edi, 1",
        "   mov esi, {flag}",
        "   mov edx, 6",
        "   syscall",
        "   mov eax, {vmo_unmap}",
        "   mov edi, {vmo_addr}",
        "   syscall",
        "   mov ecx, 3",
        "   test rax, rax",
        "   jnz 9f",
        "   mov byte ptr [{vmo_addr}], 2",
        "   mov ecx, 4",
        "9: mov eax, {exit}",
        "   mov edi, ecx",
        "   syscall",
        "   ud2",
        "sumi_user_vmo_unmap_touch_end:",
        // Creates a four-page memory object, maps it writable at VMO_ADDR and read-only after
        // that, touches its first and last page, and exits with 0 without unmapping or closing
        // anything; or exits with the number of the step that failed.
        "sumi_user_vmo_map_exit:",
        "   mov eax, {vmo_create}",
        "   mov edi, 4 * 4096",
        "   syscall",
        "   mov ecx, 1",
        "   test rax, rax",
        "   js 9f",
        "   mov rbx, rax",
        "   mov rdi, rbx",
        "   mov esi, {vmo_addr}",
        "   mov edx, {map_write}",
        "   mov eax, {vmo_map}",
        "   syscall",
        "   mov ecx, 2",
        "   cmp rax, {vmo_addr}",
        "   jne 9f",
        "   mov rdi, rbx",
        "   mov esi, {vmo_addr} + 4 * 4096",
        "   xor edx, edx",
        "   mov eax, {vmo_map}",
        "   syscall",
        "   mov ecx, 3",
        "   cmp rax, {vmo_addr} + 4 * 4096",
        "   jne 9f",
        "   mov byte ptr [{vmo_addr}], 1",
        "   mov byte ptr [{vmo_addr} + 4 * 4096 - 1], 2",
        "   mov ecx, 4",
        "   cmp byte ptr [{vmo_addr} + 8 * 4096 - 1], 2",
        "   jne 9f",
        "   xor ecx, ecx",
        "9: mov eax, {exit}",
        "   mov edi, ecx",
        "   syscall",
        "   ud2",
        "sumi_user_vmo_map_exit_end:",
        // Maps the memory object Handle(2) writable at VMO_ADDR and increments the quadword
        // there until the kernel sets the byte at FLAG; exits with 0, or 1 if the map failed.
        "sumi_user_vmo_counter:",
        "   mov edi, 2",
        "   mov esi, {vmo_addr}",
        "   mov edx, {map_write}",
        "   mov eax, {vmo_map}",
        "   syscall",
        "   mov edi, 1",
        "   cmp rax, {vmo_addr}",
        "   jne 9f",
        "1: inc qword ptr [{vmo_addr}]",
        "   cmp byte ptr [{flag}], 0",
        "   je 1b",
        "   xor edi, edi",
        "9: mov eax, {exit}",
        "   syscall",
        "   ud2",
        "sumi_user_vmo_counter_end:",
        // Maps the memory object Handle(2) read-only at VMO_ADDR (exits with 1 if that fails,
        // 2 unless mapping it writable is AccessDenied), yields until the quadword there grows
        // (exits with 3 if it never does), logs the 13 bytes at FLAG, then writes to it, which
        // must kill it with #PF (exits with 4 if not).
        "sumi_user_vmo_watcher:",
        "   mov edi, 2",
        "   mov esi, {vmo_addr}",
        "   xor edx, edx",
        "   mov eax, {vmo_map}",
        "   syscall",
        "   mov edi, 1",
        "   cmp rax, {vmo_addr}",
        "   jne 9f",
        "   mov edi, 2",
        "   mov esi, {vmo_addr} + 0x100000",
        "   mov edx, {map_write}",
        "   mov eax, {vmo_map}",
        "   syscall",
        "   mov edi, 2",
        "   cmp rax, {access_denied}",
        "   jne 9f",
        "   mov rbx, qword ptr [{vmo_addr}]",
        "   mov r12d, {watch_max}",
        "1: mov eax, {yield_}",
        "   syscall",
        "   cmp qword ptr [{vmo_addr}], rbx",
        "   ja 2f",
        "   dec r12d",
        "   jnz 1b",
        "   mov edi, 3",
        "   jmp 9f",
        "2: mov eax, {write}",
        "   mov edi, 1",
        "   mov esi, {flag}",
        "   mov edx, 13",
        "   syscall",
        "   mov qword ptr [{vmo_addr}], 0",
        "   mov edi, 4",
        "9: mov eax, {exit}",
        "   syscall",
        "   ud2",
        "sumi_user_vmo_watcher_end:",
        // Creates a memory object of the size in the quadword at FLAG, then maps it writable at
        // VMO_ADDR and unmaps it again and again, until the kernel sets the byte at FLAG + 8
        // or VMO_LOOP_MAX rounds are done. Exits with the number of rounds, or -1 if a call
        // failed.
        "sumi_user_vmo_map_loop:",
        "   mov eax, {vmo_create}",
        "   mov rdi, qword ptr [{flag}]",
        "   syscall",
        "   test rax, rax",
        "   js 8f",
        "   mov rbx, rax",
        "   xor r12d, r12d",
        "1: mov rdi, rbx",
        "   mov esi, {vmo_addr}",
        "   mov edx, {map_write}",
        "   mov eax, {vmo_map}",
        "   syscall",
        "   cmp rax, {vmo_addr}",
        "   jne 8f",
        "   mov eax, {vmo_unmap}",
        "   mov edi, {vmo_addr}",
        "   syscall",
        "   test rax, rax",
        "   jnz 8f",
        "   inc r12d",
        "   cmp r12d, {loop_max}",
        "   jae 2f",
        "   cmp byte ptr [{flag} + 8], 0",
        "   je 1b",
        "2: mov edi, r12d",
        "   jmp 9f",
        "8: mov rdi, -1",
        "9: mov eax, {exit}",
        "   syscall",
        "   ud2",
        "sumi_user_vmo_map_loop_end:",
        // Two of these run at once, each preempted in its system calls (T1). Creates a memory
        // object of the size in the quadword at FLAG + 16, then maps and unmaps it again and
        // again until the kernel sets the byte at FLAG + 8, or PRESERVE_ROUNDS_MAX rounds are
        // done. Before each call it fills rbx, rbp, r12-r15, r10, r8 and r9 with patterns from
        // the seed at FLAG, and checks after it that they, and the argument registers, are
        // unchanged. Exits with 0; -1 if a call failed; -2 if a register changed.
        "sumi_user_preserve:",
        "   mov eax, {vmo_create}",
        "   mov rdi, qword ptr [{flag} + 16]",
        "   syscall",
        "   test rax, rax",
        "   js 8f",
        "   mov qword ptr [{stack}], rax",
        "   mov qword ptr [{stack} + 8], 0",
        "1: call 5f",
        "   mov rdi, qword ptr [{stack}]",
        "   mov esi, {vmo_addr}",
        "   mov edx, {map_write}",
        "   mov eax, {vmo_map}",
        "   syscall",
        "   cmp rax, {vmo_addr}",
        "   jne 8f",
        "   call 7f",
        "   cmp rdi, qword ptr [{stack}]",
        "   jne 6f",
        "   cmp rsi, {vmo_addr}",
        "   jne 6f",
        "   cmp rdx, {map_write}",
        "   jne 6f",
        "   call 5f",
        "   mov edi, {vmo_addr}",
        "   mov eax, {vmo_unmap}",
        "   syscall",
        "   test rax, rax",
        "   jnz 8f",
        "   call 7f",
        "   cmp rdi, {vmo_addr}",
        "   jne 6f",
        "   inc qword ptr [{stack} + 8]",
        "   cmp qword ptr [{stack} + 8], {preserve_max}",
        "   jae 2f",
        "   cmp byte ptr [{flag} + 8], 0",
        "   je 1b",
        "2: xor edi, edi",
        "   jmp 9f",
        // Fills the registers from the seed.
        "5: mov r15, qword ptr [{flag}]",
        "   lea rbx, [r15 + 1]",
        "   lea rbp, [r15 + 2]",
        "   lea r12, [r15 + 3]",
        "   lea r13, [r15 + 4]",
        "   lea r14, [r15 + 5]",
        "   lea r10, [r15 + 6]",
        "   lea r8, [r15 + 7]",
        "   lea r9, [r15 + 8]",
        "   ret",
        // Checks them (rcx is free: `syscall` clobbers it).
        "7: cmp r15, qword ptr [{flag}]",
        "   jne 6f",
        "   lea rcx, [r15 + 1]",
        "   cmp rbx, rcx",
        "   jne 6f",
        "   lea rcx, [r15 + 2]",
        "   cmp rbp, rcx",
        "   jne 6f",
        "   lea rcx, [r15 + 3]",
        "   cmp r12, rcx",
        "   jne 6f",
        "   lea rcx, [r15 + 4]",
        "   cmp r13, rcx",
        "   jne 6f",
        "   lea rcx, [r15 + 5]",
        "   cmp r14, rcx",
        "   jne 6f",
        "   lea rcx, [r15 + 6]",
        "   cmp r10, rcx",
        "   jne 6f",
        "   lea rcx, [r15 + 7]",
        "   cmp r8, rcx",
        "   jne 6f",
        "   lea rcx, [r15 + 8]",
        "   cmp r9, rcx",
        "   jne 6f",
        "   ret",
        "6: mov rdi, -2",
        "   jmp 9f",
        "8: mov rdi, -1",
        "9: mov eax, {exit}",
        "   syscall",
        "   ud2",
        "sumi_user_preserve_end:",
        // Reads the message queued for Handle(2), a channel end, into its stack page: at most
        // 64 bytes, no handles, the info after them. Exits with the result of `channel_read`.
        "sumi_user_chan_read:",
        "   mov eax, {chan_read}",
        "   mov edi, 2",
        "   mov esi, {stack}",
        "   mov edx, 64",
        "   mov r10d, {stack} + 64",
        "   xor r8d, r8d",
        "   mov r9d, {stack} + 128",
        "   syscall",
        "   mov rdi, rax",
        "   mov eax, {exit}",
        "   syscall",
        "   ud2",
        "sumi_user_chan_read_end:",
        // Reads the bytes of the process Handle(2) at the address in FLAG's first 8 bytes, as
        // many as its next 8 say (at most a page), into its own stack page. Exits with the
        // result of `process_read_memory`.
        "sumi_user_read_memory:",
        "   mov eax, {read_memory}",
        "   mov edi, 2",
        "   mov rsi, [{flag}]",
        "   mov edx, {stack}",
        "   mov r10, [{flag} + 8]",
        "   syscall",
        "   mov rdi, rax",
        "   mov eax, {exit}",
        "   syscall",
        "   ud2",
        "sumi_user_read_memory_end:",
        // Calls `job_kill` on Handle(2) and exits with its result.
        "sumi_user_job_kill:",
        "   mov eax, {job_kill}",
        "   mov edi, 2",
        "   syscall",
        "   mov rdi, rax",
        "   mov eax, {exit}",
        "   syscall",
        "   ud2",
        "sumi_user_job_kill_end:",
        // Calls `job_suspend` on Handle(2) and exits with its result.
        "sumi_user_job_suspend:",
        "   mov eax, {job_suspend}",
        "   mov edi, 2",
        "   syscall",
        "   mov rdi, rax",
        "   mov eax, {exit}",
        "   syscall",
        "   ud2",
        "sumi_user_job_suspend_end:",
        // Waits on the futex at FLAG (which holds 0) with no deadline, again whenever the
        // wait returns: a thread that stays blocked in the kernel until it is killed.
        "sumi_user_park:",
        "1: mov eax, {futex_wait}",
        "   mov edi, {flag}",
        "   xor esi, esi",
        "   mov rdx, -1",
        "   syscall",
        "   jmp 1b",
        "sumi_user_park_end:",
        // Waits on the futex at FLAG (which holds 0) until the deadline in FLAG's second 8
        // bytes, then spins forever: a thread that stays off the CPU until then, and then keeps
        // a core busy until it is killed.
        "sumi_user_wait_then_spin:",
        "   mov eax, {futex_wait}",
        "   mov edi, {flag}",
        "   xor esi, esi",
        "   mov rdx, [{flag} + 8]",
        "   syscall",
        "1: jmp 1b",
        "sumi_user_wait_then_spin_end:",
        ".popsection",
        flag = const FLAG,
        stack = const STACK_TOP - 0x1000,
        exit = const SYS_EXIT,
        yield_ = const SYS_YIELD,
        write = const SYS_DEBUG_WRITE,
        chan_write = const sumi_abi::SYS_CHANNEL_WRITE,
        chan_read = const sumi_abi::SYS_CHANNEL_READ,
        read_memory = const sumi_abi::SYS_PROCESS_READ_MEMORY,
        job_kill = const sumi_abi::SYS_JOB_KILL,
        job_suspend = const sumi_abi::SYS_JOB_SUSPEND,
        futex_wait = const sumi_abi::SYS_FUTEX_WAIT,
        vmo_create = const sumi_abi::SYS_VMO_CREATE,
        vmo_map = const sumi_abi::SYS_VMO_MAP,
        vmo_unmap = const sumi_abi::SYS_VMO_UNMAP,
        map_write = const sumi_abi::MAP_WRITE,
        vmo_addr = const VMO_ADDR,
        access_denied = const Error::AccessDenied as i64,
        watch_max = const WATCH_MAX,
        loop_max = const VMO_LOOP_MAX,
        preserve_max = const PRESERVE_ROUNDS_MAX,
        irq = const SYS_TEST_IRQ_ENABLED,
        max_writes = const LONG_WRITE_MAX,
        ac_nt_tf = const RFLAGS_AC | RFLAGS_NT | RFLAGS_TF,
        ac_nt_tf_if = const RFLAGS_AC | RFLAGS_NT | RFLAGS_TF | RFLAGS_IF,
        if_ = const RFLAGS_IF,
    );

    /// Where the memory-object test programs map their objects.
    const VMO_ADDR: u64 = 0x1000_0000;
    /// How many times `sumi_user_vmo_watcher` yields at most, waiting for the counter.
    const WATCH_MAX: u32 = 1_000_000;
    /// At most this many map/unmap rounds in `large_vmo_map_keeps_ticking`.
    const VMO_LOOP_MAX: i64 = 64;
    /// The object `large_vmo_map_keeps_ticking` maps: 128 MiB, 32768 pages.
    const VMO_LOOP_BYTES: u64 = 128 << 20;

    /// At most this many map/unmap rounds in `preempted_syscalls_keep_registers`.
    const PRESERVE_ROUNDS_MAX: i64 = 100_000;
    /// The object each program in `preempted_syscalls_keep_registers` maps: 16 MiB, 4096
    /// pages, so each call runs long enough to be preempted.
    const PRESERVE_BYTES: u64 = 16 << 20;

    /// At most this many writes in `long_debug_write_keeps_ticking`.
    const LONG_WRITE_MAX: i64 = 64;

    #[cfg(target_arch = "x86_64")]
    const RFLAGS_TF: u64 = 1 << 8;
    #[cfg(target_arch = "x86_64")]
    const RFLAGS_IF: u64 = 1 << 9;
    #[cfg(target_arch = "x86_64")]
    const RFLAGS_NT: u64 = 1 << 14;
    #[cfg(target_arch = "x86_64")]
    const RFLAGS_AC: u64 = 1 << 18;

    unsafe extern "C" {
        static sumi_user_spin: u8;
        static sumi_user_spin_end: u8;
        static sumi_user_abi: u8;
        static sumi_user_abi_end: u8;
        static sumi_user_write: u8;
        static sumi_user_write_end: u8;
        static sumi_user_rflags: u8;
        static sumi_user_rflags_end: u8;
        static sumi_user_exit_neg: u8;
        static sumi_user_exit_neg_end: u8;
        static sumi_user_ud2: u8;
        static sumi_user_ud2_end: u8;
        static sumi_user_hlt: u8;
        static sumi_user_hlt_end: u8;
        static sumi_user_div0: u8;
        static sumi_user_div0_end: u8;
        static sumi_user_int3: u8;
        static sumi_user_int3_end: u8;
        static sumi_user_irq: u8;
        static sumi_user_irq_end: u8;
        static sumi_user_long_write: u8;
        static sumi_user_long_write_end: u8;
        static sumi_user_chan_send: u8;
        static sumi_user_chan_send_end: u8;
        static sumi_user_vmo_unmap_touch: u8;
        static sumi_user_vmo_unmap_touch_end: u8;
        static sumi_user_vmo_map_exit: u8;
        static sumi_user_vmo_map_exit_end: u8;
        static sumi_user_vmo_counter: u8;
        static sumi_user_vmo_counter_end: u8;
        static sumi_user_vmo_watcher: u8;
        static sumi_user_vmo_watcher_end: u8;
        static sumi_user_vmo_map_loop: u8;
        static sumi_user_vmo_map_loop_end: u8;
        static sumi_user_preserve: u8;
        static sumi_user_preserve_end: u8;
        static sumi_user_chan_read: u8;
        static sumi_user_chan_read_end: u8;
        static sumi_user_read_memory: u8;
        static sumi_user_read_memory_end: u8;
        static sumi_user_job_kill: u8;
        static sumi_user_job_kill_end: u8;
        static sumi_user_job_suspend: u8;
        static sumi_user_job_suspend_end: u8;
        static sumi_user_park: u8;
        static sumi_user_park_end: u8;
        static sumi_user_wait_then_spin: u8;
        static sumi_user_wait_then_spin_end: u8;
    }

    fn bytes(start: *const u8, end: *const u8) -> &'static [u8] {
        // SAFETY: both symbols bracket one program in the read-only section above.
        unsafe { core::slice::from_raw_parts(start, end.offset_from(start) as usize) }
    }

    /// Maps a new page holding `contents` (zero-filled after it) at `va`; returns its frame.
    fn map_page(
        space: &mut AddressSpace,
        va: u64,
        contents: &[u8],
        flags: PageTableFlags,
    ) -> PhysAddr {
        assert!(contents.len() <= 4096);
        let frame = space.map_new(VirtAddr::new(va), flags).expect("map");
        let dst = (boot::hhdm_offset() + frame.as_u64()) as *mut u8;
        // SAFETY: the frame was just mapped into `space`, which no thread runs in yet; the
        // HHDM maps all 4096 bytes; `contents` is kernel memory distinct from it.
        unsafe { core::ptr::copy_nonoverlapping(contents.as_ptr(), dst, contents.len()) };
        #[cfg(target_arch = "aarch64")]
        if !flags.contains(PageTableFlags::NO_EXECUTE) {
            crate::arch::vm::sync_code(frame);
        }
        frame
    }

    /// Starts a user thread running `code` at CODE, with a read-only user page at FLAG that
    /// starts with `data` and a one-page stack below STACK_TOP; returns the thread and FLAG's
    /// frame (which the kernel may write through the HHDM).
    fn spawn_code(code: &[u8], data: &[u8]) -> (sched::ThreadId, PhysAddr) {
        let (id, flag, _) = spawn_code_as(code, data, Identity::ROOT, debug_log_initial());
        (id, flag)
    }

    /// [`spawn_code`] with `identity` and the `initial` handles; also returns the pid.
    fn spawn_code_as(
        code: &[u8],
        data: &[u8],
        identity: Identity,
        initial: impl IntoIterator<Item = (Object, u32)>,
    ) -> (sched::ThreadId, PhysAddr, u64) {
        spawn_code_in(&Job::root(), code, data, identity, initial)
    }

    /// [`spawn_code_as`] in `job`.
    fn spawn_code_in(
        job: &Arc<Job>,
        code: &[u8],
        data: &[u8],
        identity: Identity,
        initial: impl IntoIterator<Item = (Object, u32)>,
    ) -> (sched::ThreadId, PhysAddr, u64) {
        let (process, flag) = code_process(job, code, data, identity, initial);
        let id = process::start_thread(&process, CODE, STACK_TOP).expect("a thread");
        (id, flag, process.pid)
    }

    /// Starts a ring-3 process in `job`, as root, that writes one empty message on `end` and
    /// exits with the result; returns its thread and its pid. For other modules' tests of
    /// what the kernel stamps on a message.
    pub(crate) fn spawn_chan_send(job: &Arc<Job>, end: Arc<End>) -> (sched::ThreadId, u64) {
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(
            &raw const sumi_user_chan_send,
            &raw const sumi_user_chan_send_end,
        );
        let [log] = debug_log_initial();
        let initial = [log, (Object::Channel(end), channel::END_RIGHTS)];
        let (id, _, pid) = spawn_code_in(job, code, &[], Identity::ROOT, initial);
        (id, pid)
    }

    /// The process [`spawn_code_in`] starts, not started yet, and FLAG's frame.
    fn code_process(
        job: &Arc<Job>,
        code: &[u8],
        data: &[u8],
        identity: Identity,
        initial: impl IntoIterator<Item = (Object, u32)>,
    ) -> (Arc<Process>, PhysAddr) {
        let job = job.clone();
        let mut space = AddressSpace::new_user(&job).expect("a PML4 frame");
        let user = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
        let nx = PageTableFlags::NO_EXECUTE;
        map_page(&mut space, CODE, code, user);
        let flag = map_page(&mut space, FLAG, data, user | nx);
        let rw = user | nx | PageTableFlags::WRITABLE;
        map_page(&mut space, STACK_TOP - 0x1000, &[], rw);
        let handles = HandleTable::with_initial(&job, initial).expect("room for the handles");
        let slot = Process::reserve(&job).expect("room for a process");
        let process =
            Process::new(slot, "asm-test", identity, space, handles).expect("room for a process");
        (process, flag)
    }

    ktest!(user_thread_is_preempted_and_resumed, {
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(&raw const sumi_user_spin, &raw const sumi_user_spin_end);
        let (id, flag) = spawn_code(code, &[]);
        // The spinner never enters the kernel by itself, so this thread runs again only when
        // the timer preempts it in ring 3 (trap path with swapgs, switch to the kernel address
        // space), and the spinner only gets back to ring 3 through the trap path's iretq.
        let start = time::ticks();
        while time::ticks().saturating_sub(start) < 10 {
            sched::sleep(NAP_NS);
        }
        // SAFETY: the flag frame is mapped in the spinner's space, which it only reads.
        unsafe { ((boot::hhdm_offset() + flag.as_u64()) as *mut u8).write_volatile(1) };
        assert_eq!(sched::join(id), Exited(7));
    });

    ktest!(user_null_deref_is_killed, {
        let mut code = None;
        let log = crate::klog::capture(|| {
            code = Some(run_program(&Job::root(), TEST_FAULT_NULL_ELF, "fault_null"));
        });
        assert_eq!(code, Some(Killed { vector: 14 }), "killed by #PF");
        assert!(
            log.contains("fault_null: killed by #PF page fault at 0x")
                && log.contains(&fault_address(0)),
            "captured log:\n{log}"
        );
        // The kernel is still in a consistent state: a new process runs to completion.
        assert_eq!(
            run_program(&Job::root(), TEST_EXIT_ZERO_ELF, "exit_zero"),
            Exited(0)
        );
    });

    ktest!(killed_process_frees_its_memory, {
        // Warm up (see `loader::tests::user_process_frees_its_memory`).
        let fault_null = || run_program(&Job::root(), TEST_FAULT_NULL_ELF, "fault_null");
        assert_eq!(fault_null(), Killed { vector: 14 });
        let before = pmm::free_frames();
        assert_eq!(fault_null(), Killed { vector: 14 });
        assert_eq!(pmm::free_frames(), before);
    });

    ktest!(user_exceptions_kill_only_their_own_process, {
        // SAFETY: taking the addresses of linker symbols.
        let ud2 = bytes(&raw const sumi_user_ud2, &raw const sumi_user_ud2_end);
        // SAFETY: as above.
        let hlt = bytes(&raw const sumi_user_hlt, &raw const sumi_user_hlt_end);
        // SAFETY: as above.
        let div0 = bytes(&raw const sumi_user_div0, &raw const sumi_user_div0_end);
        // SAFETY: as above.
        let int3 = bytes(&raw const sumi_user_int3, &raw const sumi_user_int3_end);
        // SAFETY: as above.
        let spin = bytes(&raw const sumi_user_spin, &raw const sumi_user_spin_end);
        let mut codes = None;
        let log = crate::klog::capture(|| {
            // A bystander in ring 3, preempted while the others die.
            let (spinner, flag) = spawn_code(spin, &[]);
            let (a, _) = spawn_code(ud2, &[]);
            let (b, _) = spawn_code(hlt, &[]);
            let (c, _) = spawn_code(div0, &[]);
            let (d, _) = spawn_code(int3, &[]);
            codes = Some([a, b, c, d].map(sched::join));
            // SAFETY: the flag frame is mapped in the spinner's space, which it only reads.
            unsafe { ((boot::hhdm_offset() + flag.as_u64()) as *mut u8).write_volatile(1) };
            assert_eq!(sched::join(spinner), Exited(7));
        });
        assert_eq!(
            codes,
            Some(
                (if cfg!(target_arch = "aarch64") {
                    [6, 6, 13, 3]
                } else {
                    [6, 13, 0, 13]
                })
                .map(|vector| Killed { vector })
            ),
            "#UD, #GP, #DE, #GP"
        );
        // The four die in whatever order, and on whichever cores, the scheduler runs them:
        // compare their lines as a multiset (ruling R25), leaving out anything another core
        // logged meanwhile.
        let mut lines: Vec<&str> = log
            .lines()
            .filter(|l| l.starts_with("user asm-test"))
            .collect();
        lines.sort_unstable();
        #[cfg(target_arch = "aarch64")]
        {
            assert_eq!(lines.len(), 4);
            for (vector, count) in [
                ("#UND undefined instruction", 2),
                ("#ALIGN alignment fault", 1),
                ("#BRK breakpoint", 1),
            ] {
                let key = alloc::format!("user asm-test: killed by {vector} at ");
                assert_eq!(lines.iter().filter(|l| l.starts_with(&key)).count(), count);
            }
        }
        #[cfg(target_arch = "x86_64")]
        {
            let mut expected = [
                "user asm-test: killed by #UD invalid opcode at 0x400000",
                "user asm-test: killed by #GP general protection at 0x400000",
                "user asm-test: killed by #DE divide error at 0x400002",
                "user asm-test: killed by #GP general protection at 0x400000",
            ];
            expected.sort_unstable();
            assert_eq!(lines, expected, "captured log:\n{log}");
        }
    });

    ktest!(kill_reaches_a_hand_built_process, {
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(&raw const sumi_user_spin, &raw const sumi_user_spin_end);
        let (spinner, _) =
            code_process(&Job::root(), code, &[], Identity::ROOT, debug_log_initial());
        let id = process::start_thread(&spinner, CODE, STACK_TOP).expect("a thread");
        // Its flag is never set: only the kill ends it.
        spinner.kill();
        assert_eq!(
            sched::join(id),
            Killed {
                vector: sumi_abi::KILL_BY_MANAGE
            }
        );
    });

    ktest!(exit_and_kill_are_distinguishable, {
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(
            &raw const sumi_user_exit_neg,
            &raw const sumi_user_exit_neg_end,
        );
        let (id, _) = spawn_code(code, &[]);
        assert_eq!(sched::join(id), Exited(-142));
        assert_eq!(
            run_program(&Job::root(), TEST_FAULT_NULL_ELF, "fault_null"),
            Killed { vector: 14 }
        );
    });

    ktest!(hostile_pointers_rejected, {
        assert_eq!(
            run_program(&Job::root(), TEST_BAD_PTR_ELF, "bad_ptr"),
            Exited(0),
            "bitmask of the cases not rejected with Fault"
        );
    });

    ktest!(copy_fault_returns_fault, {
        use crate::arch::uaccess;
        use crate::user::usercopy::PageChecksOff;
        let job = Job::new_child(&Job::root(), sumi_abi::JobLimits::UNLIMITED, false).unwrap();
        // Without the early page checks every case reaches its copy, which faults in the
        // kernel: the fixup must turn each fault into `Fault`, once per case.
        let checks_off = PageChecksOff::new();
        let before = uaccess::fixups();
        let status = run_program(&job, TEST_COPY_FAULT_ELF, "copy_fault");
        let fixups = uaccess::fixups() - before;
        drop(checks_off);
        assert_eq!(status, Exited(0), "number of the first case not `Fault`");
        assert_eq!(fixups, 4, "faults resumed at a fixup");
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    ktest!(channel_read_fault_keeps_message, {
        let job = Job::new_child(&Job::root(), sumi_abi::JobLimits::UNLIMITED, false).unwrap();
        let mut result = None;
        let log = crate::klog::capture(|| {
            result = Some(run_program(&job, TEST_READ_FAULT_ELF, "read_fault"));
        });
        assert_eq!(
            result,
            Some(Exited(0)),
            "number of the first check that failed; log:\n{log}"
        );
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    ktest!(handle_rules_hold, {
        assert_eq!(
            run_program(&Job::root(), TEST_HANDLE_RULES_ELF, "handle_rules"),
            Exited(0),
            "number of the first handle rule that failed"
        );
    });

    ktest!(chan_rules_hold, {
        let job = Job::new_child(&Job::root(), sumi_abi::JobLimits::UNLIMITED, false).unwrap();
        let mut result = None;
        let mut pid = 0;
        let log = crate::klog::capture(|| {
            let (spawned, process) =
                spawn_with_log(&job, TEST_CHAN_RULES_ELF, "chan_rules").expect("chan_rules loads");
            pid = spawned;
            result = Some(process.wait_exit());
        });
        assert_eq!(
            result,
            Some(Exited(0)),
            "number of the first channel rule that failed; log:\n{log}"
        );
        // Its messages carried its own pid.
        assert!(
            log.contains(&alloc::format!("chan_rules stamp pid {pid}\n")),
            "pid {pid}; log:\n{log}"
        );
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    ktest!(syscall_abi_preserves_registers, {
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(&raw const sumi_user_abi, &raw const sumi_user_abi_end);
        let mut exit = None;
        let log = crate::klog::capture(|| {
            let (id, _) = spawn_code(code, b"abi ok");
            exit = Some(sched::join(id));
        });
        assert_eq!(
            exit,
            Some(Exited(0)),
            "exit code = number of the failed check"
        );
        assert_eq!(log, "asm-test abi ok\n");
    });

    ktest!(debug_write_cannot_forge_log_lines, {
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(&raw const sumi_user_write, &raw const sumi_user_write_end);
        let text = b"x\nkmain fake\x1b[2J";
        let mut data = (text.len() as u64).to_le_bytes().to_vec();
        data.extend_from_slice(text);
        let mut exit = None;
        let log = crate::klog::capture(|| {
            let (id, _) = spawn_code(code, &data);
            exit = Some(sched::join(id));
        });
        assert_eq!(exit, Some(Exited(text.len() as i64)));
        assert_eq!(log, "asm-test x\\x0akmain fake\\x1b[2J\n");
    });

    ktest!(syscalls_run_with_interrupts_on, {
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(&raw const sumi_user_irq, &raw const sumi_user_irq_end);
        let (id, _) = spawn_code(code, &[]);
        assert_eq!(
            sched::join(id),
            Exited(1),
            "interrupts enabled in the system call body"
        );
    });

    ktest!(long_debug_write_keeps_ticking, {
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(
            &raw const sumi_user_long_write,
            &raw const sumi_user_long_write_end,
        );
        let ticks_before = time::ticks();
        let start = time::nanos_since_boot();
        let (id, flag) = spawn_code(code, &[]);
        // Each write logs 4096 bytes, escaped to 16 KiB of text. Keep the program writing for
        // at least 40 ms, so that a run of lost ticks shows against the elapsed time.
        while time::nanos_since_boot().saturating_sub(start) < 40_000_000 {
            sched::sleep(NAP_NS);
        }
        // SAFETY: the flag frame is mapped in the program's space, which it only reads.
        unsafe { ((boot::hhdm_offset() + flag.as_u64()) as *mut u8).write_volatile(1) };
        let Exited(writes) = sched::join(id) else {
            panic!("the writer was killed");
        };
        let elapsed_ms = time::nanos_since_boot().saturating_sub(start) / 1_000_000;
        let ticks = time::ticks().saturating_sub(ticks_before);
        assert!(
            (1..=LONG_WRITE_MAX).contains(&writes),
            "exit code {writes} (-1: a write failed)"
        );
        // At least a quarter of the ticks expected at 250 Hz (one per 4 ms). Under TCG the
        // serial output of one 16 KiB log line is slow enough that ticks coalesce (one per
        // chunk of the line), which put the former half-rate bound at the edge; a log call
        // that kept interrupts off throughout would still get almost none.
        assert!(
            ticks >= elapsed_ms / 16,
            "{ticks} ticks in {elapsed_ms} ms ({writes} writes)"
        );
    });

    ktest!(stamp_carries_groups, {
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(
            &raw const sumi_user_chan_send,
            &raw const sumi_user_chan_send_end,
        );
        let (a, b) = channel::create(&Job::root()).expect("room for a channel");
        let identity = Identity::new(1000, 100, &[10, 20]).unwrap();
        let [log] = debug_log_initial();
        let initial = [log, (Object::Channel(a), channel::END_RIGHTS)];
        let (id, _, pid) = spawn_code_as(code, &[], identity, initial);
        assert_eq!(sched::join(id), Exited(0), "the channel_write result");
        let mut table = HandleTable::new(&Job::root());
        let got = b.read(&mut table, 0, 0).expect("a message");
        let stamp = got.info.stamp;
        assert_eq!(
            (stamp.pid, stamp.uid, stamp.gid, stamp.ngroups),
            (pid, 1000, 100, 2)
        );
        assert_eq!(stamp.groups[..2], [10, 20]);
        assert!(stamp.groups[2..].iter().all(|&g| g == 0));
    });

    ktest!(channel_read_takes_no_space_lock, {
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(
            &raw const sumi_user_chan_read,
            &raw const sumi_user_chan_read_end,
        );
        let job = Job::root();
        let (end, peer) = channel::create(&job).expect("room for a channel");
        let mut message =
            channel::Message::new(&peer, Identity::ROOT.stamp(1, 1), 4, 0).expect("room");
        message.bytes_mut().copy_from_slice(b"ping");
        let mut table = HandleTable::new(&job);
        peer.write(message, &mut table, &[]).expect("the write");
        // Watches the end without holding it.
        let watch = end.watch();
        let [log] = debug_log_initial();
        let initial = [log, (Object::Channel(end), channel::END_RIGHTS)];
        let (reader, _) = code_process(&job, code, &[], Identity::ROOT, initial);
        // Hold the reader's address-space lock as a process reading its memory does
        // (`process_read_memory`), and be preempted while holding it, while the reader calls
        // `channel_read`. The read takes no address-space lock (its copies are fault-tolerant
        // and take no lock; see `usercopy`), so it completes meanwhile, under the channel and
        // handle-table locks, with interrupts off for the small writes.
        let (id, read) = reader
            .with_space(|_| {
                let id = process::start_thread(&reader, CODE, STACK_TOP).expect("a thread");
                let start = time::ticks();
                let readable = || watch.signals().is_some_and(|s| s & SIG_READABLE != 0);
                while readable() && time::ticks().saturating_sub(start) < 250 {
                    sched::sleep(NAP_NS);
                }
                (id, !readable())
            })
            .expect("the reader has its address space");
        assert!(read, "the read waited for the address-space lock");
        assert_eq!(sched::join(id), Exited(0), "the channel_read result");
        assert_eq!(watch.signals(), None, "the reader exited, closing the end");
        drop(peer);
    });

    ktest!(space_lock_holder_does_not_stall_reaper, {
        // Ruling S21: a thread holding another process's address-space lock runs at the
        // kernel's level meanwhile. R, a user thread at 16, reads C's memory and is parked
        // inside the read, holding C's lock (the hook of `process_read_memory`). Spinners at
        // 31 then take every core, and C is killed: the reaper (at 32) waits in C's release for
        // C's lock. Only if R runs at 32 while it holds the lock does it ever let go while the
        // spinners spin; then C ends and its job is empty again, all before they stop.
        use crate::user::syscalls::process::{
            READ_MEMORY_HOLD_NS, READ_MEMORY_HOLDING, READ_MEMORY_RELEASE,
        };
        let wait_until = |what: &str, done: &dyn Fn() -> bool| {
            let start = time::nanos_since_boot();
            while !done() {
                assert!(
                    time::nanos_since_boot().saturating_sub(start) < 10_000_000_000,
                    "timed out waiting until {what}"
                );
                sched::sleep(NAP_NS);
            }
        };
        let c_job = child_job();
        let (_, c) = process::spawn(
            &c_job,
            TEST_SPIN_ELF,
            "spin",
            Identity::ROOT,
            alloc::vec![],
            b"",
        )
        .expect("spin loads");
        READ_MEMORY_HOLDING.store(false, Ordering::SeqCst);
        READ_MEMORY_RELEASE.store(false, Ordering::SeqCst);
        READ_MEMORY_HOLD_NS.store(30_000_000_000, Ordering::SeqCst);
        let r_job = child_job();
        let (r, r_thread) = start_reader(&r_job, &c, stack_top_of(&c) - 16, 16);
        wait_until("R holds C's lock", &|| {
            READ_MEMORY_HOLDING.load(Ordering::SeqCst)
        });
        let spin_job = child_job();
        let cores = crate::arch::smp::cores();
        let spinners: Vec<Arc<Process>> = (0..cores)
            .map(|_| {
                let (_, s) = process::spawn(
                    &spin_job,
                    TEST_SPIN_ELF,
                    "spin",
                    Identity::ROOT,
                    alloc::vec![],
                    b"",
                )
                .expect("spin loads");
                let t = sched::lookup(s.thread_id()).expect("the spinner runs");
                crate::user::syscalls::thread::set_priority(&t, 31).expect("within the ceiling");
                s
            })
            .collect();
        let every_core = (1u64 << cores) - 1;
        wait_until("the spinners are on every core", &|| {
            spinners
                .iter()
                .filter_map(|s| sched::last_cpu(s.thread_id()))
                .fold(0, |m, c| m | 1 << c)
                == every_core
        });
        c.kill();
        let killed_at = time::nanos_since_boot();
        READ_MEMORY_RELEASE.store(true, Ordering::SeqCst);
        let me = crate::object::wait::Waitable::Process(c.clone());
        let ended = crate::object::wait::wait_one(
            &me,
            sumi_abi::SIG_EXITED,
            crate::object::wait::deadline_after(3_000_000_000),
        );
        drop(me);
        let took = time::nanos_since_boot() - killed_at;
        let (usage, held) = (c_job.usage(), crate::mm::heap::held(&c_job));
        let pids = c_job.pids();
        let running = spinners.iter().filter(|s| s.status().is_none()).count();
        // Tidy up before the checks, so that a failure leaves nothing spinning.
        for s in &spinners {
            s.kill();
        }
        READ_MEMORY_HOLD_NS.store(0, Ordering::SeqCst);
        crate::klog::kinfo!(tag: "user", "space_lock_holder: C torn down {took} ns after the kill, {running} spinners still running");
        assert_eq!(
            ended.map(|s| s & sumi_abi::SIG_EXITED),
            Ok(sumi_abi::SIG_EXITED),
            "C was not torn down within 3 s while the spinners ran"
        );
        assert_eq!(
            running,
            spinners.len(),
            "a spinner stopped before C was torn down"
        );
        assert_eq!(
            c.status(),
            Some(Killed {
                vector: sumi_abi::KILL_BY_MANAGE
            })
        );
        assert!(pids.is_empty(), "C is still listed: {pids:?}");
        // Everything is released but the process object, which R's handle and `c` hold: the
        // pages it takes, no more than its headroom.
        assert_eq!(
            usage,
            sumi_abi::JobLimits {
                kernel_bytes: held,
                ..sumi_abi::JobLimits::default()
            }
        );
        assert!(
            held > 0
                && held
                    <= process::PROCESS_HEADROOM
                        + crate::mm::heap::array_headroom::<u8>("spin".len())
        );
        for s in &spinners {
            wait_until("a spinner ends", &|| s.status().is_some());
        }
        // R gets the CPU back once the spinners are gone; C had ended, but R's one page was
        // read before that.
        assert_eq!(sched::join_within(r_thread, 10_000_000_000), Exited(0));
        drop((spinners, r, c));
        assert_eq!(spin_job.usage(), sumi_abi::JobLimits::default());
        assert_eq!(r_job.usage(), sumi_abi::JobLimits::default());
        assert_eq!(c_job.usage(), sumi_abi::JobLimits::default());
    });

    /// The top of the main stack of `process`, a program the loader placed (at a random
    /// top: `loader`). The bytes below it are the program's to read, touched yet or not (a
    /// page of the stack that was never touched reads as zeros).
    fn stack_top_of(process: &Arc<Process>) -> u64 {
        process
            .with_space(|space| space.main_stack())
            .flatten()
            .expect("the program has its main stack")
            .end
    }

    /// Starts R in `job`: a process with a handle to `target` (with `INSPECT`) as Handle(2)
    /// that reads `len` bytes of it at `addr` (`sumi_user_read_memory`). Returns R and its
    /// (joinable) thread.
    fn start_reader(
        job: &Arc<Job>,
        target: &Arc<Process>,
        addr: u64,
        len: u64,
    ) -> (Arc<Process>, sched::ThreadId) {
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(
            &raw const sumi_user_read_memory,
            &raw const sumi_user_read_memory_end,
        );
        let mut data = [0u8; 16];
        data[..8].copy_from_slice(&addr.to_le_bytes());
        data[8..].copy_from_slice(&len.to_le_bytes());
        let [log] = debug_log_initial();
        let initial = [log, (Object::Process(target.clone()), rights::INSPECT)];
        let (r, _) = code_process(job, code, &data, Identity::ROOT, initial);
        let thread = process::start_thread(&r, CODE, STACK_TOP).expect("a thread");
        (r, thread)
    }

    ktest!(killed_reader_stops_at_page_boundary, {
        // Minor 2 of the final review: a thread killed inside a long copy stops at the next
        // chunk boundary instead of finishing it at the kernel's level. R reads 32 bytes of C
        // across a page boundary (two pages, 16 bytes each) and is parked inside the first
        // page; R is killed, then let go: it finishes that page and stops before the second.
        use crate::user::syscalls::process::{
            READ_MEMORY_HOLD_NS, READ_MEMORY_HOLDING, READ_MEMORY_PAGES, READ_MEMORY_RELEASE,
        };
        let job = child_job();
        let (_, c) = process::spawn(
            &job,
            TEST_SPIN_ELF,
            "spin",
            Identity::ROOT,
            alloc::vec![],
            b"",
        )
        .expect("spin loads");
        READ_MEMORY_HOLDING.store(false, Ordering::SeqCst);
        READ_MEMORY_RELEASE.store(false, Ordering::SeqCst);
        READ_MEMORY_HOLD_NS.store(10_000_000_000, Ordering::SeqCst);
        let pages = READ_MEMORY_PAGES.load(Ordering::SeqCst);
        let (r, r_thread) = start_reader(&job, &c, stack_top_of(&c) - 4096 - 16, 32);
        let start = time::nanos_since_boot();
        while !READ_MEMORY_HOLDING.load(Ordering::SeqCst) {
            assert!(
                time::nanos_since_boot().saturating_sub(start) < 10_000_000_000,
                "R never held C's lock"
            );
            sched::sleep(NAP_NS);
        }
        r.kill();
        READ_MEMORY_RELEASE.store(true, Ordering::SeqCst);
        let status = sched::join_within(r_thread, 10_000_000_000);
        let copied = READ_MEMORY_PAGES.load(Ordering::SeqCst) - pages;
        READ_MEMORY_HOLD_NS.store(0, Ordering::SeqCst);
        c.kill();
        assert_eq!(
            status,
            Killed {
                vector: sumi_abi::KILL_BY_MANAGE
            }
        );
        assert_eq!(
            copied, 1,
            "R copied {copied} pages after it was killed in the first"
        );
        drop(r);
        let me = crate::object::wait::Waitable::Process(c.clone());
        crate::object::wait::wait_one(
            &me,
            sumi_abi::SIG_EXITED,
            crate::object::wait::deadline_after(5_000_000_000),
        )
        .expect("C ends");
        drop((me, c));
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    fn child_job() -> crate::object::job::LiveJob {
        Job::new_child(&Job::root(), sumi_abi::JobLimits::UNLIMITED, false).expect("room for a job")
    }

    ktest!(job_rules_hold, {
        // Caps, reserves and `job_info` from ring 3 (see `job_rules`' exit codes), in an empty
        // job of its own with caps of 1 MiB of kernel bytes and 1000 frames. Every job it makes
        // there is gone once it has ended: the job's usage and claims are back to nothing.
        let job = Job::new_child(
            &Job::root(),
            sumi_abi::JobLimits {
                kernel_bytes: 1 << 20,
                frames: 1000,
                ..sumi_abi::JobLimits::UNLIMITED
            },
            false,
        )
        .expect("room for a job");
        let mut result = None;
        let log = crate::klog::capture(|| {
            let (_, process) = process::spawn(
                &child_job(),
                TEST_JOB_RULES_ELF,
                "job_rules",
                Identity::ROOT,
                alloc::vec![
                    (Object::DebugLog, DEBUG_LOG_RIGHTS),
                    // `READ` among them (phase 7.6): it describes, and a `READ`-only
                    // duplicate does too.
                    (Object::Job(job.clone()), JOB_RIGHTS),
                ],
                b"debug_log\0job\0",
            )
            .expect("job_rules loads");
            result = Some(process.wait_exit());
        });
        assert_eq!(
            result,
            Some(Exited(0)),
            "number of the first job rule that failed; log:\n{log}"
        );
        // Jobs whose last page went just now are dropped by the deferred-work thread.
        crate::mm::heap::settle_releases();
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
        assert_eq!(job.claimed(), sumi_abi::JobLimits::default());
    });

    ktest!(serve_rules, {
        // `serve::Server` in ring 3 over channels the program holds (see `serve_rules`' exit
        // codes): an open that asks for a write flag its handler does not honour is
        // `ACCESS_DENIED` and the handler never sees it; the bytes a handler was given read
        // zero after the dispatch (phase 7.6 Task 7).
        let job = child_job();
        let mut result = None;
        let log = crate::klog::capture(|| {
            let (_, process) = process::spawn(
                &job,
                TEST_SERVE_RULES_ELF,
                "serve_rules",
                Identity::ROOT,
                alloc::vec![(Object::DebugLog, DEBUG_LOG_RIGHTS)],
                b"debug_log\0",
            )
            .expect("serve_rules loads");
            result = Some(ended_within(&process, 60));
        });
        assert_eq!(
            result,
            Some(Some(Exited(0))),
            "number of the first serve rule that failed (or it did not end); log:\n{log}"
        );
        assert!(
            log.contains("serve_rules: all checks passed"),
            "captured log:\n{log}"
        );
        crate::mm::heap::settle_releases();
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    ktest!(vmo_rules_hold, {
        let job = child_job();
        let mut result = None;
        let log = crate::klog::capture(|| {
            // Its own job, with MANAGE, for `job_usage`.
            let (_, process) = process::spawn(
                &job,
                TEST_VMO_RULES_ELF,
                "vmo_rules",
                Identity::ROOT,
                alloc::vec![
                    (Object::DebugLog, DEBUG_LOG_RIGHTS),
                    (Object::Job(job.clone()), JOB_RIGHTS),
                ],
                b"debug_log\0job\0",
            )
            .expect("vmo_rules loads");
            result = Some(process.wait_exit());
        });
        assert_eq!(
            result,
            Some(Exited(0)),
            "number of the first memory-object rule that failed; log:\n{log}"
        );
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
        // After unmapping, the page is gone: touching it kills the process with #PF.
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(
            &raw const sumi_user_vmo_unmap_touch,
            &raw const sumi_user_vmo_unmap_touch_end,
        );
        let mut result = None;
        let log = crate::klog::capture(|| {
            let (id, _, _) =
                spawn_code_in(&job, code, b"mapped", Identity::ROOT, debug_log_initial());
            result = Some(sched::join(id));
        });
        assert_eq!(result, Some(Killed { vector: 14 }), "log:\n{log}");
        assert!(
            log.contains("asm-test mapped\n") && log.contains(&fault_address(VMO_ADDR)),
            "it wrote to the mapping, then faulted on it; log:\n{log}"
        );
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    /// Starts `elf` as root in `job` with `handles` named by `names`.
    fn start_with(
        job: &Arc<Job>,
        elf: &[u8],
        name: &str,
        handles: Vec<(Object, u32)>,
        names: &[u8],
    ) -> Arc<Process> {
        process::spawn(job, elf, name, Identity::ROOT, handles, names)
            .expect("the program loads")
            .1
    }

    /// A job capped at `frames` frames, otherwise unlimited.
    fn job_of_frames(frames: u64) -> crate::object::job::LiveJob {
        Job::new_child(
            &Job::root(),
            sumi_abi::JobLimits {
                frames,
                ..sumi_abi::JobLimits::UNLIMITED
            },
            false,
        )
        .expect("room for a job")
    }

    ktest!(touch_rules, {
        // Fill-on-touch memory objects through the system calls (invariant M8), checked by
        // `touch_rules` from ring 3 in three parts (see its module docs and exit codes).
        //
        // The rules: with its own job (for `job_usage`), its own image (to spawn from) and
        // the log source (for `log_read`).
        let images = child_job();
        // Frozen, as `init` hands out its programs: `spawn` runs only code (phase 7.8).
        let elf = test_hooks::code_file(&images, TEST_TOUCH_RULES_ELF);
        let job = child_job();
        let mut result = None;
        let log = crate::klog::capture(|| {
            let process = start_with(
                &job,
                TEST_TOUCH_RULES_ELF,
                "touch_rules",
                alloc::vec![
                    (Object::DebugLog, DEBUG_LOG_RIGHTS),
                    (Object::Job(job.clone()), JOB_RIGHTS),
                    (Object::Memory(elf.clone()), test_hooks::COPIED_CODE_RIGHTS),
                    (Object::LogSource(log::log_source()), LOG_SOURCE_RIGHTS),
                ],
                b"debug_log\0job\0self_elf\0log_source\0",
            );
            result = Some(ended_within(&process, 60));
        });
        assert_eq!(
            result,
            Some(Some(Exited(0))),
            "number of the first fill-on-touch rule that failed (or it did not end); log:\n{log}"
        );
        assert!(
            log.contains("touch_rules: rules held"),
            "captured log:\n{log}"
        );
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());

        // No frame left: a system call's fill is `NoMemory`, and kills nothing.
        let capped = job_of_frames(256);
        let mut result = None;
        let log = crate::klog::capture(|| {
            let process = start_with(
                &capped,
                TEST_TOUCH_RULES_ELF,
                "touch_budget",
                alloc::vec![(Object::Job(capped.clone()), JOB_RIGHTS)],
                b"budget_job\0",
            );
            result = Some(ended_within(&process, 60));
        });
        assert_eq!(
            result,
            Some(Some(Exited(0))),
            "number of the first over-budget rule that failed; log:\n{log}"
        );
        assert!(!log.contains("killed"), "captured log:\n{log}");
        assert_eq!(capped.usage(), sumi_abi::JobLimits::default());

        // A debugger's read of a target's fill-on-touch mapping (pre-flight A12.3).
        let pair = child_job();
        let (theirs, ours) = channel::create(&pair).expect("room for a channel");
        let mut results = None;
        let log = crate::klog::capture(|| {
            let target = start_with(
                &pair,
                TEST_TOUCH_RULES_ELF,
                "touch_target",
                alloc::vec![(Object::Channel(theirs), channel::END_RIGHTS)],
                b"target_ready\0",
            );
            let debugger = start_with(
                &pair,
                TEST_TOUCH_RULES_ELF,
                "touch_debugger",
                alloc::vec![
                    (Object::Process(target.clone()), sumi_abi::PROCESS_RIGHTS),
                    (Object::Channel(ours), channel::END_RIGHTS),
                    (Object::Job(pair.clone()), JOB_RIGHTS),
                ],
                b"target\0ready\0job\0",
            );
            results = Some((ended_within(&debugger, 60), ended_within(&target, 60)));
        });
        assert_eq!(
            results,
            Some((
                Some(Exited(0)),
                Some(Killed {
                    vector: sumi_abi::KILL_BY_MANAGE
                })
            )),
            "the debugger's first failed check, and how the target ended; log:\n{log}"
        );
        assert_eq!(pair.usage(), sumi_abi::JobLimits::default());
    });

    ktest!(touch_over_budget_kills, {
        // A touch the job has no frame for kills the program (and only it), as a fault does,
        // with a line that says why; everything it was charged is back.
        let job = job_of_frames(64);
        let mut result = None;
        let log = crate::klog::capture(|| {
            let process = start_with(
                &job,
                TEST_TOUCH_HOG_ELF,
                "touch_hog",
                alloc::vec![(Object::DebugLog, DEBUG_LOG_RIGHTS)],
                b"hog\0",
            );
            result = Some(ended_within(&process, 60));
        });
        assert_eq!(result, Some(Some(Killed { vector: 14 })), "log:\n{log}");
        assert!(
            log.contains("touch_hog: killed: page at 0x")
                && log.contains(" over its job's memory budget"),
            "log:\n{log}"
        );
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());

        // A write to a page never touched of a read-only mapping is no fill: killed as any
        // write through a read-only mapping is, with the fault's own line.
        let job = child_job();
        let mut result = None;
        let log = crate::klog::capture(|| {
            let process = start_with(
                &job,
                TEST_TOUCH_HOG_ELF,
                "touch_hog",
                alloc::vec![(Object::DebugLog, DEBUG_LOG_RIGHTS)],
                b"readonly\0",
            );
            result = Some(ended_within(&process, 60));
        });
        assert_eq!(result, Some(Some(Killed { vector: 14 })), "log:\n{log}");
        assert!(
            log.contains(&fault_address(0x10001000)) && !log.contains("memory budget"),
            "log:\n{log}"
        );
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    /// Runs `touch_race` in `mode` in `job`, with `job` as its own job; returns how it ended.
    fn touch_race(job: &crate::object::job::LiveJob, mode: &[u8]) -> Option<ExitStatus> {
        let mut names = Vec::from(&b"job\0"[..]);
        names.extend_from_slice(mode);
        names.push(0);
        let process = start_with(
            job,
            TEST_TOUCH_RACE_ELF,
            "touch_race",
            alloc::vec![
                (Object::Job(job.clone()), JOB_RIGHTS),
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
            ],
            &names,
        );
        ended_within(&process, 120)
    }

    ktest!(concurrent_touch_one_frame, {
        // Four threads on four cores touch the same 64 untouched pages at once, eight times
        // over: each round charges exactly 64 frames and every page holds all four marks
        // (`touch_race`'s checks 4 and 5). Run with `--repeat 20`.
        let job = child_job();
        let found = crate::mm::vmm::fills_found_present();
        assert_eq!(
            touch_race(&job, b"touch"),
            Some(Exited(0)),
            "the number of the first check that failed"
        );
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
        // Not asserted (a race is never certain), but reported: how often a touch found its
        // page filled by another thread once it had the lock.
        crate::arch::serial::serial_println!(
            "concurrent_touch_one_frame: {} touches of 512 pages lost their race",
            crate::mm::vmm::fills_found_present() - found
        );
    });

    ktest!(touch_races_vmo_write, {
        // One thread touches 64 untouched pages while another `vmo_write`s the same pages,
        // eight times over: two fills of one object that race share its charge (pre-flight
        // A3), so each round charges exactly 64 frames. Run with `--repeat 20`.
        let job = child_job();
        let lost = crate::object::memory::fills_lost();
        assert_eq!(
            touch_race(&job, b"write"),
            Some(Exited(0)),
            "the number of the first check that failed"
        );
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
        // Not asserted (a race is never certain), but reported: how often two fills of one
        // page met in the object, and one gave its frame and its charge back.
        crate::arch::serial::serial_println!(
            "touch_races_vmo_write: {} fills of 512 pages lost their race",
            crate::object::memory::fills_lost() - lost
        );
    });

    ktest!(touch_races_unmap, {
        // One thread has `vmo_read` fill the object's mapping while another unmaps the object
        // and maps it again: no panic, every read whole or `Fault`, and everything is back
        // once the process has ended. Run with `--repeat 20`.
        //
        // Warm up (see `loader::tests::user_process_frees_its_memory`).
        assert_eq!(
            touch_race(&child_job(), b"unmap"),
            Some(Exited(0)),
            "the warm-up"
        );
        let job = child_job();
        let (frames, root) = (pmm::free_frames(), Job::root().usage());
        assert_eq!(
            touch_race(&job, b"unmap"),
            Some(Exited(0)),
            "the number of the first check that failed"
        );
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
        assert_eq!(Job::root().usage(), root);
        assert_eq!(pmm::free_frames(), frames);
    });

    ktest!(give_back_rules, {
        // `vm_give_back` through the system calls (invariants M8, J1), checked by
        // `touch_rules` from ring 3 (its `give_back`, checks from 400): what is freed and
        // reads as zeros, what is refused, a second give-back, every mapping of the object,
        // and the program's own stack.
        let job = child_job();
        let process = start_with(
            &job,
            TEST_TOUCH_RULES_ELF,
            "touch_give_back",
            alloc::vec![(Object::Job(job.clone()), JOB_RIGHTS)],
            b"give_back_job\0",
        );
        assert_eq!(
            ended_within(&process, 60),
            Some(Exited(0)),
            "the number of the first give-back rule that failed"
        );
        drop(process);
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    /// Runs `touch_giveback` in `mode` in `job`, with `job` as its own job; returns how it
    /// ended.
    fn touch_giveback(job: &crate::object::job::LiveJob, mode: &[u8]) -> Option<ExitStatus> {
        let mut names = Vec::from(&b"job\0"[..]);
        names.extend_from_slice(mode);
        names.push(0);
        let process = start_with(
            job,
            TEST_TOUCH_GIVEBACK_ELF,
            "touch_giveback",
            alloc::vec![
                (Object::Job(job.clone()), JOB_RIGHTS),
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
            ],
            &names,
        );
        ended_within(&process, 120)
    }

    /// Runs `touch_giveback` in `mode` twice, the first time to warm up (see
    /// `loader::tests::user_process_frees_its_memory`): the second run must end with 0,
    /// leave its job charged nothing, and leave the root job's usage and the free frames
    /// as they were.
    fn touch_giveback_leaves_nothing(mode: &[u8]) {
        assert_eq!(
            touch_giveback(&child_job(), mode),
            Some(Exited(0)),
            "the warm-up: the number of the first check that failed"
        );
        let job = child_job();
        let (frames, root) = (pmm::free_frames(), Job::root().usage());
        assert_eq!(
            touch_giveback(&job, mode),
            Some(Exited(0)),
            "the number of the first check that failed"
        );
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
        assert_eq!(Job::root().usage(), root);
        assert_eq!(pmm::free_frames(), frames);
    }

    ktest!(give_back_races_touch, {
        // Four threads on four cores: two touch and write the same 64 pages over and over,
        // two give them back over and over (invariants M4, M8, J1). No call fails, no byte
        // read is anything but what was written or zero, and once the threads are quiet
        // the job is charged exactly what it was (`touch_giveback`'s checks 9 and 11);
        // after the process, everything is back. Run with `--repeat 20`.
        let given = crate::mm::vmm::give_backs();
        touch_giveback_leaves_nothing(b"race");
        // Not asserted here (the program checks that its givers ran), but reported.
        crate::arch::serial::serial_println!(
            "give_back_races_touch: {} give-backs took pages out",
            crate::mm::vmm::give_backs() - given
        );
    });

    ktest!(give_back_races_a_copy, {
        // One thread has `vmo_read`, `vmo_write`, `channel_read` and `futex_wait` copy to
        // and from a range while another gives the range back: each call returns its data
        // or `Fault`, never a kernel fault (the harness also fails the test if a copy under
        // a lock found a page missing with no give-back to explain it: `locked_misses`).
        // And it writes and reads the fill-on-touch object itself through its handle
        // (`vmo_write` and `vmo_read` on the object, which copy under its table lock): those
        // never fail, and a read gives what was written or zeros, whole.
        // Run with `--repeat 20`.
        touch_giveback_leaves_nothing(b"copy");
    });

    ktest!(give_back_flushes_other_cores, {
        // A thread on another core that read a page before the give-back reads zeros once
        // the call has returned, never the old bytes (invariant M4: the translation is
        // flushed on every core that runs the process before the frame is freed).
        touch_giveback_leaves_nothing(b"flush");
    });

    ktest!(give_back_of_a_stack, {
        // `sumi_rt::stack::give_back_below` on the main stack and on a thread's: the job
        // pays for a stack's depth only while the thread is deep.
        touch_giveback_leaves_nothing(b"stack");
    });

    ktest!(shared_vmo_read_only, {
        let job = child_job();
        let vmo = MemoryObject::create(&job, 4096).expect("room for a memory object");
        // SAFETY: taking the addresses of linker symbols.
        let counter = bytes(
            &raw const sumi_user_vmo_counter,
            &raw const sumi_user_vmo_counter_end,
        );
        // SAFETY: as above.
        let watcher = bytes(
            &raw const sumi_user_vmo_watcher,
            &raw const sumi_user_vmo_watcher_end,
        );
        let with_vmo = |rights| {
            let [log] = debug_log_initial();
            [log, (Object::Memory(vmo.clone()), rights)]
        };
        let mut results = None;
        let log = crate::klog::capture(|| {
            let (writer, stop, _) = spawn_code_in(
                &job,
                counter,
                &[],
                Identity::ROOT,
                with_vmo(memory::VMO_RIGHTS),
            );
            let (reader, _, _) = spawn_code_in(
                &job,
                watcher,
                b"counter moved",
                Identity::ROOT,
                with_vmo(rights::READ | rights::MAP),
            );
            let read = sched::join(reader);
            // SAFETY: the flag frame is mapped in the writer's space, which it only reads.
            unsafe { ((boot::hhdm_offset() + stop.as_u64()) as *mut u8).write_volatile(1) };
            results = Some((read, sched::join(writer)));
        });
        assert_eq!(
            results,
            Some((Killed { vector: 14 }, Exited(0))),
            "the reader is killed for writing, the writer ends normally; log:\n{log}"
        );
        assert!(
            log.contains("asm-test counter moved\n") && log.contains(&fault_address(VMO_ADDR)),
            "the reader saw the counter move, then faulted writing it; log:\n{log}"
        );
        // The writer's increments are in the object.
        let mut count = [0u8; 8];
        vmo.read(0, &mut count).expect("in range");
        assert!(u64::from_ne_bytes(count) > 0);
        assert_eq!(vmo.mappings(), 0);
        drop(vmo);
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    /// Waits at most 30 s for a message on `end`; its bytes, or `None` if none came (its peer
    /// ended).
    fn receive(end: &Arc<End>) -> Option<Vec<u8>> {
        let readable = Waitable::Channel(end.clone());
        let ready = wait::wait_one(
            &readable,
            SIG_READABLE | SIG_PEER_CLOSED,
            wait::deadline_after(30_000_000_000),
        );
        drop(readable);
        ready.ok().filter(|s| s & SIG_READABLE != 0)?;
        let got = end.read(&mut HandleTable::new(&Job::root()), 64, 0).ok()?;
        Some(got.bytes().to_vec())
    }

    /// Writes `bytes` to `end`.
    fn send(end: &End, bytes: &[u8]) {
        let mut m = Message::new(end, Identity::ROOT.stamp(0, 0), bytes.len(), 0).expect("room");
        m.bytes_mut().copy_from_slice(bytes);
        end.write(m, &mut HandleTable::new(&Job::root()), &[])
            .expect("the peer is open");
    }

    /// Waits at most 30 s for `process` to end; how it did.
    fn ended(process: &Arc<Process>) -> Option<ExitStatus> {
        let me = Waitable::Process(process.clone());
        wait::wait_one(&me, SIG_EXITED, wait::deadline_after(30_000_000_000)).ok()?;
        process.status()
    }

    ktest!(wx_across_mappings, {
        // One object, two processes: the writer maps it writable; the executor is given
        // EXECUTE through the test hook (nothing else hands it out) and tries to map it
        // executable. Both are stepped through a channel each (see `wx_rules`).
        let job = child_job();
        let vmo = MemoryObject::create(&job, 4096).expect("room for a memory object");
        let start = |role: &str, rights| {
            let (ours, theirs) = channel::create(&job).expect("room for a channel");
            let mut names = b"debug_log\0ctl\0".to_vec();
            names.extend_from_slice(role.as_bytes());
            names.push(0);
            let handles = alloc::vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                (Object::Channel(theirs), channel::END_RIGHTS),
                (Object::Memory(vmo.clone()), rights),
            ];
            let (_, process) = process::spawn(
                &job,
                TEST_WX_RULES_ELF,
                role,
                Identity::ROOT,
                handles,
                &names,
            )
            .expect("wx_rules loads");
            (process, ours)
        };
        let (writer, writer_ctl) = start("writer", memory::VMO_RIGHTS);
        let (executor, executor_ctl) = start("executor", rights::READ | rights::MAP);
        let said = |end: &Arc<End>, expected: &[u8]| {
            let got = receive(end);
            assert_eq!(
                got.as_deref(),
                Some(expected),
                "writer {:?}, executor {:?} (the number of the first check that failed)",
                writer.status(),
                executor.status()
            );
        };
        said(&writer_ctl, b"mapped");
        let report = receive(&executor_ctl).expect("the executor reports its handle");
        assert_eq!((report.len(), &report[..6]), (14, &b"handle"[..]));
        let h = Handle(u64::from_le_bytes(report[6..].try_into().unwrap()));
        assert_eq!(test_hooks::grant_execute(&executor, h), Ok(()));
        // The hook adds EXECUTE to memory objects only, and to handles that exist.
        assert_eq!(
            test_hooks::grant_execute(&executor, Handle(0x7ff)),
            Err(Error::BadHandle)
        );
        // Mapped writable in the writer's space: not executable in the executor's.
        send(&executor_ctl, b"refuse");
        said(&executor_ctl, b"refused");
        // Once the writer has unmapped it, it may be executable.
        send(&writer_ctl, b"unmap");
        said(&writer_ctl, b"unmapped");
        send(&executor_ctl, b"accept");
        said(&executor_ctl, b"mapped");
        // Mapped executable: neither the writer's `MAP_WRITE` nor its `vmo_write` (the writer
        // checks both), nor a write from the kernel.
        send(&writer_ctl, b"check");
        assert_eq!(
            ended(&writer),
            Some(Exited(0)),
            "the writer's first failed check"
        );
        assert_eq!(vmo.write(0, b"k"), Err(Error::Invalid));
        send(&executor_ctl, b"end");
        assert_eq!(
            ended(&executor),
            Some(Exited(0)),
            "the executor's first failed check"
        );
        // Every mapping is gone with its process: writable again.
        assert_eq!(vmo.mappings(), 0);
        assert_eq!(vmo.write(0, b"k"), Ok(()));
        drop((writer, executor, writer_ctl, executor_ctl, vmo));
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    ktest!(dma_pinned_not_executable, {
        // P9: an object pinned for DMA is never mapped executable (a device may write it), and
        // an object mapped executable is never pinned. The `wx_rules` executor is given EXECUTE
        // through the test hook and tries `MAP_EXEC` while the kernel pins and unpins.
        use crate::object::dma::Dma;
        use crate::object::dma::tests::ABSENT;

        let job = child_job();
        let vmo = MemoryObject::create(&job, 4096).expect("room for a memory object");
        let dma = Dma::create(&job, ABSENT).expect("the function is free");
        let (ours, theirs) = channel::create(&job).expect("room for a channel");
        let (_, executor) = process::spawn(
            &job,
            TEST_WX_RULES_ELF,
            "executor",
            Identity::ROOT,
            alloc::vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                (Object::Channel(theirs), channel::END_RIGHTS),
                (Object::Memory(vmo.clone()), rights::READ | rights::MAP),
            ],
            b"debug_log\0ctl\0executor\0",
        )
        .expect("wx_rules loads");
        let said = |expected: &[u8]| {
            assert_eq!(
                receive(&ours).as_deref(),
                Some(expected),
                "executor {:?} (the number of its first failed check)",
                executor.status()
            );
        };
        let report = receive(&ours).expect("the executor reports its handle");
        assert_eq!((report.len(), &report[..6]), (14, &b"handle"[..]));
        let h = Handle(u64::from_le_bytes(report[6..].try_into().unwrap()));
        assert_eq!(test_hooks::grant_execute(&executor, h), Ok(()));
        // Pinned: `MAP_EXEC` is refused.
        dma.pin(&vmo, &job).expect("pinned");
        send(&ours, b"refuse");
        said(b"refused");
        // Unpinned: it may be executable.
        dma.unpin(&vmo).expect("pinned");
        send(&ours, b"accept");
        said(b"mapped");
        // Mapped executable: it cannot be pinned.
        assert_eq!(dma.pin(&vmo, &job), Err(Error::Invalid));
        assert_eq!(vmo.pins(), 0);
        send(&ours, b"end");
        assert_eq!(
            ended(&executor),
            Some(Exited(0)),
            "the executor's first failed check"
        );
        // Its mapping is gone with it: the object can be pinned again.
        assert_eq!(dma.pin(&vmo, &job), Ok(()));
        drop((executor, ours, dma, vmo));
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    ktest!(root_job_kill_denied, {
        // A process of a job of its own that runs throughout, and every process of the tree
        // now: none is killed.
        let job = child_job();
        let (_, spinner) = process::spawn(
            &job,
            TEST_SPIN_ELF,
            "spin",
            Identity::ROOT,
            alloc::vec![],
            b"",
        )
        .expect("spin loads");
        let mut pids = Vec::new();
        Job::root().for_each_pid(|pid| pids.push(pid));
        let live: Vec<Arc<Process>> = pids
            .iter()
            .filter_map(|&pid| Job::root().find_process(pid))
            .collect();
        assert!(live.iter().any(|p| Arc::ptr_eq(p, &spinner)));
        // A ring-3 program given the root job, with every right a job handle has.
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(
            &raw const sumi_user_job_kill,
            &raw const sumi_user_job_kill_end,
        );
        let [log] = debug_log_initial();
        let (id, _, _) = spawn_code_in(
            &job,
            code,
            &[],
            Identity::ROOT,
            [log, (Object::Job(LiveJob::new(Job::root())), JOB_RIGHTS)],
        );
        assert_eq!(sched::join(id), Exited(Error::AccessDenied as i64));
        assert!(!Job::root().is_killed() && !job.is_killed());
        for process in &live {
            assert_ne!(
                process.status(),
                Some(Killed {
                    vector: sumi_abi::KILL_BY_MANAGE
                }),
                "process {} was killed",
                process.pid
            );
        }
        assert_eq!(spinner.status(), None, "the spinner still runs");
        spinner.kill();
        spinner.wait_exit();
        drop((live, spinner));
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    ktest!(root_job_suspend_denied, {
        // As for `job_kill`: suspending the root job would stop every process, the holder
        // included. A ring-3 program given the root job with every right a job handle has
        // gets AccessDenied, and nothing is suspended.
        let job = child_job();
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(
            &raw const sumi_user_job_suspend,
            &raw const sumi_user_job_suspend_end,
        );
        let [log] = debug_log_initial();
        let (id, _, _) = spawn_code_in(
            &job,
            code,
            &[],
            Identity::ROOT,
            [log, (Object::Job(LiveJob::new(Job::root())), JOB_RIGHTS)],
        );
        assert_eq!(sched::join(id), Exited(Error::AccessDenied as i64));
        assert!(!Job::root().is_suspended() && !job.is_suspended());
        crate::mm::heap::settle_releases();
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    ktest!(large_vmo_map_keeps_ticking, {
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(
            &raw const sumi_user_vmo_map_loop,
            &raw const sumi_user_vmo_map_loop_end,
        );
        let job = child_job();
        let mut data = VMO_LOOP_BYTES.to_le_bytes().to_vec();
        data.push(0);
        let ticks_before = time::ticks();
        let start = time::nanos_since_boot();
        let (id, flag, _) = spawn_code_in(&job, code, &data, Identity::ROOT, debug_log_initial());
        // Each round maps and unmaps 32768 pages, work linear in the object's size (about
        // 90 ms a round under TCG). Keep it going for at least 400 ms, several rounds, so that
        // ticks lost while it runs show against the elapsed time.
        while time::nanos_since_boot().saturating_sub(start) < 400_000_000 {
            sched::sleep(NAP_NS);
        }
        // SAFETY: the flag frame is mapped in the program's space, which it only reads.
        unsafe { ((boot::hhdm_offset() + flag.as_u64() + 8) as *mut u8).write_volatile(1) };
        let Exited(rounds) = sched::join(id) else {
            panic!("the mapper was killed");
        };
        let elapsed_ms = time::nanos_since_boot().saturating_sub(start) / 1_000_000;
        let ticks = time::ticks().saturating_sub(ticks_before);
        assert!(
            (1..=VMO_LOOP_MAX).contains(&rounds),
            "exit code {rounds} (-1: a call failed)"
        );
        // As in `long_debug_write_keeps_ticking` (ruling R9): at least a quarter of the ticks
        // expected at 250 Hz. Mapping with interrupts off throughout would get about one tick
        // per call, however long it ran.
        assert!(
            ticks >= elapsed_ms / 16,
            "{ticks} ticks in {elapsed_ms} ms ({rounds} rounds)"
        );
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    ktest!(preempted_syscalls_keep_registers, {
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(
            &raw const sumi_user_preserve,
            &raw const sumi_user_preserve_end,
        );
        let job = child_job();
        let start = |seed: u64| {
            let mut data = seed.to_le_bytes().to_vec();
            data.extend_from_slice(&0u64.to_le_bytes());
            data.extend_from_slice(&PRESERVE_BYTES.to_le_bytes());
            let (id, flag, _) =
                spawn_code_in(&job, code, &data, Identity::ROOT, debug_log_initial());
            (id, flag)
        };
        // Two processes with different patterns, each preempted inside its system calls, with
        // the other (and this thread) running in between.
        let programs = [start(0x1111_0000_0000_0000), start(0x2222_0000_0000_0000)];
        let preempted = |id| sched::syscall_preemptions(id).is_some_and(|n| n > 0);
        let begin = time::nanos_since_boot();
        while !programs.iter().all(|&(id, _)| preempted(id))
            && time::nanos_since_boot().saturating_sub(begin) < 10_000_000_000
        {
            sched::sleep(NAP_NS);
        }
        let counts = programs.map(|(id, _)| sched::syscall_preemptions(id));
        for (_, flag) in programs {
            // SAFETY: the flag frame is mapped in the program's space, which it only reads.
            unsafe { ((boot::hhdm_offset() + flag.as_u64() + 8) as *mut u8).write_volatile(1) };
        }
        for (id, _) in programs {
            assert_eq!(
                sched::join(id),
                Exited(0),
                "-1: a call failed, -2: a register changed"
            );
        }
        assert!(
            counts.iter().all(|n| n.is_some_and(|n| n > 0)),
            "preemptions in system calls: {counts:?}"
        );
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    ktest!(vmo_frames_released, {
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(
            &raw const sumi_user_vmo_map_exit,
            &raw const sumi_user_vmo_map_exit_end,
        );
        let run = |job: &Arc<Job>| {
            let (id, _, _) = spawn_code_in(job, code, &[], Identity::ROOT, debug_log_initial());
            sched::join(id)
        };
        // Warm up (see `loader::tests::user_process_frees_its_memory`).
        assert_eq!(run(&child_job()), Exited(0), "number of the failed step");
        let job = child_job();
        let (frames, root) = (pmm::free_frames(), Job::root().usage());
        assert_eq!(run(&job), Exited(0), "number of the failed step");
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
        assert_eq!(Job::root().usage(), root);
        assert_eq!(pmm::free_frames(), frames);
    });

    ktest!(sysret_sanitizes_user_rflags, {
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(&raw const sumi_user_rflags, &raw const sumi_user_rflags_end);
        let (id, _) = spawn_code(code, &[]);
        assert_eq!(
            sched::join(id),
            Exited(0),
            "RFLAGS bits left wrong by sysretq"
        );
    });

    ktest!(initrd_module_present, {
        // The bootloader loaded the ramdisk, and its programs are there; `bin/init` is an ELF
        // the loader accepts.
        let module = initrd_module().expect("the ramdisk module is loaded");
        let (object, archive) = initrd();
        let elf = archive.find("bin/init").expect("bin/init in the ramdisk");
        sumi_elf::parse(elf).expect("bin/init is an ELF the loader accepts");
        // (The shipped ramdisk, which this build's is, carries no demo program since `echo`
        // and `cores` moved to the services boot's.)
        for path in [
            "bin/nsd",
            "bin/supervisor",
            "bin/devd",
            "bin/virtio-blk",
            "etc/services.conf",
        ] {
            assert!(archive.find(path).is_some(), "{path} in the ramdisk");
        }
        // The memory object holds the whole module (its own frames, phase 7.8).
        assert!(object.size() >= module.len() as u64);
        let mut copy = alloc::vec![0u8; module.len()];
        object.read(0, &mut copy).expect("in range");
        assert!(copy == module, "the object holds the ramdisk");
    });

    ktest!(cores_demo_counts_exact, {
        // The boot demo (spec §2): four threads each add 1 to a counter under the futex mutex
        // 100 000 times. The total is exact, and the work was seen on more than one core.
        let job = child_job();
        let mut status = None;
        let log = crate::klog::capture(|| {
            status = Some(run_program(&job, CORES_ELF, "cores"));
        });
        assert_eq!(status, Some(Exited(0)), "captured log:\n{log}");
        let line = log
            .lines()
            .find(|l| l.starts_with("cores "))
            .unwrap_or_else(|| panic!("no line from cores; captured log:\n{log}"));
        crate::klog::kinfo!(tag: "user", "cores_demo_counts_exact: {line:?}");
        let (seen, total) = line
            .strip_prefix("cores 4 threads on cores ")
            .and_then(|rest| rest.split_once(", "))
            .unwrap_or_else(|| panic!("unexpected line {line:?}"));
        assert_eq!(total, "counter 400000 exact", "line {line:?}");
        let seen: Vec<u32> = seen
            .split(' ')
            .map(|c| c.parse().unwrap_or_else(|_| panic!("not a core: {c:?}")))
            .collect();
        assert!(
            seen.windows(2).all(|w| w[0] < w[1]),
            "the cores are listed once each, in order: {seen:?}"
        );
        assert!(
            seen.iter().all(|&c| c < crate::arch::smp::cores()),
            "{seen:?}"
        );
        if crate::arch::smp::cores() >= 2 {
            assert!(seen.len() >= 2, "the threads ran on one core: {seen:?}");
        }
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    /// Waits at most `seconds` for `process` to end; how it did.
    fn ended_within(process: &Arc<Process>, seconds: u64) -> Option<ExitStatus> {
        let me = Waitable::Process(process.clone());
        wait::wait_one(
            &me,
            SIG_EXITED,
            wait::deadline_after(seconds * 1_000_000_000),
        )
        .ok()?;
        process.status()
    }

    ktest!(heap_rules_hold, {
        // `sumi-rt`'s heap and address allocator (spec §10.1), checked by `heap_rules` in
        // ring 3 (see its exit codes). It reads its own job's usage and starts a child in a
        // job of 64 frames there (pre-flight ruling F32), which runs out of memory: the child
        // logs `out of memory` and ends with 101.
        let job = child_job();
        let elf = test_hooks::code_file(&job, TEST_HEAP_RULES_ELF);
        let mut status = None;
        let log = crate::klog::capture(|| {
            let (_, program) = process::spawn(
                &job,
                TEST_HEAP_RULES_ELF,
                "heap_rules",
                Identity::ROOT,
                alloc::vec![
                    (Object::DebugLog, DEBUG_LOG_RIGHTS),
                    // `READ` for `job_usage` (phase 7.6: `MANAGE` no longer describes).
                    (
                        Object::Job(job.clone()),
                        rights::MANAGE | rights::SPAWN | rights::READ
                    ),
                    (Object::Memory(elf), test_hooks::COPIED_CODE_RIGHTS),
                ],
                b"debug_log\0job\0elf\0",
            )
            .expect("heap_rules loads");
            status = Some(ended_within(&program, 120));
        });
        assert_eq!(
            status,
            Some(Some(Exited(0))),
            "heap_rules failed (its exit code names the check) or did not end within 120 s; \
             captured log:\n{log}"
        );
        assert!(
            log.lines().any(|l| l == "heap_oom out of memory"),
            "the child logged no `out of memory`; captured log:\n{log}"
        );
        if let Some(line) = log.lines().find(|l| l.starts_with("heap_rules ")) {
            crate::klog::kinfo!(tag: "user", "heap_rules_hold: {line:?}");
        }
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    ktest!(call_rules_hold, {
        // `sumi_rt::call` (spec §10.2), checked by `call_rules` between two of its threads:
        // replies matched by txid, the deadline, late replies discarded with their handles.
        let job = child_job();
        let (_, program) = process::spawn(
            &job,
            TEST_CALL_RULES_ELF,
            "call_rules",
            Identity::ROOT,
            alloc::vec![(Object::DebugLog, DEBUG_LOG_RIGHTS)],
            b"debug_log\0",
        )
        .expect("call_rules loads");
        assert_eq!(
            ended_within(&program, 60),
            Some(Exited(0)),
            "call_rules failed (its exit code names the check) or did not end within 60 s"
        );
        drop(program);
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    ktest!(log_rules_hold, {
        // The system log through the system calls (invariants B10, B11), checked by
        // `log_rules` from ring 3 with a debug log and the log source: levels, the kernel's
        // tags, the sanitising, the reader's rights and limit, a buffer too small.
        let job = child_job();
        let mut status = None;
        let log = crate::klog::capture(|| {
            let (_, program) = process::spawn(
                &job,
                TEST_LOG_RULES_ELF,
                "log_rules",
                Identity::ROOT,
                alloc::vec![
                    (Object::DebugLog, DEBUG_LOG_RIGHTS),
                    (
                        Object::LogSource(log::log_source()),
                        sumi_abi::LOG_SOURCE_RIGHTS
                    ),
                ],
                b"debug_log\0log_source\0",
            )
            .expect("log_rules loads");
            status = Some(ended_within(&program, 60));
        });
        assert_eq!(
            status,
            Some(Some(Exited(0))),
            "log_rules failed (its exit code names the check) or did not end within 60 s; \
             captured log:\n{log}"
        );
        assert!(
            log.lines().any(|l| l == "log_rules rules held"),
            "captured log:\n{log}"
        );
        // A debug line goes to the capture (serial) too, and its escapes are as in the ring.
        assert!(
            log.lines().any(|l| l == "log_rules log_rules at debug"),
            "captured log:\n{log}"
        );
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    ktest!(stream_rules_hold, {
        // Streams through the system calls (invariant C6), checked by `stream_rules` from
        // ring 3: order across 100 000 bytes, partial writes at the ring's capacity, end of
        // input, a closed reader, rights, flags, a faulting read, `wait_async`; then
        // `handle_info`'s ids and peers of channel and stream ends (invariant H9), and
        // `stream_peek` (a peek leaves the bytes and makes no room).
        let job = child_job();
        let mut status = None;
        let log = crate::klog::capture(|| {
            let (_, program) = process::spawn_with_log(&job, TEST_STREAM_RULES_ELF, "stream_rules")
                .expect("stream_rules loads");
            status = Some(ended_within(&program, 120));
        });
        assert_eq!(
            status,
            Some(Some(Exited(0))),
            "stream_rules failed (its exit code names the check) or did not end within 120 s; \
             captured log:\n{log}"
        );
        assert!(
            log.lines().any(|l| l == "stream_rules rules held"),
            "captured log:\n{log}"
        );
        crate::mm::heap::settle_releases();
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    /// Starts `streamwriter` in `job`, writing `a` or `b` (`letter`) to `w` through a pipe's
    /// write end (spec §11.3), after a message on `go` (or its peer's close) if given.
    fn start_writer(
        job: &Arc<Job>,
        w: &Arc<stream::End>,
        letter: &str,
        go: Option<Arc<End>>,
    ) -> Arc<Process> {
        let pipe_w = rights::WRITE | rights::WAIT | rights::DUPLICATE | rights::TRANSFER;
        let mut handles = alloc::vec![
            (Object::DebugLog, DEBUG_LOG_RIGHTS),
            (Object::Stream(w.clone()), pipe_w),
        ];
        let mut names = alloc::format!("debug_log\0{letter}\0");
        if let Some(go) = go {
            handles.push((Object::Channel(go), channel::END_RIGHTS));
            names.push_str("go\0");
        }
        let (_, program) = process::spawn(
            job,
            TEST_STREAMWRITER_ELF,
            "streamwriter",
            Identity::ROOT,
            handles,
            names.as_bytes(),
        )
        .expect("streamwriter loads");
        program
    }

    /// Reads `r` into `got` until it says `until` (`ShouldWait`: until nothing waits;
    /// `PeerClosed`: until end of input, waiting for bytes meanwhile, at most 60 s).
    fn read_stream(r: &Arc<stream::End>, got: &mut alloc::vec::Vec<u8>, until: Error) {
        let reader = Waitable::Stream(r.clone());
        let deadline = wait::deadline_after(60 * 1_000_000_000);
        let mut buf = [0u8; 512];
        loop {
            match r.read(&mut buf) {
                Ok(n) => got.extend_from_slice(&buf[..n]),
                Err(e) if e == until => return,
                Err(Error::ShouldWait) => {
                    wait::wait_one(&reader, SIG_READABLE | SIG_PEER_CLOSED, deadline)
                        .expect("the writers finish within 60 s");
                }
                Err(e) => panic!("read {} bytes, then {e:?}", got.len()),
            }
        }
    }

    /// Checks what two `streamwriter`s wrote: 100-byte records, each one writer's call whole
    /// (its letter, its number as a digit, the letter 98 times), each writer's numbered 0 to
    /// 9 in order. Returns the letters of the records, in the order they arrived.
    fn writer_records(got: &[u8]) -> alloc::vec::Vec<u8> {
        assert_eq!(got.len() % 100, 0, "{} bytes: not whole records", got.len());
        let mut next = [b'0'; 2];
        got.chunks(100)
            .enumerate()
            .map(|(i, record)| {
                let letter = record[0];
                let which = match letter {
                    b'a' => 0,
                    b'b' => 1,
                    _ => panic!("record {i} starts with {letter:#x}"),
                };
                assert_eq!(
                    record[1], next[which],
                    "record {i}: {} out of order",
                    letter as char
                );
                assert!(
                    record[2..].iter().all(|&c| c == letter),
                    "record {i}: another call's bytes inside it"
                );
                next[which] += 1;
                letter
            })
            .collect()
    }

    ktest!(stream_eof_after_every_writer, {
        // Review Focus 3: a pipe's write end duplicated into two processes. The reader sees
        // end of input only once both writers are gone, and the 2000 bytes they wrote, each
        // writer's in order: each writes ten numbered 100-byte records, one per call, so the
        // order and the promise that one call's bytes never interleave with another writer's
        // (`SYS_STREAM_WRITE`) can both fail.
        let job = child_job();
        let (w, r) = stream::create(&job).expect("room for a stream");

        // In turn: `b` waits for `go` before it writes, so `a`'s exit alone, with everything
        // it wrote read, must not end the input.
        let (go, go_theirs) = channel::create(&job).expect("room for a channel");
        let a = start_writer(&job, &w, "a", None);
        let b = start_writer(&job, &w, "b", Some(go_theirs));
        // Only the two writers hold the write end now.
        drop(w);
        assert_eq!(ended_within(&a, 60), Some(Exited(0)), "writer a");
        let mut got = alloc::vec::Vec::new();
        read_stream(&r, &mut got, Error::ShouldWait);
        assert_eq!(writer_records(&got), [b'a'; 10]);
        assert_eq!(
            r.read(&mut [0; 1]),
            Err(Error::ShouldWait),
            "end of input while b still holds the write end"
        );
        assert_eq!(r.signals() & SIG_PEER_CLOSED, 0);
        drop(go);
        read_stream(&r, &mut got, Error::PeerClosed);
        assert_eq!(ended_within(&b, 60), Some(Exited(0)), "writer b");
        let mut letters = [b'a'; 20];
        letters[10..].fill(b'b');
        assert_eq!(writer_records(&got), letters);
        drop((a, b, r));

        // At once: both write together; every record arrives whole, each writer's in order,
        // and end of input after both.
        let (w, r) = stream::create(&job).expect("room for a stream");
        let a = start_writer(&job, &w, "a", None);
        let b = start_writer(&job, &w, "b", None);
        drop(w);
        let mut got = alloc::vec::Vec::new();
        read_stream(&r, &mut got, Error::PeerClosed);
        assert_eq!(ended_within(&a, 60), Some(Exited(0)), "writer a");
        assert_eq!(ended_within(&b, 60), Some(Exited(0)), "writer b");
        assert_eq!(got.len(), 2000);
        let letters = writer_records(&got);
        assert_eq!(letters.iter().filter(|&&c| c == b'a').count(), 10);
        assert_eq!(letters.iter().filter(|&&c| c == b'b').count(), 10);
        drop((a, b, r));
        crate::mm::heap::settle_releases();
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    /// A page for a `counter`, charged to `job`.
    fn counter_page(job: &Arc<Job>) -> Arc<MemoryObject> {
        MemoryObject::create(job, 4096).expect("room for a page")
    }

    /// What the `counter` on `page` has counted so far.
    fn count(page: &MemoryObject) -> u64 {
        let mut word = [0u8; 8];
        page.read(0, &mut word).expect("in range");
        u64::from_le_bytes(word)
    }

    /// Starts `counter` in `job` on `page`, waiting for a packet on `port` first if given.
    fn start_counter(
        job: &Arc<Job>,
        page: &Arc<MemoryObject>,
        port: Option<&Arc<crate::object::port::Port>>,
    ) -> Arc<Process> {
        let mut handles = alloc::vec![(Object::Memory(page.clone()), memory::VMO_RIGHTS)];
        let mut names = alloc::string::String::from("counter\0");
        if let Some(port) = port {
            handles.push((Object::Port(port.clone()), sumi_abi::PORT_RIGHTS));
            names.push_str("port\0");
        }
        let (_, program) = process::spawn(
            job,
            TEST_COUNTER_ELF,
            "counter",
            Identity::ROOT,
            handles,
            names.as_bytes(),
        )
        .expect("counter loads");
        program
    }

    /// Sleeps until `done` holds, at most `ns`; whether it did.
    fn within(ns: u64, mut done: impl FnMut() -> bool) -> bool {
        let start = time::nanos_since_boot();
        loop {
            if done() {
                return true;
            }
            if time::nanos_since_boot().saturating_sub(start) >= ns {
                return false;
            }
            sched::sleep(NAP_NS);
        }
    }

    /// Whether the counter on `page` moves within 10 s (long, for TCG).
    fn counter_moves(page: &MemoryObject) -> bool {
        let from = count(page);
        within(10_000_000_000, || count(page) != from)
    }

    /// Whether the counter on `page` is still: two reads 50 ms apart, the first 50 ms from
    /// now, are the same.
    fn counter_still(page: &MemoryObject) -> bool {
        sched::sleep(50_000_000);
        let first = count(page);
        sched::sleep(50_000_000);
        count(page) == first
    }

    /// Whether the counter on `page`, run by `thread`, has stopped: within 10 s (long, for
    /// TCG) `thread` is blocked, and then three reads of the counter, 50 ms apart, are the same.
    /// Fails on a counter that keeps moving, however late the stop would have been noticed.
    fn counter_stopped(page: &MemoryObject, thread: sched::ThreadId) -> bool {
        if !within(10_000_000_000, || {
            sched::thread_state(thread) == Some(sched::ThreadState::Blocked)
        }) {
            return false;
        }
        let first = count(page);
        sched::sleep(50_000_000);
        let second = count(page);
        sched::sleep(50_000_000);
        first == second && second == count(page)
    }

    /// Kills `process` and waits for it to end.
    fn end(process: &Arc<Process>) {
        process.kill();
        assert!(
            matches!(ended_within(process, 10), Some(Killed { .. })),
            "{} did not end within 10 s",
            process.name
        );
    }

    ktest!(suspend_rules_hold, {
        // Job suspend tokens through the system calls (invariant J12), checked by
        // `suspend_rules` from ring 3 with `counter`s in a job of its own: a token stops the
        // counter and closing it resumes it, two tokens, a duplicate, the handle's errors, a
        // child job made while suspended, a killed job.
        let job = child_job();
        let elf = test_hooks::code_file(&job, TEST_COUNTER_ELF);
        let mut status = None;
        let log = crate::klog::capture(|| {
            let (_, program) = process::spawn(
                &job,
                TEST_SUSPEND_RULES_ELF,
                "suspend_rules",
                Identity::ROOT,
                alloc::vec![
                    (Object::DebugLog, DEBUG_LOG_RIGHTS),
                    (
                        Object::Job(job.clone()),
                        rights::MANAGE | rights::SPAWN | rights::DUPLICATE
                    ),
                    (Object::Memory(elf), test_hooks::COPIED_CODE_RIGHTS),
                ],
                b"debug_log\0job\0elf\0",
            )
            .expect("suspend_rules loads");
            status = Some(ended_within(&program, 300));
        });
        assert_eq!(
            status,
            Some(Some(Exited(0))),
            "suspend_rules failed (its exit code names the check) or did not end within 300 s; \
             captured log:\n{log}"
        );
        assert!(
            log.lines().any(|l| l == "suspend_rules rules held"),
            "captured log:\n{log}"
        );
        assert!(!job.is_suspended());
        crate::mm::heap::settle_releases();
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    ktest!(suspend_reaches_other_cores, {
        // A counter in ring 3 on another core never enters the kernel by itself: a suspend
        // reaches it through the reschedule IPI a kill sends. Its stop alone cannot tell the
        // IPI from a tick (its core's next one, within 4 ms, would stop it too), so the check
        // is the walk's own: the cores it sent an IPI (`job::LAST_TOKEN_CORES`, where it saw the
        // counter running, not where the test last saw it) are other cores, and each of them
        // took a reschedule IPI. Then the counter has stopped (blocked within 10 s, and still
        // over two samples 50 ms apart). A walk that sent no IPI fails the first check; one
        // whose IPI was lost, the second; a token that did not stop the counter, the last.
        // There is no affinity for user threads (pre-flight ruling F14): the test waits until
        // the counter runs on a core other than its own.
        let job = child_job();
        let page = counter_page(&job);
        let counter = start_counter(&job, &page, None);
        assert!(counter_moves(&page), "the counter never moved");
        let thread = counter.thread_id();
        let here = sched::this_core();
        assert!(
            within(5_000_000_000, || {
                sched::running_on(thread).is_some_and(|c| c != here)
            }),
            "the counter never ran on another core"
        );
        let ipis: Vec<u64> = sched::RESCHEDULE_IPIS
            .iter()
            .map(|n| n.load(core::sync::atomic::Ordering::Relaxed))
            .collect();
        let start = time::nanos_since_boot();
        let token = SuspendToken::new(&job, &job).expect("room for a token");
        let sent = crate::object::job::LAST_TOKEN_CORES.load(core::sync::atomic::Ordering::SeqCst);
        let stopped = counter_stopped(&page, thread);
        let took = time::nanos_since_boot().saturating_sub(start);
        crate::klog::kinfo!(tag: "job", "a suspend sent IPIs to cores {sent:#b}; stopped and still {took} ns after the token");
        assert!(
            sent != 0 && sent & (1 << here) == 0,
            "the walk sent no IPI to another core (cores {sent:#b})"
        );
        for (core, before) in ipis.iter().enumerate() {
            if sent & (1 << core) != 0 {
                assert!(
                    sched::RESCHEDULE_IPIS[core].load(core::sync::atomic::Ordering::Relaxed)
                        > *before,
                    "core {core} took no reschedule IPI"
                );
            }
        }
        assert!(stopped, "the counter did not stop ({took} ns)");
        drop(token);
        assert!(counter_moves(&page), "the counter did not resume");
        end(&counter);
        drop((counter, page));
        crate::mm::heap::settle_releases();
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    ktest!(kill_ends_a_suspended_job, {
        // Review Focus 4: a suspended job that is killed ends without waiting for its token to
        // close: SIG_EXITED on its process within 10 s (a deadline, not a speed: under
        // parallel TCG a kill can take tens of ms), the token still open throughout. A kill
        // that did not reach a stopped thread would leave it stopped while the token is open,
        // and the wait would time out.
        let job = child_job();
        let page = counter_page(&job);
        let counter = start_counter(&job, &page, None);
        assert!(counter_moves(&page), "the counter never moved");
        let token = SuspendToken::new(&job, &job).expect("room for a token");
        assert!(
            counter_stopped(&page, counter.thread_id()),
            "the counter did not stop"
        );
        let start = time::nanos_since_boot();
        job.kill();
        let me = Waitable::Process(counter.clone());
        let ended = wait::wait_one(&me, SIG_EXITED, wait::deadline_after(10_000_000_000));
        let took = time::nanos_since_boot().saturating_sub(start);
        crate::klog::kinfo!(tag: "job", "a kill of a suspended job took {took} ns");
        assert!(ended.is_ok(), "no SIG_EXITED within 10 s ({took} ns)");
        assert_eq!(
            counter.status(),
            Some(Killed {
                vector: sumi_abi::KILL_BY_MANAGE
            })
        );
        assert!(job.is_suspended(), "the token is still open");
        drop((token, me, counter, page));
        crate::mm::heap::settle_releases();
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    ktest!(holder_death_resumes, {
        // Spec §12.7: "if the shell dies, its stopped jobs resume". A ring-3 `suspender`, in a
        // job of its own, suspends J and is killed: its end closes the token, and J's counter
        // moves again.
        let j = child_job();
        let page = counter_page(&j);
        let counter = start_counter(&j, &page, None);
        assert!(counter_moves(&page), "the counter never moved");
        let holder_job = child_job();
        let (_, holder) = process::spawn(
            &holder_job,
            TEST_SUSPENDER_ELF,
            "suspender",
            Identity::ROOT,
            alloc::vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                (Object::Job(j.clone()), JOB_RIGHTS),
            ],
            b"debug_log\0job\0",
        )
        .expect("suspender loads");
        assert!(
            within(10_000_000_000, || j.is_suspended()),
            "the suspender never suspended J"
        );
        assert!(counter_still(&page), "the counter did not stop");
        end(&holder);
        assert!(
            counter_moves(&page),
            "J did not resume when its holder died"
        );
        assert!(!j.is_suspended());
        end(&counter);
        drop((holder, counter, page));
        crate::mm::heap::settle_releases();
        assert_eq!(j.usage(), sumi_abi::JobLimits::default());
        assert_eq!(holder_job.usage(), sumi_abi::JobLimits::default());
    });

    ktest!(suspended_wait_completes_then_stops, {
        // A thread in `port_wait` when its job is suspended stays there; a packet arrives and
        // its wait ends (it takes the packet), but it does not return to user mode: its
        // counter, which it starts only after the wait, stays 0 until the token closes.
        let job = child_job();
        let page = counter_page(&job);
        let port = crate::object::port::Port::new(&job).expect("room for a port");
        let counter = start_counter(&job, &page, Some(&port));
        let thread = counter.thread_id();
        assert!(
            within(10_000_000_000, || {
                sched::thread_state(thread) == Some(sched::ThreadState::Blocked)
            }),
            "the counter never blocked in port_wait"
        );
        let token = SuspendToken::new(&job, &job).expect("room for a token");
        port.queue_user(&job, sumi_abi::Packet::default())
            .expect("room for a packet");
        assert!(
            within(10_000_000_000, || port.len() == 0),
            "the waiter never took the packet"
        );
        assert!(
            within(10_000_000_000, || {
                sched::thread_state(thread) == Some(sched::ThreadState::Blocked)
            }),
            "the counter did not stop after its wait"
        );
        sched::sleep(100_000_000);
        assert_eq!(count(&page), 0, "it returned to user mode while suspended");
        drop(token);
        assert!(counter_moves(&page), "the counter did not resume");
        end(&counter);
        drop((counter, port, page));
        crate::mm::heap::settle_releases();
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    /// The screen the copy-cost measurement runs at (spec §6.4). Only its own boot asks for
    /// this mode (xtask's `blit-cost` boot, and `cargo xtask ktest` for this test); every other
    /// boot keeps the firmware's.
    const BLIT_SCREEN: (u64, u64) = (1920, 1200);

    /// How many threads `suspend_and_kill_hold_bounded`'s process parks.
    const PARKED_THREADS: usize = 128;

    ktest!(suspend_and_kill_hold_bounded, {
        // Invariant L7: a process of 128 threads, each parked in `futex_wait`, in a job of its own.
        // Suspending the job (20 walks up and down, then 20 tokens made and closed) and killing the
        // process may not hold any lock for a number of steps that grows with its threads: walking
        // them under the process's list of threads took 128 steps a hold. A suspend's walk holds
        // the job's lists lock for its one step and sends each other core at most one IPI with no
        // lock held; a kill takes the threads 16 (`KILL_BATCH`) per hold. Tokens, measured apart,
        // add only their allocation (at most a heap operation's 32 steps).
        use crate::sched::budget::{self, HEAP_STEP_BUDGET};
        let job = child_job();
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(&raw const sumi_user_park, &raw const sumi_user_park_end);
        let (parked, _) = code_process(&job, code, &[], Identity::ROOT, debug_log_initial());
        let ids: Vec<_> = (0..PARKED_THREADS)
            .map(|_| process::start_thread(&parked, CODE, STACK_TOP).expect("room for a thread"))
            .collect();
        // Every thread parked in its futex wait first: one still starting would stop at its
        // first entry to ring 3, and a walk down would then wake it (a waiter list's batch,
        // W1), not the walk's own hold being measured.
        assert!(
            within(10_000_000_000, || ids.iter().all(|&id| {
                sched::thread_state(id) == Some(sched::ThreadState::Blocked)
            })),
            "the threads did not all park"
        );
        budget::reset_max_hold();
        budget::measure_holds_here(true);
        for _ in 0..20 {
            job.suspend_walk_alone(true);
            job.suspend_walk_alone(false);
        }
        budget::measure_holds_here(false);
        let suspend_hold = budget::max_hold();
        budget::reset_max_hold();
        budget::measure_holds_here(true);
        for _ in 0..20 {
            drop(SuspendToken::new(&job, &job).expect("room for a token"));
        }
        budget::measure_holds_here(false);
        let token_hold = budget::max_hold();
        budget::reset_max_hold();
        budget::measure_holds_here(true);
        parked.kill();
        budget::measure_holds_here(false);
        let kill_hold = budget::max_hold();
        crate::klog::kinfo!(tag: "budget", "with {PARKED_THREADS} threads in a process: a suspend held a lock for at most {suspend_hold} steps, a kill {kill_hold}; a token's holds {token_hold}");
        for id in ids {
            assert_eq!(
                sched::join(id),
                Killed {
                    vector: sumi_abi::KILL_BY_MANAGE
                }
            );
        }
        assert!(!job.is_suspended());
        assert_eq!(
            suspend_hold, 1,
            "a suspend held a lock for {suspend_hold} steps"
        );
        assert!(
            (1..=process::KILL_BATCH as u64).contains(&kill_hold),
            "a kill held a lock for {kill_hold} steps"
        );
        assert!(
            (1..=HEAP_STEP_BUDGET).contains(&token_hold),
            "a token's walk or allocation held a lock for {token_hold} steps"
        );
        drop(parked);
        crate::mm::heap::settle_releases();
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    ktest!(kill_outruns_higher_levels, {
        // Invariant S11: a kill reaches its end whatever levels its victims run at. A ring-3
        // killer at level 1 kills (`job_kill`) a process of 16 × cores + 16 threads at level 16,
        // parked until a deadline and then spinning. A ktest pause holds the kill asleep right
        // after the hold that began the process's ending, before it marks any thread, until the
        // victims spin on every core: a kill not yet raised there would never run again (every
        // victim outranks it), and every later kill of that process would find it ending and
        // return. Raised before that hold, it marks them all within 2 s of waking.
        let cores = crate::arch::smp::cores() as usize;
        let victims_n = 16 * cores + 16;
        let victims_job = child_job();
        let wake_at = time::nanos_since_boot() + 600_000_000;
        let mut data = [0u8; 16];
        data[8..].copy_from_slice(&wake_at.to_le_bytes());
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(
            &raw const sumi_user_wait_then_spin,
            &raw const sumi_user_wait_then_spin_end,
        );
        let (victims, _) = code_process(
            &victims_job,
            code,
            &data,
            Identity::ROOT,
            debug_log_initial(),
        );
        let ids: Vec<_> = (0..victims_n)
            .map(|_| process::start_thread(&victims, CODE, STACK_TOP).expect("room for a thread"))
            .collect();
        // The killer, in a job whose ceiling is level 1.
        let killer_job = Job::new_child(
            &Job::root(),
            sumi_abi::JobLimits {
                max_priority: 1,
                ..sumi_abi::JobLimits::UNLIMITED
            },
            false,
        )
        .expect("room for a job");
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(
            &raw const sumi_user_job_kill,
            &raw const sumi_user_job_kill_end,
        );
        let [log] = debug_log_initial();
        let (killer, _) = code_process(
            &killer_job,
            code,
            &[],
            Identity::ROOT,
            [log, (Object::Job(victims_job.clone()), JOB_RIGHTS)],
        );
        // Asleep after its first batch until well after the victims start spinning.
        process::KILL_PAUSE_NS.store(1_000_000_000, core::sync::atomic::Ordering::SeqCst);
        let woke_at = time::nanos_since_boot() + 1_000_000_000;
        let killer_id = process::start_thread(&killer, CODE, STACK_TOP).expect("a thread");
        // Joinable threads: each has ended once it has exited (the process ends as they are
        // joined, below).
        let ended = within(3_000_000_000, || {
            ids.iter()
                .all(|&id| matches!(sched::thread_state(id), Some(sched::ThreadState::Exited(_))))
        });
        let took = time::nanos_since_boot().saturating_sub(woke_at);
        crate::klog::kinfo!(tag: "job", "a level-1 kill of {victims_n} level-16 spinners: ended {ended}, {took} ns after the kill woke");
        assert!(
            ended,
            "the kill did not end its victims within 2 s of waking"
        );
        assert_eq!(sched::join(killer_id), Exited(0));
        for id in ids {
            assert_eq!(
                sched::join(id),
                Killed {
                    vector: sumi_abi::KILL_BY_MANAGE
                }
            );
        }
        drop((victims, killer));
        crate::mm::heap::settle_releases();
        assert_eq!(victims_job.usage(), sumi_abi::JobLimits::default());
    });

    /// `n` threads of `sumi_user_wait_then_spin` in a new process of `job`, parked until
    /// `wake_at` and then spinning in ring 3 at the default level (16): the process and their
    /// ids.
    fn spinners(job: &Arc<Job>, n: usize, wake_at: u64) -> (Arc<Process>, Vec<sched::ThreadId>) {
        let mut data = [0u8; 16];
        data[8..].copy_from_slice(&wake_at.to_le_bytes());
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(
            &raw const sumi_user_wait_then_spin,
            &raw const sumi_user_wait_then_spin_end,
        );
        let (process, _) = code_process(job, code, &data, Identity::ROOT, debug_log_initial());
        let ids = (0..n)
            .map(|_| process::start_thread(&process, CODE, STACK_TOP).expect("room for a thread"))
            .collect();
        (process, ids)
    }

    /// A job below the root whose ceiling is level 1.
    fn level_one_job() -> crate::object::job::LiveJob {
        Job::new_child(
            &Job::root(),
            sumi_abi::JobLimits {
                max_priority: 1,
                ..sumi_abi::JobLimits::UNLIMITED
            },
            false,
        )
        .expect("room for a job")
    }

    ktest!(job_kill_outruns_higher_levels, {
        // Invariant S11 at job scope: a ring-3 killer at level 1 kills (`job_kill`) a job of two
        // processes, each of 4 × cores threads parked until a deadline and then spinning at
        // level 16. A ktest pause holds the kill asleep right after it has killed the first
        // process, until the second one's threads spin on every core: a kill that ran at its
        // caller's level between processes would never run again (every spinner outranks it).
        // Raised across the whole walk, it kills the second within 2 s of waking.
        let cores = crate::arch::smp::cores() as usize;
        let victims_job = child_job();
        let wake_at = time::nanos_since_boot() + 600_000_000;
        let (first, mut ids) = spinners(&victims_job, 4 * cores, wake_at);
        let (second, more) = spinners(&victims_job, 4 * cores, wake_at);
        ids.extend(more);
        let killer_job = level_one_job();
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(
            &raw const sumi_user_job_kill,
            &raw const sumi_user_job_kill_end,
        );
        let [log] = debug_log_initial();
        let (killer, _) = code_process(
            &killer_job,
            code,
            &[],
            Identity::ROOT,
            [log, (Object::Job(victims_job.clone()), JOB_RIGHTS)],
        );
        // Asleep after the first process until well after the spinners start.
        crate::object::job::WALK_PAUSE_NS
            .store(1_000_000_000, core::sync::atomic::Ordering::SeqCst);
        let woke_at = time::nanos_since_boot() + 1_000_000_000;
        let killer_id = process::start_thread(&killer, CODE, STACK_TOP).expect("a thread");
        let ended = within(3_000_000_000, || {
            ids.iter()
                .all(|&id| matches!(sched::thread_state(id), Some(sched::ThreadState::Exited(_))))
        });
        let took = time::nanos_since_boot().saturating_sub(woke_at);
        crate::object::job::WALK_PAUSE_NS.store(0, core::sync::atomic::Ordering::SeqCst);
        crate::klog::kinfo!(tag: "job", "a level-1 kill of a job of two processes of {} level-16 spinners: ended {ended}, {took} ns after the kill woke", 4 * cores);
        if !ended {
            // Tidy up at the kernel level, so the failure is reported, not a hang.
            victims_job.kill();
        }
        assert!(
            ended,
            "the kill did not end the second process within 2 s of waking"
        );
        assert_eq!(sched::join(killer_id), Exited(0));
        for id in ids {
            assert_eq!(
                sched::join(id),
                Killed {
                    vector: sumi_abi::KILL_BY_MANAGE
                }
            );
        }
        drop((first, second, killer));
        assert_eq!(victims_job.usage(), sumi_abi::JobLimits::default());
    });

    ktest!(job_suspend_outruns_higher_levels, {
        // Invariant S11 for a suspend: a ring-3 `suspender` at level 1 suspends a job T whose
        // child job C runs 4 × cores threads parked until a deadline and then spinning at level
        // 16. A ktest pause holds the token's walk asleep right after it has stepped T, until
        // C's threads spin on every core: a walk that ran at its caller's level between jobs
        // would never step C (every spinner outranks it). Raised across the whole walk, it
        // steps C and C's spinners stop within 2 s of the walk waking.
        let cores = crate::arch::smp::cores() as usize;
        let t = child_job();
        let c = Job::new_child(&t, sumi_abi::JobLimits::UNLIMITED, false).expect("room for a job");
        let wake_at = time::nanos_since_boot() + 600_000_000;
        let (victims, ids) = spinners(&c, 4 * cores, wake_at);
        let holder_job = level_one_job();
        crate::object::job::WALK_PAUSE_NS
            .store(1_000_000_000, core::sync::atomic::Ordering::SeqCst);
        let woke_at = time::nanos_since_boot() + 1_000_000_000;
        let (_, holder) = process::spawn(
            &holder_job,
            TEST_SUSPENDER_ELF,
            "suspender",
            Identity::ROOT,
            alloc::vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                (Object::Job(t.clone()), JOB_RIGHTS),
            ],
            b"debug_log\0job\0",
        )
        .expect("suspender loads");
        // Past the walk's wake, the spinners' futex waits have ended: a spinner blocked now is
        // stopped by the token (C counted) and not in its wait.
        while time::nanos_since_boot() < woke_at {
            sched::sleep(NAP_NS);
        }
        let stopped = within(2_000_000_000, || {
            c.suspend_count() == 1
                && ids
                    .iter()
                    .all(|&id| sched::thread_state(id) == Some(sched::ThreadState::Blocked))
        });
        let took = time::nanos_since_boot().saturating_sub(woke_at);
        crate::object::job::WALK_PAUSE_NS.store(0, core::sync::atomic::Ordering::SeqCst);
        crate::klog::kinfo!(tag: "job", "a level-1 suspend of a job whose child runs {} level-16 spinners: stopped {stopped}, {took} ns after the walk woke", 4 * cores);
        // Tidy up at the kernel level either way: the kill wins over the token.
        c.kill();
        for &id in &ids {
            assert_eq!(
                sched::join(id),
                Killed {
                    vector: sumi_abi::KILL_BY_MANAGE
                }
            );
        }
        assert!(
            stopped,
            "C's spinners did not stop within 2 s of the walk waking"
        );
        assert!(t.is_suspended() && c.is_suspended());
        end(&holder);
        assert!(
            within(10_000_000_000, || !t.is_suspended() && !c.is_suspended()),
            "the holder's end did not close its token"
        );
        drop((victims, holder));
        assert_eq!(c.usage(), sumi_abi::JobLimits::default());
        assert_eq!(holder_job.usage(), sumi_abi::JobLimits::default());
    });

    ktest!(self_suspension_stops_the_caller, {
        // Unix-like (`kill -STOP $$`): a ring-3 program that suspends its own job stops at the
        // end of that call and stays stopped, its own token holding it, until it is killed.
        // The kill ends it, and its end closes the token: the job resumes.
        let job = child_job();
        // SAFETY: taking the addresses of linker symbols.
        let code = bytes(
            &raw const sumi_user_job_suspend,
            &raw const sumi_user_job_suspend_end,
        );
        let [log] = debug_log_initial();
        let (caller, _) = code_process(
            &job,
            code,
            &[],
            Identity::ROOT,
            [log, (Object::Job(job.clone()), JOB_RIGHTS)],
        );
        let id = process::start_thread(&caller, CODE, STACK_TOP).expect("a thread");
        assert!(
            within(10_000_000_000, || job.is_suspended()),
            "the job was never suspended"
        );
        // Had the call returned to ring 3, the program would exit with its result at once.
        sched::sleep(100_000_000);
        assert_eq!(caller.status(), None, "the caller did not stop");
        job.kill();
        assert_eq!(
            sched::join(id),
            Killed {
                vector: sumi_abi::KILL_BY_MANAGE
            }
        );
        assert!(
            within(10_000_000_000, || !job.is_suspended()),
            "the caller's end did not close its token"
        );
        drop(caller);
        crate::mm::heap::settle_releases();
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    ktest!(blit_cost, {
        // The copy-cost measurement (spec §6.4, plan 7a Task 1): `blit_cost` copies to the
        // framebuffer as `dispd` will, logs each case's median time, and exits with 0 only if
        // every copy's CRC matched. At another screen size it would measure something else,
        // so a boot at another mode (the full test boot) skips it.
        let fb = crate::klog::kept_framebuffer().expect("a framebuffer");
        if (fb.width as u64, fb.height as u64) != BLIT_SCREEN {
            crate::klog::kinfo!(
                tag: "user",
                "blit_cost: the screen is {}x{}, not 1920x1200; measured in its own boot",
                fb.width,
                fb.height
            );
            return;
        }
        // It claims the screen through the framebuffer object, as `dispd` will (ruling F20).
        let screen = framebuffer::framebuffer().expect("the framebuffer object");
        let job = child_job();
        let mut status = None;
        let log = crate::klog::capture(|| {
            let (_, program) = process::spawn(
                &job,
                TEST_BLIT_COST_ELF,
                "blit_cost",
                Identity::ROOT,
                alloc::vec![
                    (Object::DebugLog, DEBUG_LOG_RIGHTS),
                    (Object::Framebuffer(screen), FRAMEBUFFER_RIGHTS),
                ],
                b"debug_log\0framebuffer\0",
            )
            .expect("blit_cost loads");
            status = Some(ended_within(&program, 120));
        });
        assert_eq!(
            status,
            Some(Some(Exited(0))),
            "blit_cost failed (1: a copy's CRC did not match; others: see the program) or did \
             not end within 120 s; captured log:\n{log}"
        );
        assert!(
            log.lines()
                .any(|l| l.starts_with("blit_cost frame 1920x1170 ")),
            "blit_cost logged no measurement; captured log:\n{log}"
        );
        // Its claim ended with it: the kernel took the screen back.
        assert!(!screen.is_claimed() && !crate::klog::screen_handed_over());
        assert!(log.lines().any(|l| l == TAKEN_BACK), "captured log:\n{log}");
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    /// The kernel's warning when it takes the screen back, as `klog::capture` shows it.
    const TAKEN_BACK: &str = "fb display manager ended; the kernel draws the log again";

    ktest!(framebuffer_handover_and_takeback, {
        // The claim of the screen (spec §6.2, invariant B12), checked by `fb_rules` from ring 3
        // with the framebuffer and a debug log: the claim's rules and errors, the claim kept
        // while a mapping lives. While it holds the screen, a kernel line reaches serial and
        // the log ring but not the screen (the cells drawn do not move); once it has ended the
        // kernel takes the screen back, says so, and draws again.
        let screen = framebuffer::framebuffer().expect("the framebuffer object");
        let info = screen.info();
        let job = child_job();
        let mut sampled = 0;
        let mut status = None;
        let log = crate::klog::capture(|| {
            let (_, program) = process::spawn(
                &job,
                TEST_FB_RULES_ELF,
                "fb_rules",
                Identity::ROOT,
                alloc::vec![
                    (Object::DebugLog, DEBUG_LOG_RIGHTS),
                    (Object::Framebuffer(screen), FRAMEBUFFER_RIGHTS),
                ],
                b"debug_log\0framebuffer\0",
            )
            .expect("fb_rules loads");
            // While it runs: once per hand-over, log a line and look at the cells drawn and
            // the ring. A look counts only if that one hand-over spanned it.
            let deadline = time::nanos_since_boot() + 60_000_000_000;
            let mut looked_at = None;
            while program.status().is_none() && time::nanos_since_boot() < deadline {
                let over = crate::klog::hand_overs();
                if crate::klog::screen_handed_over() && looked_at != Some(over) {
                    let cells = crate::klog::screen_cells();
                    let from = crate::log_ring::published();
                    crate::klog::kinfo!(tag: "fbtest", "logged while the screen is claimed");
                    let after = crate::klog::screen_cells();
                    if crate::klog::screen_handed_over() && crate::klog::hand_overs() == over {
                        assert_eq!(after, cells, "a line was drawn on a claimed screen");
                        let mut kept = false;
                        crate::log_ring::last_records_unlocked(64, |r| {
                            kept |= r.tag == "fbtest" && r.seq >= from;
                        });
                        assert!(kept, "the line did not reach the log ring");
                        sampled += 1;
                        looked_at = Some(over);
                    }
                }
                sched::sleep(5 * NAP_NS);
            }
            status = Some(ended_within(&program, 10));
        });
        assert_eq!(
            status,
            Some(Some(Exited(0))),
            "fb_rules failed (its exit code names the check) or did not end within 60 s; \
             captured log:\n{log}"
        );
        assert!(
            sampled > 0,
            "never saw the screen claimed; captured log:\n{log}"
        );
        assert!(
            log.lines()
                .any(|l| l == "fbtest logged while the screen is claimed"),
            "the line did not reach serial; captured log:\n{log}"
        );
        // It claimed this screen, painted it, and had its claim taken back twice (after the
        // first claim's mapping went, and at its exit).
        let claimed = alloc::format!(
            "fb_rules claimed {}x{} stride {} size {}",
            info.width,
            info.height,
            info.stride,
            info.size
        );
        assert!(
            log.lines().any(|l| l == claimed),
            "{claimed:?}; captured log:\n{log}"
        );
        assert!(
            log.lines().any(|l| l == "fb_rules painted"),
            "captured log:\n{log}"
        );
        assert!(
            log.lines().filter(|&l| l == TAKEN_BACK).count() >= 2,
            "captured log:\n{log}"
        );
        // The kernel draws again.
        assert!(!screen.is_claimed() && !crate::klog::screen_handed_over());
        let cells = crate::klog::screen_cells();
        crate::klog::kinfo!(tag: "fbtest", "drawn again");
        assert_ne!(crate::klog::screen_cells(), cells, "the line was not drawn");
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });

    ktest!(ns_end_to_end, {
        // The namespace service (spec §11) with `ns_bootstub` as its `/boot` server, checked
        // by `ns_rules` over the admin connection (see its exit codes), Review Focus 4's
        // `nsd_survives_garbage` included. `nsd` (and the stub) must still run afterwards; then
        // the job is killed and must hold nothing.
        let job = child_job();
        let (boot_client, boot_server) = channel::create(&job).expect("a channel");
        let (admin_client, admin_server) = channel::create(&job).expect("a channel");
        let log_handle = || (Object::DebugLog, DEBUG_LOG_RIGHTS);
        let end = |e| (Object::Channel(e), channel::END_RIGHTS);
        let mut outcome = None;
        let log = crate::klog::capture(|| {
            let (_, stub) = process::spawn(
                &job,
                TEST_NS_BOOTSTUB_ELF,
                "ns_bootstub",
                Identity::ROOT,
                alloc::vec![log_handle(), end(boot_server)],
                b"debug_log\0outgoing\0",
            )
            .expect("ns_bootstub loads");
            let (_, nsd) = process::spawn(
                &job,
                NSD_ELF,
                "nsd",
                Identity::ROOT,
                alloc::vec![log_handle(), end(boot_client), end(admin_server)],
                b"debug_log\0boot\0admin\0",
            )
            .expect("nsd loads");
            let (_, rules) = process::spawn(
                &job,
                TEST_NS_RULES_ELF,
                "ns_rules",
                Identity::ROOT,
                alloc::vec![log_handle(), end(admin_client)],
                b"debug_log\0admin\0",
            )
            .expect("ns_rules loads");
            let rules_status = ended_within(&rules, 180);
            let running = (nsd.status(), stub.status());
            job.kill();
            let ended = (ended_within(&nsd, 10), ended_within(&stub, 10));
            outcome = Some((rules_status, running, ended));
        });
        let Some((rules_status, running, ended)) = outcome else {
            panic!("nothing ran; captured log:\n{log}");
        };
        assert_eq!(
            rules_status,
            Some(Exited(0)),
            "ns_rules failed (its exit code names the check) or did not end within 180 s; \
             captured log:\n{log}"
        );
        assert_eq!(
            running,
            (None, None),
            "nsd or ns_bootstub ended; captured log:\n{log}"
        );
        assert!(
            log.lines().any(|l| l == "nsd namespace up"),
            "no `nsd namespace up`; captured log:\n{log}"
        );
        assert!(
            log.lines().any(|l| l == "ns_rules all checks passed"),
            "captured log:\n{log}"
        );
        let killed = Some(Killed {
            vector: sumi_abi::KILL_BY_MANAGE,
        });
        assert_eq!(
            ended,
            (killed, killed),
            "the kill did not end both within 10 s"
        );
        assert_eq!(job.usage(), sumi_abi::JobLimits::default());
    });
}
