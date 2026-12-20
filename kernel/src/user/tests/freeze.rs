//! Frozen memory objects made at run time and the code authority (`vmo_freeze`, system call
//! 77, phase 7.8 Task 3; invariants M15, M6, M14, H2, B3): the kernel's own view
//! (`MemoryObject::freeze`) and a program's (`freeze_rules` and `freeze_race`, in ring 3).

use crate::arch::vm::{PageTableFlags, VirtAddr};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use sumi_abi::{
    CODE_AUTHORITY_RIGHTS, DMA_RIGHTS, Error, FRAMEBUFFER_MEMORY_RIGHTS, Handle, JobLimits,
    MMIO_RIGHTS, VMO_FROZEN_RIGHTS, rights,
};

use super::{Exited, child_job, ended, ended_within, receive, send, start_with};
use crate::ktest::ktest;
use crate::mm::vmm::{Access, AddressSpace};
use crate::mm::{heap, pmm};
use crate::object::channel::{self, End};
use crate::object::dma::Dma;
use crate::object::dma::tests::ABSENT;
use crate::object::framebuffer;
use crate::object::job::Job;
use crate::object::memory::{MemoryObject, VMO_RIGHTS};
use crate::object::{DEBUG_LOG_RIGHTS, JOB_RIGHTS, Object};
use crate::sched::ExitStatus;
use crate::user::loader::{Image, load_linked};
use crate::user::process::Process;
use crate::user::{TEST_FREEZE_RACE_ELF, TEST_FREEZE_RULES_ELF, initrd, test_hooks};

const PAGE: u64 = 4096;

/// A memory object of `pages` pages charged to `job`, page `p` filled with the byte
/// `0x10 + p` (what `freeze_rules` expects of the objects it is given).
fn pages_object(job: &Arc<Job>, pages: u64) -> Arc<MemoryObject> {
    let vmo = MemoryObject::create(job, pages * PAGE).expect("room for a memory object");
    for page in 0..pages {
        vmo.write(page * PAGE, &[0x10 + page as u8; PAGE as usize])
            .expect("in range");
    }
    vmo
}

/// The code authority without `CODE`: what a holder could narrow it to.
fn weak_authority() -> (Object, u32) {
    let (object, rights) = test_hooks::code_authority();
    (object, rights & !rights::CODE)
}

/// Starts the part of `freeze_rules` that `names` names, in `job`, with `handles`.
fn start(job: &Arc<Job>, name: &str, handles: Vec<(Object, u32)>, names: &[u8]) -> Arc<Process> {
    start_with(job, TEST_FREEZE_RULES_ELF, name, handles, names)
}

/// Runs a part of `freeze_rules` to its end; how it ended, and what it logged.
fn run_part(
    job: &Arc<Job>,
    name: &str,
    handles: Vec<(Object, u32)>,
    names: &[u8],
) -> (Option<ExitStatus>, String) {
    let mut result = None;
    let log = crate::klog::capture(|| {
        let process = start(job, name, handles, names);
        result = Some(ended_within(&process, 60));
    });
    (result.flatten(), log)
}

/// Asserts that a part ended with 0 and said so.
fn held((result, log): (Option<ExitStatus>, String)) {
    assert_eq!(
        result,
        Some(Exited(0)),
        "number of the first check that failed (or it did not end); log:\n{log}"
    );
    assert!(
        log.contains("freeze_rules: rules held"),
        "captured log:\n{log}"
    );
}

/// The handles a part of `freeze_rules` reports on `ctl`: `handles\0`, then `count` values.
fn reported(ctl: &Arc<End>, count: usize, process: &Arc<Process>) -> Vec<Handle> {
    let report = receive(ctl).unwrap_or_else(|| {
        panic!(
            "no report: freeze_rules ended with {:?} (the number of its first failed check)",
            ended(process)
        )
    });
    assert_eq!(
        (report.len(), &report[..8]),
        (8 + 8 * count, &b"handles\0"[..])
    );
    report[8..]
        .as_chunks::<8>()
        .0
        .iter()
        .map(|h| Handle(u64::from_le_bytes(*h)))
        .collect()
}

/// The memory object `h` names in `process`'s handle table, and its rights there.
fn held_object(process: &Process, h: Handle) -> (Arc<MemoryObject>, u32) {
    let (object, rights) = process.handles.lock().get(h, 0).expect("a live handle");
    let Object::Memory(vmo) = object else {
        panic!("{h:?} names no memory object");
    };
    (vmo, rights)
}

/// Waits for `expected` on `ctl`, from `process`.
fn expect_message(ctl: &Arc<End>, expected: &[u8], process: &Arc<Process>) {
    let got = receive(ctl).unwrap_or_else(|| {
        panic!(
            "no {:?}: freeze_rules ended with {:?}",
            core::str::from_utf8(expected),
            ended(process)
        )
    });
    assert_eq!(got, expected);
}

/// That nothing can write `vmo` any more, from the kernel side: every write, writable
/// mapping and pin is refused, and no refusal left a count behind.
fn assert_never_written(vmo: &Arc<MemoryObject>) {
    assert!(vmo.is_frozen());
    assert_eq!(vmo.writer().err(), Some(Error::Invalid));
    assert_eq!(vmo.write(0, b"x"), Err(Error::Invalid));
    assert_eq!(vmo.mapped(Access::ReadWrite).err(), Some(Error::Invalid));
    assert_eq!(vmo.pin().err(), Some(Error::Invalid));
    assert_eq!((vmo.writable(), vmo.pins()), (0, 0));
}

ktest!(freeze_gives_an_execute_handle, {
    // The freeze returns a new handle with exactly `VMO_FROZEN_RIGHTS` (EXECUTE, never
    // WRITE) to the same object; the old handle is still there, with the rights it had:
    // no existing handle gains anything (H2), and the object itself is frozen.
    let job = child_job();
    let (ours, theirs) = channel::create(&job).expect("room for a channel");
    let process = start(
        &job,
        "freeze_gives",
        alloc::vec![
            (Object::DebugLog, DEBUG_LOG_RIGHTS),
            (Object::Channel(theirs), channel::END_RIGHTS),
            test_hooks::code_authority(),
            (Object::DebugLog, DEBUG_LOG_RIGHTS),
        ],
        b"debug_log\0ctl\0code\0gives\0",
    );
    let handles = reported(&ours, 2, &process);
    let (old, old_rights) = held_object(&process, handles[0]);
    let (new, new_rights) = held_object(&process, handles[1]);
    assert!(Arc::ptr_eq(&old, &new), "both handles name one object");
    assert_eq!(old_rights, VMO_RIGHTS, "the old handle is as it was");
    assert_eq!(new_rights, VMO_FROZEN_RIGHTS);
    assert_eq!(new_rights & rights::WRITE, 0);
    assert_ne!(new_rights & rights::EXECUTE, 0);
    assert_never_written(&new);
    // Mapping it executable is the object's to allow now.
    let executable = new
        .mapped(Access::ReadExecute)
        .expect("a frozen object maps executable");
    drop(executable);
    drop((old, new));
    send(&ours, b"end");
    assert_eq!(ended(&process), Some(Exited(0)), "its first failed check");
    drop((process, ours));
    heap::settle_releases();
    assert_eq!(job.usage(), JobLimits::default());
});

ktest!(freeze_refusals_in_order, {
    // Each refusal of the object itself (`MemoryObject::freeze`), with nothing changed:
    // slices, fill-on-touch objects, device memory, the framebuffer's, a boot module's and an
    // object frozen already are `Invalid`; one mapped writable is `Busy`; and the object comes
    // before the counts (a fill-on-touch object mapped writable is `Invalid`).
    let job = child_job();
    let parent = pages_object(&job, 2);
    let slice = parent.slice(&job, 0, PAGE).expect("room for a slice");
    let on_touch = MemoryObject::create_on_touch(&job, 2 * PAGE).expect("room");
    let device =
        MemoryObject::create_physical(&job, crate::object::memory::TEST_DEVICE_BASE, 2 * PAGE)
            .expect("a free range");
    let fb = framebuffer::framebuffer().expect("the framebuffer object");
    let (screen, _) = fb.claim(&job).expect("the screen is free");
    let image = initrd().0;
    let frozen = pages_object(&job, 1);
    assert_eq!(frozen.image_tag(), 0);
    assert_eq!(frozen.freeze_image(2), Ok(()));
    assert_eq!(frozen.freeze_image(3), Err(Error::Invalid));
    assert_eq!(frozen.image_tag(), 2, "a second freeze cannot relabel code");
    for (what, object) in [
        ("a slice", &slice),
        ("fill-on-touch", &on_touch),
        ("device memory", &device),
        ("the framebuffer", &screen),
        ("a boot module", &image),
        ("frozen already", &frozen),
    ] {
        assert_eq!(object.can_freeze(), Err(Error::Invalid), "{what}");
        assert_eq!(object.freeze(), Err(Error::Invalid), "{what}");
    }
    // Nothing above froze the slice's parent, nor the fill-on-touch object.
    assert!(!parent.is_frozen() && !on_touch.is_frozen() && !device.is_frozen());
    assert_eq!(parent.write(0, b"x"), Ok(()));
    let writable = on_touch
        .mapped(Access::ReadWrite)
        .expect("writable is fine");
    assert_eq!(on_touch.freeze(), Err(Error::Invalid));
    drop(writable);
    let writable = parent.mapped(Access::ReadWrite).expect("writable is fine");
    assert_eq!(parent.can_freeze(), Ok(()));
    assert_eq!(parent.freeze(), Err(Error::Busy));
    assert!(!parent.is_frozen());
    assert_eq!((parent.mappings(), parent.writable()), (1, 1));
    drop(writable);
    assert_eq!(parent.freeze(), Ok(()));
    assert_eq!(parent.freeze(), Err(Error::Invalid));

    // The same through the system call, in the order of its checks, with handles the test
    // forged for what no call hands out (a slice with WRITE; device memory and the
    // framebuffer with DUPLICATE).
    let other = pages_object(&job, 2);
    let forged = other.slice(&job, 0, PAGE).expect("room for a slice");
    held(run_part(
        &job,
        "freeze_order",
        alloc::vec![
            (Object::DebugLog, DEBUG_LOG_RIGHTS),
            test_hooks::code_authority(),
            weak_authority(),
            (
                Object::Memory(forged.clone()),
                rights::READ | rights::WRITE | rights::MAP | rights::DUPLICATE
            ),
            (
                Object::Memory(device.clone()),
                MMIO_RIGHTS | rights::DUPLICATE
            ),
            (
                Object::Memory(screen.clone()),
                FRAMEBUFFER_MEMORY_RIGHTS | rights::DUPLICATE
            ),
        ],
        b"debug_log\0code\0weak\0slice\0mmio\0fb\0",
    ));
    // The program's refusals froze nothing of the test's.
    assert!(!other.is_frozen() && !device.is_frozen() && !screen.is_frozen());
    assert_eq!(other.write(0, b"x"), Ok(()));
    drop((
        slice, parent, on_touch, device, screen, image, frozen, forged, other,
    ));
    heap::settle_releases();
    assert_eq!(job.usage(), JobLimits::default());
});

ktest!(freeze_is_busy_while_writable, {
    // `Busy` while anything can write the object: a writable mapping in another address
    // space (the kernel's record of one, and another process's real one), a write under way
    // from the kernel side, a DMA pin; success once each is gone. A mapping made read-only
    // (`vm_protect`'s `lower`) no longer counts.
    let job = child_job();
    for what in ["a writable mapping", "a write under way", "a pin"] {
        let vmo = pages_object(&job, 1);
        let mapping = (what == "a writable mapping")
            .then(|| vmo.mapped(Access::ReadWrite).expect("writable is fine"));
        let writer = (what == "a write under way").then(|| vmo.writer().expect("writable"));
        let pin = (what == "a pin").then(|| vmo.pin().expect("pinnable"));
        assert_eq!(vmo.freeze(), Err(Error::Busy), "{what}");
        assert!(!vmo.is_frozen(), "{what}");
        drop((mapping, writer, pin));
        assert_eq!(vmo.freeze(), Ok(()), "{what}: once it is gone");
        assert_never_written(&vmo);
    }
    let vmo = pages_object(&job, 1);
    let mut mapping = vmo.mapped(Access::ReadWrite).expect("writable is fine");
    assert_eq!(vmo.freeze(), Err(Error::Busy));
    mapping.lower();
    assert_eq!(vmo.freeze(), Ok(()), "a lowered mapping is read-only");
    drop((mapping, vmo));

    // A writable mapping in another address space, in its page tables.
    let vmo = pages_object(&job, 2);
    let mut space = AddressSpace::new_user(&job).expect("room for an address space");
    let at = VirtAddr::new(0x1000_0000);
    space
        .map_object(at, &vmo, Access::ReadWrite)
        .expect("room for the mapping");
    assert_eq!(vmo.freeze(), Err(Error::Busy));
    let read = VirtAddr::new(0x2000_0000);
    space
        .map_object(read, &vmo, Access::Read)
        .expect("room for the mapping");
    assert_eq!(
        vmo.freeze(),
        Err(Error::Busy),
        "a read-only one changes nothing"
    );
    drop(space.unmap_object(at).expect("mapped"));
    assert_eq!(vmo.freeze(), Ok(()));
    // The read-only mapping stays, and reads the object's bytes.
    let (_, flags) = space.translate(read).expect("still mapped");
    assert!(!flags.contains(PageTableFlags::WRITABLE));
    drop((space, vmo));

    // Another process's writable mapping (`mapper`), until it unmaps.
    let vmo = pages_object(&job, 1);
    let (ours, theirs) = channel::create(&job).expect("room for a channel");
    let mapper = start(
        &job,
        "freeze_mapper",
        alloc::vec![
            (Object::Memory(vmo.clone()), VMO_RIGHTS),
            (Object::Channel(theirs), channel::END_RIGHTS),
        ],
        b"mapper\0ctl\0",
    );
    expect_message(&ours, b"mapped", &mapper);
    assert_eq!(vmo.freeze(), Err(Error::Busy));
    let mut byte = [0u8; 1];
    vmo.read(0, &mut byte).expect("in range");
    assert_eq!(byte[0], 0x44, "its write went through");
    send(&ours, b"unmap");
    expect_message(&ours, b"unmapped", &mapper);
    assert_eq!(vmo.freeze(), Ok(()));
    send(&ours, b"end");
    assert_eq!(ended(&mapper), Some(Exited(0)), "its first failed check");
    drop((mapper, ours));

    // From ring 3: this process's own writable mappings, whole and by range, and a pin.
    let dma = Dma::create(&job, ABSENT).expect("the function is free");
    held(run_part(
        &job,
        "freeze_busy",
        alloc::vec![
            (Object::DebugLog, DEBUG_LOG_RIGHTS),
            test_hooks::code_authority(),
            (Object::Dma(dma.clone()), DMA_RIGHTS),
            (Object::DebugLog, DEBUG_LOG_RIGHTS),
        ],
        b"debug_log\0code\0dma\0busy\0",
    ));
    assert_eq!(dma.pin_count(), 0);
    drop((dma, vmo));
    heap::settle_releases();
    assert_eq!(job.usage(), JobLimits::default());
});

ktest!(frozen_is_never_written, {
    // After the freeze, through the old handle (in the process that froze it) and through a
    // duplicate another process took before: `vmo_write`, `vmo_map` and `vmo_map_range` with
    // `MAP_WRITE` (with and without `MAP_REPLACE`) and `dma_pin` are `Invalid` (each pin
    // first made on an unfrozen object of the same size, which pins: pre-flight A6); a
    // read-only mapping made before still reads.
    let job = child_job();
    let vmo = pages_object(&job, 2);
    let dma = Dma::create(&job, ABSENT).expect("the function is free");
    let (ours2, theirs2) = channel::create(&job).expect("room for a channel");
    let other = start(
        &job,
        "freeze_other",
        alloc::vec![
            (Object::DebugLog, DEBUG_LOG_RIGHTS),
            (Object::Memory(vmo.clone()), VMO_RIGHTS),
            (Object::Dma(dma.clone()), DMA_RIGHTS),
            (Object::Channel(theirs2), channel::END_RIGHTS),
        ],
        b"debug_log\0other\0dma\0ctl\0",
    );
    expect_message(&ours2, b"ready", &other);
    assert!(!vmo.is_frozen());

    let (ours, theirs) = channel::create(&job).expect("room for a channel");
    let mut result = None;
    let log = crate::klog::capture(|| {
        let never = start(
            &job,
            "freeze_never",
            alloc::vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                test_hooks::code_authority(),
                (Object::Memory(vmo.clone()), VMO_RIGHTS),
                (Object::Dma(dma.clone()), DMA_RIGHTS),
                (Object::Channel(theirs), channel::END_RIGHTS),
            ],
            b"debug_log\0code\0never\0dma\0ctl\0",
        );
        expect_message(&ours, b"frozen", &never);
        result = Some(ended_within(&never, 60));
    });
    assert_eq!(
        result,
        Some(Some(Exited(0))),
        "number of the first check that failed (or it did not end); log:\n{log}"
    );
    assert_never_written(&vmo);

    // The other process, with its duplicate taken before the freeze.
    let log = crate::klog::capture(|| {
        send(&ours2, b"go");
        result = Some(ended_within(&other, 60));
    });
    assert_eq!(
        result,
        Some(Some(Exited(0))),
        "number of the first check that failed (or it did not end); log:\n{log}"
    );
    // Nothing is pinned, mapped or counted as written, and the bytes are what they were.
    assert_eq!(dma.pin_count(), 0);
    assert_eq!((vmo.mappings(), vmo.writable(), vmo.pins()), (0, 0, 0));
    let mut bytes = [0u8; 2];
    vmo.read(PAGE - 1, &mut bytes).expect("in range");
    assert_eq!(bytes, [0x10, 0x11]);
    drop((other, ours, ours2, dma, vmo));
    heap::settle_releases();
    assert_eq!(job.usage(), JobLimits::default());
});

ktest!(frozen_maps_executable, {
    // The frozen object maps executable, a slice of it too; from ring 3 the frozen handle
    // maps executable and the code there runs, a slice of it too, while a slice made from the
    // writable handle before the freeze has no EXECUTE (and never gets it).
    let job = child_job();
    let vmo = pages_object(&job, 2);
    let before = vmo.slice(&job, PAGE, PAGE).expect("room for a slice");
    assert_eq!(vmo.freeze(), Ok(()));
    let whole = vmo.mapped(Access::ReadExecute).expect("maps executable");
    let after = vmo.slice(&job, PAGE, PAGE).expect("room for a slice");
    assert!(
        after.is_frozen() && before.is_frozen(),
        "a slice answers for its parent"
    );
    let part = after.mapped(Access::ReadExecute).expect("maps executable");
    assert_eq!(vmo.mappings(), 2);
    assert_eq!(after.mapped(Access::ReadWrite).err(), Some(Error::Invalid));
    drop((whole, part, after, before, vmo));

    held(run_part(
        &job,
        "freeze_exec",
        alloc::vec![
            (Object::DebugLog, DEBUG_LOG_RIGHTS),
            test_hooks::code_authority(),
            (Object::DebugLog, DEBUG_LOG_RIGHTS),
        ],
        b"debug_log\0code\0exec\0",
    ));
    heap::settle_releases();
    assert_eq!(job.usage(), JobLimits::default());
});

ktest!(program_from_a_frozen_object_is_shared, {
    // As `executable_object_is_shared` (invariants M6, J13), from a frozen copy of a test
    // program: the handle `vmo_freeze` gives holds EXECUTE and MAP, so the loader maps every
    // segment the program cannot write from the object's own pages, in every program loaded
    // from it, and each writable page is a frame of the program's own; nothing more is
    // charged to the object's owner. From ring 3, a program freezes its own file and starts a
    // copy of itself from the frozen handle.
    let elf = crate::user::TEST_RANGE_RULES_ELF;
    let image = sumi_elf::parse(elf).expect("parses");
    let holder = child_job();
    let file = MemoryObject::create(&holder, elf.len() as u64).expect("room for the file");
    file.write(0, elf).expect("in range");
    // The writable handle may not share (no EXECUTE); the frozen one may.
    let share = rights::EXECUTE | rights::MAP;
    assert_ne!(VMO_RIGHTS & share, share);
    assert_eq!(VMO_FROZEN_RIGHTS & share, share);
    assert_eq!(file.freeze(), Ok(()));
    let held_frames = holder.usage();
    let source = Image {
        object: &file,
        share: true,
    };
    let shareable = |seg: &sumi_elf::Segment| {
        !seg.writable && seg.filesz == seg.memsz && seg.file_offset % PAGE == seg.vaddr % PAGE
    };
    let records = image.segments.iter().filter(|s| shareable(s)).count();
    assert!(records >= 2, "code and read-only data");
    let (job_a, job_b) = (child_job(), child_job());
    let first = load_linked(&job_a, &source, None).expect("it loads");
    let second = load_linked(&job_b, &source, None).expect("it loads");
    assert_eq!(file.mappings(), 2 * records);
    assert_eq!(file.writable(), 0);
    let mut shared = 0;
    for seg in &image.segments {
        let start = seg.vaddr & !(PAGE - 1);
        for (i, page) in (start..seg.vaddr + seg.memsz)
            .step_by(PAGE as usize)
            .enumerate()
        {
            let at = |space: &AddressSpace, base: u64| {
                space.translate(VirtAddr::new(base + page)).expect("mapped")
            };
            let ((one, flags), (two, _)) =
                (at(&first.space, first.base), at(&second.space, second.base));
            assert!(!flags.contains(PageTableFlags::WRITABLE) || seg.writable);
            assert_eq!(
                flags.contains(PageTableFlags::NO_EXECUTE),
                !seg.executable,
                "page {page:#x}"
            );
            let in_file = |frame| (0..file.page_count()).any(|p| file.frame(p) == frame);
            if shareable(seg) {
                assert_eq!(
                    one,
                    file.frame(seg.file_offset / PAGE + i as u64),
                    "page {page:#x}"
                );
                assert_eq!(one, two, "one frame in both programs");
                shared += 1;
            } else {
                assert!(!in_file(one) && !in_file(two), "page {page:#x}");
                assert_ne!(one, two);
            }
        }
    }
    assert!(shared > 0);
    // Nothing more is charged to the file's owner, and the file is still frozen.
    assert_eq!(holder.usage(), held_frames);
    assert_never_written(&file);
    drop((first, second, source));
    assert_eq!(file.mappings(), 0);
    drop(file);

    // From ring 3: `runs` freezes its own file and starts a copy of itself from the frozen
    // handle.
    let job = child_job();
    let own = MemoryObject::create(&job, TEST_FREEZE_RULES_ELF.len() as u64).expect("room");
    own.write(0, TEST_FREEZE_RULES_ELF).expect("in range");
    held(run_part(
        &job,
        "freeze_runs",
        alloc::vec![
            (Object::DebugLog, DEBUG_LOG_RIGHTS),
            test_hooks::code_authority(),
            (Object::Job(job.clone()), JOB_RIGHTS),
            (Object::Memory(own.clone()), VMO_RIGHTS),
        ],
        b"debug_log\0code\0runs\0self_elf\0",
    ));
    assert!(own.is_frozen());
    drop(own);
    heap::settle_releases();
    for job in [&holder, &job_a, &job_b, &job] {
        assert_eq!(job.usage(), JobLimits::default());
    }
});

ktest!(freeze_charges_nothing, {
    // The freeze charges nothing: the job's frames and kernel bytes, and the free frames,
    // are the same before and after, from the kernel side and (the handle's slot apart,
    // taken from the free list) from ring 3.
    let job = child_job();
    let vmo = pages_object(&job, 4);
    let (usage, free) = (job.usage(), pmm::free_frames());
    assert_eq!(vmo.freeze(), Ok(()));
    assert_eq!((job.usage(), pmm::free_frames()), (usage, free));
    drop(vmo);
    heap::settle_releases();
    assert_eq!(job.usage(), JobLimits::default());

    held(run_part(
        &job,
        "freeze_charges",
        alloc::vec![
            (Object::DebugLog, DEBUG_LOG_RIGHTS),
            test_hooks::code_authority(),
            (Object::Job(job.clone()), JOB_RIGHTS),
        ],
        b"debug_log\0code\0charges\0",
    ));
    heap::settle_releases();
    assert_eq!(job.usage(), JobLimits::default());
});

ktest!(freeze_needs_the_authority, {
    // Without the code authority nothing freezes: no handle, another object in its place
    // (the hardware authority among them), the authority without CODE; and no duplicate of
    // that one gains CODE. Nothing was frozen.
    assert_eq!(CODE_AUTHORITY_RIGHTS & rights::CODE, rights::CODE);
    let job = child_job();
    held(run_part(
        &job,
        "freeze_authority",
        alloc::vec![
            (Object::DebugLog, DEBUG_LOG_RIGHTS),
            weak_authority(),
            test_hooks::hardware_authority(),
        ],
        b"debug_log\0weak\0hardware\0",
    ));
    heap::settle_releases();
    assert_eq!(job.usage(), JobLimits::default());
});

ktest!(freeze_races_writable_map, {
    // Review focus: the freeze is atomic against a writable mapping made at the same
    // instant on another core. One thread maps a fresh object writable while the other
    // freezes it: exactly one wins each round, never both and never neither; a store
    // through a winning mapping reads back, and a winning freeze's handle maps executable
    // and runs. A round counts only with the two threads on different cores. Run with
    // `--repeat 20`.
    let job = child_job();
    let mut result = None;
    let log = crate::klog::capture(|| {
        let process = start_with(
            &job,
            TEST_FREEZE_RACE_ELF,
            "freeze_race",
            alloc::vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                test_hooks::code_authority(),
            ],
            b"debug_log\0code\0",
        );
        result = Some(ended_within(&process, 120));
    });
    assert_eq!(
        result,
        Some(Some(Exited(0))),
        "number of the first check that failed (or it did not end); log:\n{log}"
    );
    assert!(log.contains("freeze_race: held"), "log:\n{log}");
    let line = log
        .lines()
        .find(|line| line.contains(" mapped, "))
        .unwrap_or_else(|| panic!("no line with the counts; log:\n{log}"));
    let line = line.trim_end_matches("\\x0a");
    crate::arch::serial::serial_println!("freeze_races_writable_map: {line}");
    let crossed = line
        .split(", ")
        .find_map(|part| part.trim().strip_suffix(" crossed"))
        .and_then(|n| n.parse::<u64>().ok())
        .unwrap_or_else(|| panic!("no count of crossed rounds in {line:?}"));
    assert!(
        crossed > 0,
        "the two threads never ran on different cores, so nothing raced: {line:?}"
    );
    heap::settle_releases();
    assert_eq!(job.usage(), JobLimits::default());
});
