//! `READ` on jobs and `process_info` (system call 78, phase 7.6; invariants J5, J10, J14, L7):
//! a program's view (`procinfo_rules`, in ring 3, one part per test) and the kernel's own
//! counts (the resident pages of an address space against a walk of its page tables).

use crate::arch::vm::{VirtAddr,PageTableFlags};
use alloc::string::String;
use alloc::sync::Arc;

use sumi_abi::JobLimits;

use super::{Exited, child_job, ended_within, start_with};
use crate::ktest::ktest;
use crate::mm::vmm::{Access, AddressSpace};
use crate::object::job::{Job, LiveJob};
use crate::object::memory::MemoryObject;
use crate::object::{APP_JOB_RIGHTS, DEBUG_LOG_RIGHTS, JOB_RIGHTS, Object};
use crate::sched::ExitStatus;
use crate::user::TEST_PROCINFO_RULES_ELF;
use crate::user::identity::Identity;
use crate::user::process::Process;
use crate::user::test_hooks;

const PAGE: u64 = 4096;

/// Starts the part `part` of `procinfo_rules` in `job`, with the debug log, `job` itself (with
/// `JOB_RIGHTS`; `APP_JOB_RIGHTS` for `fields`, which starts an app to check `handle_info`'s
/// job ids against the app the kernel gives its process), the program's own file handed over
/// as code (`elf`, to start its `idle` children from) and one more handle named `part`.
fn start_part(job: &LiveJob, part: &str) -> Arc<Process> {
    let job_rights = if part == "fields" {
        APP_JOB_RIGHTS
    } else {
        JOB_RIGHTS
    };
    let elf = test_hooks::code_file(job, TEST_PROCINFO_RULES_ELF);
    let mut names = b"debug_log\0job\0elf\0".to_vec();
    names.extend_from_slice(part.as_bytes());
    names.push(0);
    start_with(
        job,
        TEST_PROCINFO_RULES_ELF,
        "procinfo_rules",
        alloc::vec![
            (Object::DebugLog, DEBUG_LOG_RIGHTS),
            (Object::Job(job.clone()), job_rights),
            (Object::Memory(elf), test_hooks::COPIED_CODE_RIGHTS),
            (Object::DebugLog, DEBUG_LOG_RIGHTS),
        ],
        &names,
    )
}

/// Runs the part `part` of `procinfo_rules` in a job of its own to its end; how it ended, what
/// was logged meanwhile, the process and its job.
fn run_part(part: &str) -> (Option<ExitStatus>, String, Arc<Process>, LiveJob) {
    let job = child_job();
    let mut ran = None;
    let log = crate::klog::capture(|| {
        let process = start_part(&job, part);
        ran = Some((ended_within(&process, 120), process));
    });
    let (status, process) = ran.expect("the part ran");
    (status, log, process, job)
}

/// Runs the part `part` and asserts that every check held, that it said so, and that its job
/// is back to nothing once the process is gone. Returns the log and the process's pid.
fn assert_part_holds(part: &str) -> (String, u64) {
    let (status, log, process, job) = run_part(part);
    assert_eq!(
        status,
        Some(Exited(0)),
        "the number of the first check of `{part}` that failed (or it did not end); log:\n{log}"
    );
    let said = alloc::format!("procinfo_rules: {part} held");
    assert!(log.contains(&said), "no `{said}` in:\n{log}");
    let pid = process.pid;
    drop(process);
    assert_eq!(job.usage(), JobLimits::default(), "what `{part}` left");
    (log, pid)
}

ktest!(read_only_job_lists_and_describes, {
    // A `READ`-only duplicate lists (`job_list`), describes (`job_info`, `job_usage`,
    // `process_info`) and does nothing else (`job_kill`, `job_open_process`, `spawn`,
    // `job_suspend`, `job_create`: AccessDenied); `MANAGE` without `READ` lists and describes
    // nothing, but still acts. Then `process_info`'s own errors, in order (checks from 1).
    assert_part_holds("rights");
});

ktest!(process_info_stays_in_the_subtree, {
    // A sibling job's process, and one above the handle's job, are not found (`Invalid`); a
    // child job's is; one that has ended and released what it held is found through no
    // handle (checks from 100).
    assert_part_holds("subtree");
});

ktest!(process_info_fields, {
    // A child's pid, name, command line (with multibyte characters), uid, gid and app as it
    // was started; one thread, two while a second lives, one again once it has ended; and
    // `PROCESS_SUSPENDED` while a token holds the child's job, `PROCESS_RUNNING` after
    // (checks from 200). The program's own pid, app, uid and gid, as it read them, are the
    // kernel's. `handle_info` (invariant H9): a process handle's id is its pid, a job's its
    // job id; a job made with `JOB_NEW_APP` has its id as its process's app, jobs made
    // without it do not (checks 224 to 232).
    let (log, pid) = assert_part_holds("fields");
    let root = Identity::ROOT;
    let said = alloc::format!(
        "procinfo_rules: me pid {pid} app {} uid {} gid {}",
        Job::root().app(),
        root.uid,
        root.gid
    );
    assert!(log.contains(&said), "no `{said}` in:\n{log}");
});

ktest!(cpu_time_grows_and_keeps_ended_threads, {
    // A thread that spins for 200 ms by the clock raises its process's CPU time by at least
    // 100 ms while it lives, and once it has ended and been reaped the time read is no less
    // than what it read last (checks from 300).
    assert_part_holds("cpu");
});

ktest!(cmdline_checked_and_charged, {
    // `spawn` refuses a command line past 256 bytes, with a control or a bidi override, or
    // not UTF-8 (`Invalid`), or not readable (`Fault`); takes one of 256 bytes and shows it
    // whole; and charges it to the child's job: 17 children with one have at least 256 more
    // kernel bytes than 17 without (checks from 400).
    assert_part_holds("cmdline");
});

ktest!(handle_info_hides_a_job_id_without_read, {
    // `handle_info` tells a job's id only through a handle with `READ` (ruling R9, invariant
    // H9): duplicates of the part's job narrowed to `TRANSFER`, to no rights, or to every
    // right of `JOB_RIGHTS` but `READ` read id 0 with kind job, their own rights and no peer;
    // one with `READ` alone reads the job's id; a child job made through it likewise (checks
    // from 500). The id read through the full handle is the kernel's id of the part's job.
    let (status, log, process, job) = run_part("jobid");
    assert_eq!(
        status,
        Some(Exited(0)),
        "the number of the first check of `jobid` that failed (or it did not end); log:\n{log}"
    );
    assert!(
        log.contains("procinfo_rules: jobid held"),
        "no `procinfo_rules: jobid held` in:\n{log}"
    );
    let said = alloc::format!("procinfo_rules: job id {}", job.id());
    assert!(log.contains(&said), "no `{said}` in:\n{log}");
    drop(process);
    assert_eq!(job.usage(), JobLimits::default(), "what `jobid` left");
});

/// A memory object of `pages` pages charged to `job`, each page written (so present).
fn pages_object(job: &Arc<Job>, pages: u64) -> Arc<MemoryObject> {
    let vmo = MemoryObject::create(job, pages * PAGE).expect("room for a memory object");
    for page in 0..pages {
        vmo.write(page * PAGE, &[0x5a; PAGE as usize])
            .expect("in range");
    }
    vmo
}

ktest!(resident_equals_a_walk, {
    // After each way a user page-table entry changes, the address space's count of resident
    // pages (read through the handle a process keeps, without the lock) equals a walk of its
    // page tables, device memory left out of both (the walk leaves out the pages of records
    // whose object is physical, and checks that exactly those carry the device bit).
    const A: u64 = 0x1000_0000;
    const B: u64 = 0x2000_0000;
    const C: u64 = 0x3000_0000;
    const D: u64 = 0x4000_0000;
    const E: u64 = 0x5000_0000;
    const F: u64 = 0x6000_0000;
    let job = child_job();
    let mut space = AddressSpace::new_user(&job).expect("room for an address space");
    let resident = space.resident();
    let step = |space: &AddressSpace, what: &str, pages: u64| {
        let walked = space.resident_by_walk();
        assert_eq!(
            (resident.pages(), walked),
            (pages, pages),
            "resident pages (counted, walked) after {what}"
        );
    };
    step(&space, "nothing", 0);
    // `vmo_map`: every page of the object.
    let three = pages_object(&job, 3);
    space
        .map_object(VirtAddr::new(A), &three, Access::ReadWrite)
        .expect("free");
    step(&space, "map_object", 3);
    // `vmo_map_range`: two pages of a four-page object.
    let four = pages_object(&job, 4);
    drop(
        space
            .map_range(B, &four, 1, 2, Access::Read, false)
            .expect("free"),
    );
    step(&space, "map_range", 5);
    // A fill-on-touch object: mapped with no page, then two pages touched.
    let touched = MemoryObject::create_on_touch(&job, 4 * PAGE).expect("room");
    space
        .map_object(VirtAddr::new(C), &touched, Access::ReadWrite)
        .expect("free");
    step(&space, "map_object of a fill-on-touch object", 5);
    space.fill(VirtAddr::new(C), true).expect("fillable");
    space
        .fill(VirtAddr::new(C + 2 * PAGE + 8), false)
        .expect("fillable");
    step(&space, "two touches", 7);
    // A touch of a page that is there changes nothing.
    space.fill(VirtAddr::new(C), true).expect("fillable");
    step(&space, "a touch of a page that is there", 7);
    // `vm_give_back`: one page of the two, and a page never touched.
    assert_eq!(space.give_back(VirtAddr::new(C), 2 * PAGE), Ok(1));
    step(&space, "give_back", 6);
    // `vm_unmap`: the middle page of the first mapping.
    drop(space.unmap_range(A + PAGE, PAGE).expect("mapped"));
    step(&space, "unmap_range", 5);
    // `MAP_REPLACE`: the two pages at B become another object's, and one free page after
    // them is taken too.
    let other = pages_object(&job, 3);
    drop(
        space
            .map_range(B, &other, 0, 3, Access::Read, true)
            .expect("removable"),
    );
    step(&space, "map_range with MAP_REPLACE", 6);
    // Device memory, by `vmo_map` and by `vmo_map_range`: not counted.
    let device =
        MemoryObject::create_physical(&job, crate::object::memory::TEST_DEVICE_BASE, 2 * PAGE)
            .expect("a free range");
    space
        .map_object(VirtAddr::new(D), &device, Access::ReadWrite)
        .expect("free");
    step(&space, "map_object of device memory", 6);
    drop(
        space
            .map_range(E, &device, 1, 1, Access::Read, false)
            .expect("free"),
    );
    step(&space, "map_range of device memory", 6);
    // A device page replaced by RAM counts; RAM replaced by a device page stops counting.
    drop(
        space
            .map_range(E, &four, 0, 1, Access::Read, true)
            .expect("removable"),
    );
    step(&space, "device memory replaced by RAM", 7);
    drop(
        space
            .map_range(B, &device, 0, 1, Access::Read, true)
            .expect("removable"),
    );
    step(&space, "RAM replaced by device memory", 6);
    // `vmo_unmap` of a whole record: of RAM, then of device memory.
    space
        .unmap_object(VirtAddr::new(A))
        .expect("a record starts there");
    step(&space, "unmap_object", 5);
    space
        .unmap_object(VirtAddr::new(D))
        .expect("a record starts there");
    step(&space, "unmap_object of device memory", 5);
    // The address space's own page (`map_new`, as the loader makes a program's data).
    let flags = PageTableFlags::PRESENT
        | PageTableFlags::USER_ACCESSIBLE
        | PageTableFlags::WRITABLE
        | PageTableFlags::NO_EXECUTE;
    space.map_new(VirtAddr::new(F), flags).expect("room");
    step(&space, "map_new", 6);
    // Gone with the address space; the count is still there to read.
    drop(space);
    assert_eq!(resident.pages(), 0, "resident pages once the space is gone");
    drop((three, four, touched, other, device));
    drop(resident);
    assert_eq!(job.usage(), JobLimits::default());
});
