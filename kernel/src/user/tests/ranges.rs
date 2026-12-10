//! Mappings by page range (`vmo_map_range`, `vm_unmap` and `vm_protect`: system calls 74 to
//! 76, phase 7.7; invariants M13, M14, M4, M5, M6): a program's view (`range_rules` and
//! `range_race`, in ring 3) and the kernel's own (the page tables, the records' counts on
//! their objects, and what a call leaves when the job cannot pay for it).

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use sumi_abi::{JobLimits, SYSIMAGE_RIGHTS, VMO_SLICE_RIGHTS, rights};
use x86_64::VirtAddr;
use x86_64::structures::paging::PageTableFlags;

use super::{Exited, Killed, child_job, ended, ended_within, receive, send, start_with};
use crate::ktest::ktest;
use crate::mm::vmm::Access;
use crate::object::channel::{self, End};
use crate::object::job::{Job, LiveJob};
use crate::object::memory::{self, MemoryObject};
use crate::object::{DEBUG_LOG_RIGHTS, JOB_RIGHTS, Object};
use crate::sched::ExitStatus;
use crate::user::process::Process;
use crate::user::{TEST_RANGE_RACE_ELF, TEST_RANGE_RULES_ELF, sysimage};

const PAGE: u64 = 4096;
/// Where `range_rules` and `range_race` map (their `A` and `B`).
const A: u64 = 0x1000_0000;
const B: u64 = 0x2000_0000;
/// The end of user space.
const USER_TOP: u64 = sumi_elf::USER_TOP;

/// The flags of a page user code reads, and no more.
const USER: PageTableFlags = PageTableFlags::PRESENT.union(PageTableFlags::USER_ACCESSIBLE);

/// A memory object of `pages` pages charged to `job`, page `p` filled with `first + p`.
fn pages_object(job: &Arc<Job>, pages: u64, first: u8) -> Arc<MemoryObject> {
    let vmo = MemoryObject::create(job, pages * PAGE).expect("room for a memory object");
    for page in 0..pages {
        vmo.write(page * PAGE, &[first + page as u8; PAGE as usize])
            .expect("in range");
    }
    vmo
}

/// A memory object of `pages` pages of code: page `p` is a function that returns `42 + p`
/// (`mov eax, 42 + p; ret`). Nothing is given `WRITE` on it.
fn code_object(job: &Arc<Job>, pages: u64) -> Arc<MemoryObject> {
    let vmo = MemoryObject::create(job, pages * PAGE).expect("room for a memory object");
    for page in 0..pages {
        vmo.write(page * PAGE, &[0xb8, 42 + page as u8, 0, 0, 0, 0xc3])
            .expect("in range");
    }
    vmo
}

/// Runs the part `part` of `range_rules` in `job` to its end, with the debug log and one
/// more handle named `part`: the job itself (with `JOB_RIGHTS`) if `own_job`, else any
/// object. How it ended, and what was logged meanwhile.
fn run_part(job: &LiveJob, part: &str, own_job: bool) -> (Option<ExitStatus>, String) {
    let mut names = b"debug_log\0".to_vec();
    names.extend_from_slice(part.as_bytes());
    names.push(0);
    let named = if own_job {
        (Object::Job(job.clone()), JOB_RIGHTS)
    } else {
        (Object::DebugLog, DEBUG_LOG_RIGHTS)
    };
    let mut result = None;
    let log = crate::klog::capture(|| {
        let process = start_with(
            job,
            TEST_RANGE_RULES_ELF,
            "range_rules",
            alloc::vec![(Object::DebugLog, DEBUG_LOG_RIGHTS), named],
            &names,
        );
        result = Some(ended_within(&process, 60));
    });
    (result.flatten(), log)
}

/// Starts the part `part` of `range_rules` in `job` with a channel to the test (`ctl`) and
/// `objects`, each a memory object with its rights and its name; the process and our end.
fn start_part(
    job: &Arc<Job>,
    part: &str,
    objects: &[(&Arc<MemoryObject>, u32, &str)],
) -> (Arc<Process>, Arc<End>) {
    let (ours, theirs) = channel::create(job).expect("room for a channel");
    let mut names = b"debug_log\0ctl\0".to_vec();
    let mut handles = alloc::vec![
        (Object::DebugLog, DEBUG_LOG_RIGHTS),
        (Object::Channel(theirs), channel::END_RIGHTS),
    ];
    for (object, rights, name) in objects {
        handles.push((Object::Memory((*object).clone()), *rights));
        names.extend_from_slice(name.as_bytes());
        names.push(0);
    }
    // The part's own name, for any object.
    handles.push((Object::DebugLog, DEBUG_LOG_RIGHTS));
    names.extend_from_slice(part.as_bytes());
    names.push(0);
    let process = start_with(job, TEST_RANGE_RULES_ELF, "range_rules", handles, &names);
    (process, ours)
}

/// Waits for `process` to say `step` on `ctl`.
fn said(ctl: &Arc<End>, step: &[u8], process: &Arc<Process>) {
    let got = receive(ctl).unwrap_or_else(|| {
        panic!(
            "no `{}`: range_rules ended with {:?} (the number of its first failed check)",
            core::str::from_utf8(step).unwrap_or("?"),
            ended(process)
        )
    });
    assert_eq!(
        core::str::from_utf8(&got),
        core::str::from_utf8(step),
        "the step range_rules is at"
    );
}

/// The frame and the flags `addr` is mapped with in `process`, if it is mapped.
fn mapped_at(process: &Process, addr: u64) -> Option<(x86_64::PhysAddr, PageTableFlags)> {
    process.space().translate(VirtAddr::new(addr))
}

/// Asserts that `addr` of `process` maps page `page` of `object` with exactly `flags`
/// (among present, user, writable and no-execute).
fn assert_maps(
    process: &Process,
    addr: u64,
    object: &MemoryObject,
    page: u64,
    flags: PageTableFlags,
) {
    let seen = PageTableFlags::PRESENT
        | PageTableFlags::USER_ACCESSIBLE
        | PageTableFlags::WRITABLE
        | PageTableFlags::NO_EXECUTE;
    let (frame, have) = mapped_at(process, addr)
        .unwrap_or_else(|| panic!("{addr:#x} is not mapped (page {page} of the object)"));
    assert_eq!(
        (frame, have & seen),
        (object.frame(page), flags),
        "{addr:#x}"
    );
}

/// Asserts that `process` ended with 0, the number of no failed check.
fn assert_held(process: &Arc<Process>) {
    assert_eq!(
        ended(process),
        Some(Exited(0)),
        "the number of the first range rule that failed (or it did not end)"
    );
}

ktest!(map_range_places_pages, {
    // Three pages of a six-page object at a chosen address read the right bytes, and the
    // pages before and after stay unmapped; one more page of it elsewhere, writable, and one
    // at the last page of user space. `range_rules` reads them; the page tables and the
    // object's counts are read here.
    let job = child_job();
    let six = pages_object(&job, 6, 0x10);
    let (process, ctl) = start_part(&job, "places", &[(&six, memory::VMO_RIGHTS, "six")]);
    said(&ctl, b"mapped", &process);
    let read = USER | PageTableFlags::NO_EXECUTE;
    for i in 0..3 {
        assert_maps(&process, A + PAGE + i * PAGE, &six, 2 + i, read);
    }
    assert_eq!(mapped_at(&process, A), None);
    assert_eq!(mapped_at(&process, A + 4 * PAGE), None);
    assert_maps(&process, B, &six, 5, read | PageTableFlags::WRITABLE);
    assert_eq!(mapped_at(&process, B + PAGE), None);
    assert_maps(&process, USER_TOP - PAGE, &six, 3, read);
    // Three records, each counted by its own access.
    assert_eq!((six.mappings(), six.writable()), (3, 1));
    send(&ctl, b"end");
    assert_held(&process);
    assert_eq!((six.mappings(), six.writable()), (0, 0));
    drop((process, ctl, six));
    assert_eq!(job.usage(), JobLimits::default());
});

ktest!(map_range_refusals, {
    // Every `Invalid` and `AccessDenied` of `vmo_map_range`, and the order of its checks
    // (`range_rules`' checks from 100); nothing it refused left anything behind.
    let job = child_job();
    let (result, log) = run_part(&job, "refusals", false);
    assert_eq!(
        result,
        Some(Exited(0)),
        "number of the first refusal that failed (or it did not end); log:\n{log}"
    );
    assert_eq!(job.usage(), JobLimits::default());
});

ktest!(replace_swaps_pages, {
    // `MAP_REPLACE`: a range of one object's mapping becomes another object's pages; the
    // old bytes are gone, the neighbours intact, and the first object's frames are freed
    // when its last page goes (`range_rules` counts its job's frames; checks from 200).
    // Run twice, the first time to warm up: after the second, every frame is back.
    let (result, log) = run_part(&child_job(), "replace", true);
    assert_eq!(
        result,
        Some(Exited(0)),
        "the warm-up: number of the first check that failed; log:\n{log}"
    );
    let job = child_job();
    let (frames, root) = (crate::mm::pmm::free_frames(), Job::root().usage());
    let process = start_with(
        &job,
        TEST_RANGE_RULES_ELF,
        "range_rules",
        alloc::vec![(Object::Job(job.clone()), JOB_RIGHTS)],
        b"replace\0",
    );
    assert_eq!(ended_within(&process, 60), Some(Exited(0)));
    drop(process);
    assert_eq!(job.usage(), JobLimits::default());
    assert_eq!(Job::root().usage(), root);
    assert_eq!(crate::mm::pmm::free_frames(), frames);
});

ktest!(replace_never_takes_loaded_pages, {
    // Review Focus 4: a range over the program's own text or data, with `MAP_REPLACE` or
    // without, is `Invalid`; so is unmapping them; and the program still runs (checks from
    // 300).
    let job = child_job();
    let (result, log) = run_part(&job, "loaded", false);
    assert_eq!(
        result,
        Some(Exited(0)),
        "number of the first check that failed (or it did not end); log:\n{log}"
    );
    assert_eq!(job.usage(), JobLimits::default());
});

ktest!(unmap_middle_splits, {
    // The middle third of a mapping unmapped: both ends still read, an already unmapped
    // range is 0, the object lives until its last page goes (checks from 400), and a touch
    // of an unmapped page is a fault that kills.
    let job = child_job();
    let (result, log) = run_part(&job, "unmap", true);
    assert_eq!(
        result,
        Some(Killed { vector: 14 }),
        "number of the first check that failed, if it exited; log:\n{log}"
    );
    assert!(
        log.contains("range_rules: unmap held"),
        "it was killed before its last step; log:\n{log}"
    );
    assert!(
        log.contains("user range_rules: killed by #PF page fault at 0x")
            && log.contains(", cr2 0x10001000"),
        "log:\n{log}"
    );
    assert_eq!(job.usage(), JobLimits::default());
});

ktest!(unmap_refusals, {
    // What `vm_unmap` refuses, with nothing changed (checks from 500).
    let job = child_job();
    let (result, log) = run_part(&job, "unmap_refusals", false);
    assert_eq!(
        result,
        Some(Exited(0)),
        "number of the first refusal that failed (or it did not end); log:\n{log}"
    );
    assert_eq!(job.usage(), JobLimits::default());
});

ktest!(protect_only_down, {
    // After `vm_protect` a read works and there is no way back: a `MAP_WRITE` replace of an
    // object mapping's page is a new mapping and allowed, of a loader page refused (checks
    // from 600); and a write to a protected page is a fault that kills.
    let job = child_job();
    let (result, log) = run_part(&job, "protect", false);
    assert_eq!(
        result,
        Some(Killed { vector: 14 }),
        "number of the first check that failed, if it exited; log:\n{log}"
    );
    assert!(
        log.contains("range_rules: protect held"),
        "it was killed before its last step; log:\n{log}"
    );
    assert!(
        log.contains("user range_rules: killed by #PF page fault at 0x")
            && log.contains(", cr2 0x10002000"),
        "log:\n{log}"
    );
    assert_eq!(job.usage(), JobLimits::default());
});

ktest!(protect_keeps_execute, {
    // An executable page stays executable under `vm_protect`, and is never writable
    // (checks from 700; the page tables are read here).
    let job = child_job();
    let code = code_object(&job, 2);
    let (process, ctl) = start_part(&job, "execute", &[(&code, SYSIMAGE_RIGHTS, "code")]);
    said(&ctl, b"protected", &process);
    // Executable: user-readable, not writable, and no no-execute bit.
    assert_maps(&process, A, &code, 0, USER);
    assert_maps(
        &process,
        A + PAGE,
        &code,
        1,
        USER | PageTableFlags::NO_EXECUTE,
    );
    assert_maps(&process, B, &code, 1, USER);
    assert_eq!(code.writable(), 0);
    send(&ctl, b"end");
    assert_held(&process);
    drop((process, ctl, code));
    assert_eq!(job.usage(), JobLimits::default());
});

ktest!(protected_record_stops_counting, {
    // An object's only writable mapping made read-only: its count of writable mappings is 0
    // again (so W^X would let it be mapped executable), and the program still cannot map it
    // executable, because its handle has no EXECUTE (checks from 800). The count moves page
    // by page: a record that is cut counts by its own access.
    let job = child_job();
    let obj = pages_object(&job, 2, 0x10);
    let (process, ctl) = start_part(&job, "counting", &[(&obj, memory::VMO_RIGHTS, "obj")]);
    // Whether W^X lets the object be mapped executable now (the count is dropped again).
    let executable = || obj.mapped(Access::ReadExecute).is_ok();

    said(&ctl, b"mapped", &process);
    assert_eq!((obj.mappings(), obj.writable()), (1, 1));
    assert!(!executable());
    send(&ctl, b"go");

    said(&ctl, b"half", &process);
    assert_eq!((obj.mappings(), obj.writable()), (2, 1));
    assert!(!executable());
    assert_maps(&process, A, &obj, 0, USER | PageTableFlags::NO_EXECUTE);
    assert_maps(
        &process,
        A + PAGE,
        &obj,
        1,
        USER | PageTableFlags::NO_EXECUTE | PageTableFlags::WRITABLE,
    );
    send(&ctl, b"go");

    said(&ctl, b"all", &process);
    assert_eq!((obj.mappings(), obj.writable()), (2, 0));
    assert!(executable());
    assert_eq!((obj.mappings(), obj.writable()), (2, 0));
    send(&ctl, b"go");

    // A new writable mapping counts again.
    said(&ctl, b"again", &process);
    assert_eq!((obj.mappings(), obj.writable()), (3, 1));
    assert!(!executable());
    send(&ctl, b"go");

    said(&ctl, b"gone", &process);
    assert_eq!((obj.mappings(), obj.writable()), (0, 0));
    send(&ctl, b"end");
    assert_held(&process);
    drop((process, ctl, obj));
    assert_eq!(job.usage(), JobLimits::default());
});

ktest!(shared_page_never_writable, {
    // A slice of the system image mapped in two processes: neither can map it writable (by
    // its handle's rights, and by the slice itself whatever a handle says), and `vm_protect`
    // on it is 0 and changes nothing (checks from 900). Both show the image's own frame,
    // never writable, before and after.
    let job = child_job();
    let image = sysimage();
    let slice = image.slice(&job, 0, PAGE).expect("room for a slice");
    let slice_rights = SYSIMAGE_RIGHTS & VMO_SLICE_RIGHTS;
    let start = || {
        start_part(
            &job,
            "shared",
            &[
                (&slice, slice_rights, "slice"),
                // No program can make this handle: a slice's never has WRITE.
                (&slice, slice_rights | rights::WRITE, "forged"),
            ],
        )
    };
    let both = [start(), start()];
    let read = USER | PageTableFlags::NO_EXECUTE;
    for (process, ctl) in &both {
        said(ctl, b"mapped", process);
        assert_maps(process, A, &image, 0, read);
    }
    assert_eq!((image.mappings(), image.writable()), (2, 0));
    for (_, ctl) in &both {
        send(ctl, b"go");
    }
    for (process, ctl) in &both {
        said(ctl, b"protected", process);
        assert_maps(process, A, &image, 0, read);
        assert_eq!(mapped_at(process, B), None);
    }
    assert_eq!((image.mappings(), image.writable()), (2, 0));
    for (_, ctl) in &both {
        send(ctl, b"go");
    }
    for (process, ctl) in &both {
        said(ctl, b"executable", process);
        assert_maps(process, A, &image, 0, read);
        assert_maps(process, B, &image, 0, USER);
    }
    assert_eq!((image.mappings(), image.writable()), (4, 0));
    // The image itself is not written while a slice of it is executable.
    assert!(image.writer().is_err());
    for (process, ctl) in &both {
        send(ctl, b"end");
        assert_held(process);
    }
    assert_eq!((image.mappings(), image.writable()), (0, 0));
    drop((both, slice, image));
    assert_eq!(job.usage(), JobLimits::default());
});

ktest!(on_touch_never_split, {
    // Range map, unmap and protect inside a fill-on-touch mapping or the main stack:
    // `Invalid`, with nothing changed; all of one is unmapped or replaced like any mapping
    // (checks from 1000).
    let job = child_job();
    let (result, log) = run_part(&job, "on_touch", false);
    assert_eq!(
        result,
        Some(Exited(0)),
        "number of the first check that failed (or it did not end); log:\n{log}"
    );
    assert_eq!(job.usage(), JobLimits::default());
});

ktest!(loader_record_is_a_loader_page, {
    // Amendment A1: pages the loader maps from an object, with a record of their own (a
    // program's shared text and read-only data, from phase 7.7's Task 5 on), are pages the
    // program was loaded with to every call: `vmo_map_range` with or without `MAP_REPLACE`,
    // `vm_unmap` and `vmo_unmap` are `Invalid` and change nothing, `vm_protect` is 0 and
    // changes nothing, and the record is never cut (checks from 1100). The test maps them
    // here as the loader will (`AddressSpace::map_loaded`), while the program waits.
    const L: u64 = 0x5000_0000;
    const LX: u64 = 0x6000_0000;
    let job = child_job();
    let data = pages_object(&job, 2, 0x70);
    let code = code_object(&job, 2);
    let (process, ctl) = start_part(&job, "loader", &[(&code, SYSIMAGE_RIGHTS, "code")]);
    said(&ctl, b"ready", &process);
    {
        let mut space = process.space();
        space
            .map_loaded(L, &data, 0, 2, Access::Read)
            .expect("room for the record");
        space
            .map_loaded(LX, &code, 0, 1, Access::ReadExecute)
            .expect("room for the record");
    }
    let read = USER | PageTableFlags::NO_EXECUTE;
    let check = || {
        assert_maps(&process, L, &data, 0, read);
        assert_maps(&process, L + PAGE, &data, 1, read);
        assert_maps(&process, LX, &code, 0, USER);
        assert_eq!(mapped_at(&process, L - PAGE), None);
        assert_eq!(mapped_at(&process, L + 2 * PAGE), None);
        // One record each, as made: neither cut nor counted anew.
        assert_eq!((data.mappings(), data.writable()), (1, 0));
        assert_eq!((code.mappings(), code.writable()), (1, 0));
    };
    check();
    send(&ctl, b"go");
    said(&ctl, b"done", &process);
    check();
    send(&ctl, b"end");
    assert_held(&process);
    drop((process, ctl, data, code));
    assert_eq!(job.usage(), JobLimits::default());
});

/// Runs `range_race` in `mode` in `job`, with `job` as its own job; how it ended and what
/// was logged meanwhile.
fn range_race(job: &LiveJob, mode: &[u8]) -> (Option<ExitStatus>, String) {
    let mut names = Vec::from(&b"job\0debug_log\0"[..]);
    names.extend_from_slice(mode);
    names.push(0);
    let mut result = None;
    let log = crate::klog::capture(|| {
        let process = start_with(
            job,
            TEST_RANGE_RACE_ELF,
            "range_race",
            alloc::vec![
                (Object::Job(job.clone()), JOB_RIGHTS),
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
            ],
            &names,
        );
        result = Some(ended_within(&process, 120));
    });
    (result.flatten(), log)
}

/// Reports how the threads of a `range_race` run raced (its line with the counts).
fn report_race(test: &str, log: &str) {
    if let Some(line) = log.lines().find(|line| line.contains(" through, ")) {
        let line = line.trim_end_matches("\\x0a");
        crate::arch::x86_64::serial::serial_println!("{test}: {line}");
    }
}

/// A `range_race` mode that ends in a fault: every round held (`held` was logged), then
/// the other thread's own access to the page at `A` killed the process.
fn race_ends_in_a_fault(test: &str, mode: &[u8], held: &str) {
    let job = child_job();
    let (result, log) = range_race(&job, mode);
    report_race(test, &log);
    assert_eq!(
        result,
        Some(Killed { vector: 14 }),
        "number of the first check that failed, if it exited; log:\n{log}"
    );
    assert!(
        log.contains(held),
        "it was killed before its last step; log:\n{log}"
    );
    assert!(
        log.contains("user range_race: killed by #PF page fault at 0x")
            && log.contains(", cr2 0x10000000"),
        "log:\n{log}"
    );
    assert_eq!(job.usage(), JobLimits::default());
}

ktest!(range_unmap_races_access, {
    // Review Focus 2: a thread on another core that has read a page has the kernel read it
    // over and over while the page is unmapped. Once `vm_unmap` has returned no read goes
    // through (the translation is gone from every core before the call returns: M4), and
    // the thread's own read then kills the process. Run with `--repeat 20`.
    race_ends_in_a_fault(
        "range_unmap_races_access",
        b"unmap",
        "range_race: unmap held",
    );
});

ktest!(range_replace_races_access, {
    // The same for `MAP_REPLACE`: a thread on another core reads a page the whole time
    // while it is replaced by another object's. It reads the old page, then the new one,
    // never the old one again once the call has returned, and the page is never missing.
    // Run with `--repeat 20`.
    let job = child_job();
    let (result, log) = range_race(&job, b"replace");
    report_race("range_replace_races_access", &log);
    assert_eq!(
        result,
        Some(Exited(0)),
        "number of the first check that failed (or it did not end); log:\n{log}"
    );
    assert!(log.contains("range_race: replace held"), "log:\n{log}");
    assert_eq!(job.usage(), JobLimits::default());
});

ktest!(protect_races_write, {
    // Review Focus 2: a thread on another core that has written a page has the kernel
    // write it over and over while the page is protected. Once `vm_protect` has returned no
    // write goes through (the writable translation is gone from every core before the call
    // returns), the page still reads, and the thread's own write then kills the process.
    // Run with `--repeat 20`.
    race_ends_in_a_fault(
        "protect_races_write",
        b"protect",
        "range_race: protect held",
    );
});
