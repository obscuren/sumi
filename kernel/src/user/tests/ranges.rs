//! Mappings by page range (`vmo_map_range`, `vm_unmap` and `vm_protect`: system calls 74 to
//! 76, phase 7.7; invariants M13, M14, M4, M5, M6): a program's view (`range_rules` and
//! `range_race`, in ring 3) and the kernel's own (the page tables, the records' counts on
//! their objects, and what a call leaves when the job cannot pay for it).

use crate::arch::vm::{VirtAddr,PageTableFlags};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use sumi_abi::{Error, JobLimits, VMO_FROZEN_RIGHTS, VMO_SLICE_RIGHTS, rights};

use super::{Exited, Killed, child_job, ended, ended_within, receive, send, start_with};
use crate::ktest::ktest;
use crate::mm::vmm::Access;
use crate::object::channel::{self, End};
use crate::object::job::{Job, LiveJob, SuspendToken};
use crate::object::memory::{self, MemoryObject};
use crate::object::{DEBUG_LOG_RIGHTS, JOB_RIGHTS, Object};
use crate::sched::ExitStatus;
use crate::user::loader::Image;
use crate::user::process::{self, Process};
use crate::user::test_hooks::{self, image_file, naming_a_linker};
use crate::user::{
    TEST_INTERP_STUB_ELF, TEST_RANGE_RACE_ELF, TEST_RANGE_RULES_ELF, TEST_SPIN_ELF, initrd,
};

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
        #[cfg(target_arch = "aarch64")]
        let code = {
            // mov w0,#(42+page), ret
            let mut code = [0u8; 8];
            code[..4].copy_from_slice(&(0x52800000 | ((42 + page as u32) << 5)).to_le_bytes());
            code[4..].copy_from_slice(&0xd65f03c0u32.to_le_bytes());
            code
        };
        #[cfg(target_arch = "x86_64")]
        let code = [0xb8, 42 + page as u8, 0, 0, 0, 0xc3];
        vmo.write(page * PAGE, &code).expect("in range");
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

/// The bootstrap of the part `part` of `range_rules`: the debug log, a channel to the test
/// (`ctl`, made in `job`) and `objects`, each a memory object with its rights and its name.
/// Our end of the channel, the handles and their names.
fn part_bootstrap(
    job: &Arc<Job>,
    part: &str,
    objects: &[(&Arc<MemoryObject>, u32, &str)],
) -> (Arc<End>, Vec<(Object, u32)>, Vec<u8>) {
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
    (ours, handles, names)
}

/// Starts the part `part` of `range_rules` in `job` with a channel to the test (`ctl`) and
/// `objects`, each a memory object with its rights and its name; the process and our end.
fn start_part(
    job: &Arc<Job>,
    part: &str,
    objects: &[(&Arc<MemoryObject>, u32, &str)],
) -> (Arc<Process>, Arc<End>) {
    let (ours, handles, names) = part_bootstrap(job, part, objects);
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
fn mapped_at(process: &Process, addr: u64) -> Option<(crate::arch::vm::PhysAddr, PageTableFlags)> {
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
            && log.contains(&super::fault_address(0x10001000)),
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
            && log.contains(&super::fault_address(0x10002000)),
        "log:\n{log}"
    );
    assert_eq!(job.usage(), JobLimits::default());
});

ktest!(protect_keeps_execute, {
    // An executable page stays executable under `vm_protect`, and is never writable
    // (checks from 700; the page tables are read here).
    let job = child_job();
    let code = code_object(&job, 2);
    let (process, ctl) = start_part(&job, "execute", &[(&code, VMO_FROZEN_RIGHTS, "code")]);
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
    // A slice of a boot module (the ramdisk's object, frozen from birth) mapped in two
    // processes: neither can map it writable (by its handle's rights, and by the slice itself
    // whatever a handle says), and `vm_protect` on it is 0 and changes nothing (checks from
    // 900). Both show the module's own frame, never writable, before and after.
    let job = child_job();
    let image = initrd().0;
    let slice = image.slice(&job, 0, PAGE).expect("room for a slice");
    let slice_rights = VMO_FROZEN_RIGHTS & VMO_SLICE_RIGHTS;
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
    // program's shared text and read-only data, since phase 7.7's Task 5), are pages the
    // program was loaded with to every call: `vmo_map_range` with or without `MAP_REPLACE`,
    // `vm_unmap` and `vmo_unmap` are `Invalid` and change nothing, `vm_protect` is 0 and
    // changes nothing, and the record is never cut (checks from 1100). The test maps them
    // here as the loader does (`AddressSpace::map_loaded`), while the program waits.
    const L: u64 = 0x5000_0000;
    const LX: u64 = 0x6000_0000;
    let job = child_job();
    let data = pages_object(&job, 2, 0x70);
    let code = code_object(&job, 2);
    let (process, ctl) = start_part(&job, "loader", &[(&code, VMO_FROZEN_RIGHTS, "code")]);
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

/// How many segments of the program file `elf` the loader shares when it may, and how many
/// pages they take.
fn shareable(elf: &[u8]) -> (usize, u64) {
    let image = sumi_elf::parse(elf).expect("a program file");
    let shared = image
        .segments
        .iter()
        .filter(|s| !s.writable && s.filesz == s.memsz && s.file_offset % PAGE == s.vaddr % PAGE);
    let pages = |s: &sumi_elf::Segment| (s.vaddr % PAGE + s.memsz).div_ceil(PAGE);
    (shared.clone().count(), shared.map(pages).sum())
}

/// How many more page tables one child's image can need than another's. An image lies at a
/// random page of its zone, so one of fewer than 512 pages needs one or two tables at each
/// level under the PML4 (a page table, a page directory, a page-directory-pointer table):
/// two where it crosses a 2 MiB, a 1 GiB or a 512 GiB boundary, and a 512 GiB boundary is
/// the other two as well. So one child can need three more than another, and no more.
const IMAGE_TABLES_APART: u64 = 3;

/// That a child of `elf` started with its file's shareable pages shared costs its job
/// `pages` frames fewer than one started with every page copied (`frames_shared` and
/// `frames_copied`, from [`spawn_through`]), give or take the page tables of the image
/// ([`IMAGE_TABLES_APART`]). Nothing else of the two children differs: each is counted in a
/// job of its own before it ran any user code, so its main stack has no page yet and so no
/// page table, and nothing else of it is placed at random (`elf` names no run-time linker,
/// and the heap and the other zones are its runtime's, which has not run). The image spans
/// fewer than 512 pages, as that bound needs.
fn assert_shared_saves(elf: &[u8], frames_shared: u64, frames_copied: u64) {
    let image = sumi_elf::parse(elf).expect("a program file");
    let low = image.segments.iter().map(|s| s.vaddr / PAGE).min();
    let high = image
        .segments
        .iter()
        .map(|s| (s.vaddr + s.memsz).div_ceil(PAGE))
        .max();
    let span = high.zip(low).map(|(high, low)| high - low);
    assert!(
        span.is_some_and(|span| span < 512),
        "the image spans {span:?} pages"
    );
    let (_, pages) = shareable(elf);
    assert!(
        frames_copied.abs_diff(frames_shared + pages) <= IMAGE_TABLES_APART,
        "{frames_shared} frames shared, {frames_copied} copied, {pages} pages"
    );
}

/// Whether `frame` is a page of `object`.
fn page_of(object: &MemoryObject, frame: crate::arch::vm::PhysAddr) -> bool {
    (0..object.page_count()).any(|page| object.frame(page) == frame)
}

ktest!(shared_text_never_writable, {
    // Plan 7.7 Review Focus 4, through the real loader (amendment A1): `range_rules` is
    // started from a file of an image, as `spawn` starts a program whose handle has
    // `EXECUTE` and `MAP`, so its code and its read-only data are the file's own pages.
    // To the program they are pages it was loaded with: `vmo_map_range` with or without
    // `MAP_REPLACE` (by a second executable page too), `vm_unmap` and `vmo_unmap` are
    // `Invalid` and change nothing, `vm_protect` is 0 and changes nothing (checks from
    // 1200). The page tables and the file's counts are read here, before and after.
    let job = child_job();
    let holder = child_job();
    let (image, file) = image_file(&holder, TEST_RANGE_RULES_ELF, 2);
    let (records, _) = shareable(TEST_RANGE_RULES_ELF);
    assert!(records >= 2, "code and read-only data");
    let code = code_object(&job, 2);
    let (ctl, handles, names) =
        part_bootstrap(&job, "own_text", &[(&code, VMO_FROZEN_RIGHTS, "code")]);
    let source = Image {
        object: &file,
        share: true,
    };
    let (_, process) = process::spawn_linked(&job, &source, None, "range_rules", handles, &names)
        .expect("the program loads");
    let place = receive(&ctl).unwrap_or_else(|| {
        panic!(
            "range_rules did not say where it is: it ended with {:?}",
            ended(&process)
        )
    });
    let (text, constant) = place.split_at(8);
    let text = u64::from_le_bytes(text.try_into().expect("8 bytes"));
    let constant = u64::from_le_bytes(constant.try_into().expect("8 bytes"));
    let read = USER | PageTableFlags::NO_EXECUTE;
    let seen = PageTableFlags::PRESENT
        | PageTableFlags::USER_ACCESSIBLE
        | PageTableFlags::WRITABLE
        | PageTableFlags::NO_EXECUTE;
    let check = || {
        // Each is a page of the file (so of the image), never writable; the code alone is
        // executable.
        let (frame, flags) = mapped_at(&process, text).expect("its code is mapped");
        assert!(page_of(&file, frame) && page_of(&image, frame), "{text:#x}");
        assert_eq!(flags & seen, USER, "{text:#x}");
        let (frame, flags) = mapped_at(&process, constant).expect("its data is mapped");
        assert!(page_of(&file, frame), "{constant:#x}");
        assert_eq!(flags & seen, read, "{constant:#x}");
        // One record a shared segment, as the loader made them: none cut, none counted
        // anew, none writable.
        assert_eq!((file.mappings(), file.writable()), (records, 0));
        assert_eq!((image.mappings(), image.writable()), (records, 0));
    };
    check();
    let before = (mapped_at(&process, text), mapped_at(&process, constant));
    send(&ctl, b"go");
    said(&ctl, b"done", &process);
    check();
    assert_eq!(
        (mapped_at(&process, text), mapped_at(&process, constant)),
        before
    );
    // The file's bytes are as they were.
    let mut bytes = alloc::vec![0u8; TEST_RANGE_RULES_ELF.len()];
    file.read(0, &mut bytes).expect("in range");
    assert!(bytes == TEST_RANGE_RULES_ELF);
    send(&ctl, b"end");
    assert_held(&process);
    drop((process, ctl, code));
    assert_eq!((file.mappings(), image.mappings()), (0, 0));
    assert_eq!(job.usage(), JobLimits::default());
});

/// How a start through the system call went (`range_rules`' part `spawns`).
#[derive(Debug, PartialEq)]
enum Spawned {
    /// The child was loaded: the records on the program's file and on the linker's while it
    /// was held, and the frames of its job then: the child's alone, before it ran any user
    /// code (see [`spawn_through`]).
    Ran((usize, usize), u64),
    /// `spawn` refused it with this error (`range_rules` ended with 1390 plus its number).
    Refused(Error),
}

/// Starts `elf`, with `interp` as its run-time linker, through the system call (`range_rules`'
/// part `spawns`, which first sees a bad name refused), each handle with its rights, in a job
/// of its own; how it went, and what was logged meanwhile. Nothing is left in the job.
///
/// The child goes into a job of its own under `range_rules`' (the handle `job`), suspended
/// until its frames are counted: the count is what the loader made for the child alone, not
/// how far its start had got (a main stack's first page, and the three page tables above it,
/// come with the first touch) nor where `range_rules`' own zones fell. It is resumed before
/// `range_rules` kills it, so it does run.
fn spawn_through(
    elf: (&Arc<MemoryObject>, u32),
    interp: Option<(&Arc<MemoryObject>, u32)>,
) -> (Spawned, String) {
    let job = child_job();
    let mut objects = alloc::vec![(elf.0, elf.1, "elf")];
    if let Some((object, rights)) = interp {
        objects.push((object, rights, "interp"));
    }
    let (ctl, mut handles, mut names) = part_bootstrap(&job, "spawns", &objects);
    let kid = Job::new_child(&job, JobLimits::UNLIMITED, false).expect("room for a job");
    let mut held = Some(SuspendToken::new(&kid, &job).expect("room for a token"));
    handles.push((Object::Job(kid.clone()), JOB_RIGHTS));
    names.extend_from_slice(b"job\0");
    let mut spawned = None;
    let log = crate::klog::capture(|| {
        let process = start_with(&job, TEST_RANGE_RULES_ELF, "range_rules", handles, &names);
        spawned = Some(match receive(&ctl) {
            Some(step) => {
                assert_eq!(step, b"spawned", "range_rules' step");
                assert_eq!(
                    (job.pids().len(), kid.pids().len()),
                    (1, 1),
                    "range_rules, and its child in a job of its own"
                );
                let interp = interp.map(|(object, _)| object);
                let counts = (elf.0.mappings(), interp.map_or(0, |o| o.mappings()));
                assert_eq!(
                    (elf.0.writable(), interp.map_or(0, |o| o.writable())),
                    (0, 0)
                );
                let frames = kid.usage().frames;
                drop(held.take());
                send(&ctl, b"end");
                assert_held(&process);
                Spawned::Ran(counts, frames)
            }
            None => {
                let ended = ended(&process);
                let refused = match ended {
                    Some(Exited(code)) => Error::from_code(1390 - code),
                    _ => None,
                };
                refused.map(Spawned::Refused).unwrap_or_else(|| {
                    panic!(
                        "range_rules ended with {ended:?} (the number of its first failed check)"
                    )
                })
            }
        });
    });
    drop((ctl, held));
    assert!(job.pids().is_empty() && kid.pids().is_empty());
    assert_eq!(kid.usage(), JobLimits::default());
    drop(kid);
    assert_eq!(job.usage(), JobLimits::default());
    (spawned.expect("it ran"), log)
}

/// The kernel's line for a program whose file (`what` is `"file"`) or run-time linker's
/// (`"run-time linker"`) was handed in without `EXECUTE`, for the child `shared_child`.
fn not_code_line(what: &str) -> String {
    alloc::format!(
        "user shared_child: its {what} was not handed over as code (the handle has no EXECUTE)\n"
    )
}

ktest!(spawn_needs_execute_on_the_program, {
    // Phase 7.8 Task 4 (invariant M6): `spawn` runs only an object handed over as code. A
    // plain object of `vmo_create`'s rights holding a valid program (`spin`), and the same
    // through a duplicate with READ and MAP alone, are `AccessDenied`, the kernel's line
    // names the child, no process starts and nothing is left charged; a bad name still
    // wins (`range_rules` sees `Invalid` for one first, check 1300). The same file frozen
    // starts.
    let holder = child_job();
    let plain = MemoryObject::create(&holder, TEST_SPIN_ELF.len() as u64).expect("room");
    plain.write(0, TEST_SPIN_ELF).expect("in range");
    for have in [memory::VMO_RIGHTS, rights::READ | rights::MAP] {
        let (spawned, log) = spawn_through((&plain, have), None);
        assert_eq!(
            spawned,
            Spawned::Refused(Error::AccessDenied),
            "log:\n{log}"
        );
        assert!(log.contains(&not_code_line("file")), "log:\n{log}");
        assert!(!log.contains("run-time linker"), "log:\n{log}");
    }
    assert_eq!(plain.mappings(), 0);
    let frozen = test_hooks::code_file(&holder, TEST_SPIN_ELF);
    let (spawned, log) = spawn_through((&frozen, test_hooks::COPIED_CODE_RIGHTS), None);
    assert!(
        matches!(spawned, Spawned::Ran(..)),
        "{spawned:?}; log:\n{log}"
    );
    assert!(!log.contains("handed over as code"), "log:\n{log}");
    drop((plain, frozen));
    assert_eq!(holder.usage(), JobLimits::default());
});

ktest!(spawn_needs_execute_on_the_linker, {
    // The same for the run-time linker's object (invariants M6, B15): a program file of an
    // image that names a linker, with the linker (`interp_stub`) in a plain object, is
    // `AccessDenied` with the second line; the program's own refusal comes first when both
    // lack EXECUTE; and a linker handed to a program that names none is checked all the
    // same. With the linker a slice of an image both start.
    let holder = child_job();
    let linked = naming_a_linker(TEST_SPIN_ELF);
    let (_linked_image, linked) = image_file(&holder, &linked, 1);
    let (_spin_image, spin) = image_file(&holder, TEST_SPIN_ELF, 2);
    let (_stub_image, stub) = image_file(&holder, TEST_INTERP_STUB_ELF, 3);
    let plain = MemoryObject::create(&holder, TEST_INTERP_STUB_ELF.len() as u64).expect("room");
    plain.write(0, TEST_INTERP_STUB_ELF).expect("in range");
    let code = VMO_SLICE_RIGHTS;
    for program in [&linked, &spin] {
        let (spawned, log) = spawn_through((program, code), Some((&plain, memory::VMO_RIGHTS)));
        assert_eq!(
            spawned,
            Spawned::Refused(Error::AccessDenied),
            "log:\n{log}"
        );
        assert!(
            log.contains(&not_code_line("run-time linker")),
            "log:\n{log}"
        );
        assert!(!log.contains(&not_code_line("file")), "log:\n{log}");
    }
    let (spawned, log) = spawn_through(
        (&linked, code & !rights::EXECUTE),
        Some((&plain, memory::VMO_RIGHTS)),
    );
    assert_eq!(
        spawned,
        Spawned::Refused(Error::AccessDenied),
        "log:\n{log}"
    );
    assert!(log.contains(&not_code_line("file")), "log:\n{log}");
    assert!(
        !log.contains(&not_code_line("run-time linker")),
        "log:\n{log}"
    );
    let (spawned, log) = spawn_through((&linked, code), Some((&stub, code)));
    assert!(
        matches!(spawned, Spawned::Ran(..)),
        "{spawned:?}; log:\n{log}"
    );
    assert_eq!((plain.mappings(), linked.mappings()), (0, 0));
    drop((plain, linked, spin, stub));
    drop((_linked_image, _spin_image, _stub_image));
    assert_eq!(holder.usage(), JobLimits::default());
});

ktest!(spawn_from_a_frozen_copy_runs, {
    // What `init` and every starter of a `/boot` copy hand `spawn` (phase 7.8 Task 4): a
    // frozen copy through a duplicate without MAP. It runs, and nothing of it is shared: no
    // record on the copy while the child runs (a shared page is one), and the job pays for
    // every page, as for a copy before 7.8. Through the frozen handle itself (with MAP) the
    // same file is shared, and the job pays its shareable pages fewer. The copy's owner pays
    // nothing more either way.
    let holder = child_job();
    let copy = test_hooks::code_file(&holder, TEST_SPIN_ELF);
    let held = holder.usage();
    let (records, _) = shareable(TEST_SPIN_ELF);
    assert!(records >= 2);
    let (copied, log) = spawn_through((&copy, test_hooks::COPIED_CODE_RIGHTS), None);
    let Spawned::Ran((on_copy, _), frames_copied) = copied else {
        panic!("{copied:?}; log:\n{log}");
    };
    assert_eq!(on_copy, 0, "no frame of the copy is mapped in the child");
    let (shared, log) = spawn_through((&copy, VMO_FROZEN_RIGHTS), None);
    let Spawned::Ran((on_copy, _), frames_shared) = shared else {
        panic!("{shared:?}; log:\n{log}");
    };
    assert_eq!(on_copy, records, "EXECUTE and MAP: shared");
    assert_shared_saves(TEST_SPIN_ELF, frames_shared, frames_copied);
    assert!(copy.is_frozen());
    assert_eq!((holder.usage(), copy.mappings()), (held, 0));
    drop(copy);
    assert_eq!(holder.usage(), JobLimits::default());
});

ktest!(copied_without_map, {
    // Whether `spawn` shares a file's pages is the handle's to say: one with `EXECUTE` and
    // `MAP` (a file of the system image) is mapped in place; without `MAP` every byte is
    // copied, as before (without `EXECUTE` nothing starts at all since phase 7.8 Task 4:
    // `spawn_needs_execute_*`). For a program with a run-time linker each of the two
    // handles decides for its own file. `range_rules` starts the child through the system
    // call (checks from 1300) and holds it while the counts are read here.
    let holder = child_job();
    let (_spin_image, spin) = image_file(&holder, TEST_SPIN_ELF, 2);
    let linked = naming_a_linker(TEST_SPIN_ELF);
    let (_linked_image, linked) = image_file(&holder, &linked, 1);
    let (_stub_image, stub) = image_file(&holder, TEST_INTERP_STUB_ELF, 3);
    let (spin_records, _) = shareable(TEST_SPIN_ELF);
    let (stub_records, _) = shareable(TEST_INTERP_STUB_ELF);
    assert!(spin_records >= 2 && stub_records >= 2);
    let shared = VMO_SLICE_RIGHTS;
    let no_map = shared & !rights::MAP;
    // The records on each file while the child runs, and the frames of the child's job.
    let run = |elf: (&Arc<MemoryObject>, u32), interp: Option<(&Arc<MemoryObject>, u32)>| {
        match spawn_through(elf, interp) {
            (Spawned::Ran(counts, frames), _) => (counts, frames),
            (refused, log) => panic!("{refused:?}; log:\n{log}"),
        }
    };
    let ((with, _), frames_shared) = run((&spin, shared), None);
    assert_eq!(with, spin_records, "EXECUTE and MAP: shared");
    let ((without, _), frames_copied) = run((&spin, no_map), None);
    assert_eq!(without, 0, "no MAP: copied");
    assert_eq!(
        run(
            (&spin, rights::READ | rights::EXECUTE | rights::DUPLICATE),
            None
        )
        .0,
        (0, 0),
        "READ and EXECUTE without MAP: copied"
    );
    // Fewer frames for the child's job when the pages are shared: as many fewer as there are
    // shareable pages, give or take the image's page tables.
    assert_shared_saves(TEST_SPIN_ELF, frames_shared, frames_copied);
    // A program and its run-time linker: each handle for its own file.
    assert_eq!(
        run((&linked, shared), Some((&stub, shared))).0,
        (spin_records, stub_records)
    );
    assert_eq!(
        run((&linked, no_map), Some((&stub, shared))).0,
        (0, stub_records)
    );
    assert_eq!(
        run((&linked, shared), Some((&stub, no_map))).0,
        (spin_records, 0)
    );
    assert_eq!(run((&linked, no_map), Some((&stub, no_map))).0, (0, 0));
    // A linker handed to a program that names none is not loaded at all.
    assert_eq!(
        run((&spin, shared), Some((&stub, shared))).0,
        (spin_records, 0)
    );
    drop((spin, linked, stub));
    drop((_spin_image, _linked_image, _stub_image));
    assert_eq!(holder.usage(), JobLimits::default());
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

/// Reports how the threads of a `range_race` run raced (its line with the counts), and
/// requires what makes the run a race at all (the 7.7 fix wave; Task 2a's review, m2): in
/// at least one round the two threads were on different cores, by `cpu_current`, from
/// before the range call until after it had returned (`N crossed` in the line). A run in
/// which they never were has shown nothing about another core's translation, whatever its
/// other checks said.
fn report_race(test: &str, log: &str) {
    let line = log
        .lines()
        .find(|line| line.contains(" through, "))
        .unwrap_or_else(|| panic!("{test}: no line with the counts; log:\n{log}"));
    let line = line.trim_end_matches("\\x0a");
    crate::arch::serial::serial_println!("{test}: {line}");
    let crossed = line
        .split(", ")
        .find_map(|part| part.trim().strip_suffix(" crossed"))
        .and_then(|n| n.parse::<u64>().ok())
        .unwrap_or_else(|| panic!("{test}: no count of crossed rounds in {line:?}"));
    assert!(
        crossed > 0,
        "{test}: the two threads never ran on different cores, so nothing raced: {line:?}"
    );
}

/// A `range_race` mode that ends in a fault: every round held (`held` was logged), then
/// the other thread's own access to the page at `A` killed the process.
fn race_ends_in_a_fault(test: &str, mode: &[u8], held: &str) {
    let job = child_job();
    let (result, log) = range_race(&job, mode);
    assert_eq!(
        result,
        Some(Killed { vector: 14 }),
        "number of the first check that failed, if it exited; log:\n{log}"
    );
    assert!(
        log.contains(held),
        "it was killed before its last step; log:\n{log}"
    );
    report_race(test, &log);
    assert!(
        log.contains("user range_race: killed by #PF page fault at 0x")
            && log.contains(&super::fault_address(0x10000000)),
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
    assert_eq!(
        result,
        Some(Exited(0)),
        "number of the first check that failed (or it did not end); log:\n{log}"
    );
    assert!(log.contains("range_race: replace held"), "log:\n{log}");
    report_race("range_replace_races_access", &log);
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
