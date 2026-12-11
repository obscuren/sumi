//! Memory-object slices (`vmo_slice`, system call 73) and the system image's handle
//! (phase 7.7; invariants M12, M5, M6, B2, B3): the kernel's own view (`MemoryObject::slice`)
//! and a program's (`slice_rules`, in ring 3).

use alloc::sync::Arc;
use alloc::vec::Vec;

use sumi_abi::{DMA_RIGHTS, Error, Handle, JobLimits, SYSIMAGE_RIGHTS, rights};

use super::{Exited, child_job, ended, ended_within, receive, send, start_with};
use crate::ktest::ktest;
use crate::mm::vmm::Access;
use crate::mm::{heap, pmm};
use crate::object::channel::{self, End};
use crate::object::dma::Dma;
use crate::object::dma::tests::ABSENT;
use crate::object::job::{ChargeKind, Job, KERNEL_BYTES_MIN};
use crate::object::memory::{self, MemoryObject};
use crate::object::{DEBUG_LOG_RIGHTS, JOB_RIGHTS, Object};
use crate::sched::ExitStatus;
use crate::user::process::Process;
use crate::user::{
    TEST_SLICE_RULES_ELF, TEST_WX_RULES_ELF, init_bootstrap, initrd, sysimage, sysimage_module,
    test_hooks,
};

const PAGE: u64 = 4096;

/// What a slice of a handle with `VMO_RIGHTS` holds: everything but `WRITE`.
const SLICE_OF_FULL: u32 = rights::READ | rights::MAP | rights::DUPLICATE | rights::TRANSFER;

/// A memory object of `pages` pages charged to `job`, page `p` filled with the byte
/// `0x10 + p`.
fn pages_object(job: &Arc<Job>, pages: u64) -> Arc<MemoryObject> {
    let vmo = MemoryObject::create(job, pages * PAGE).expect("room for a memory object");
    for page in 0..pages {
        vmo.write(page * PAGE, &[0x10 + page as u8; PAGE as usize])
            .expect("in range");
    }
    vmo
}

/// Starts `slice_rules` in `job` as `name`, with `handles` named by `names`.
fn start(job: &Arc<Job>, name: &str, handles: Vec<(Object, u32)>, names: &[u8]) -> Arc<Process> {
    start_with(job, TEST_SLICE_RULES_ELF, name, handles, names)
}

/// Runs the part of `slice_rules` that takes its own job as `part` (`names` is
/// `debug_log`, then the part's name), to its end; how it ended, and what it logged.
fn run_part(
    job: &Arc<Job>,
    name: &str,
    names: &[u8],
) -> (Option<ExitStatus>, alloc::string::String) {
    let mut result = None;
    let log = crate::klog::capture(|| {
        let process = start(
            job,
            name,
            alloc::vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                (
                    Object::Job(crate::object::job::LiveJob::new(job.clone())),
                    JOB_RIGHTS
                ),
            ],
            names,
        );
        result = Some(ended_within(&process, 60));
    });
    (result.flatten(), log)
}

/// The handles a part of `slice_rules` reports on `ctl`: `handles\0`, then `count` values.
fn reported(ctl: &Arc<End>, count: usize, process: &Arc<Process>) -> Vec<Handle> {
    let report = receive(ctl).unwrap_or_else(|| {
        panic!(
            "no report: slice_rules ended with {:?} (the number of its first failed check)",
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
fn held(process: &Process, h: Handle) -> (Arc<MemoryObject>, u32) {
    let (object, rights) = process.handles.lock().get(h, 0).expect("a live handle");
    let Object::Memory(vmo) = object else {
        panic!("{h:?} names no memory object");
    };
    (vmo, rights)
}

ktest!(slice_rules_hold, {
    // Everything a program can check of slices alone, from ring 3 (see `slice_rules`' exit
    // codes): ranges, reads, what a slice's handle refuses, a slice of a slice, and a slice
    // outliving its parent's handle.
    let job = child_job();
    let (result, log) = run_part(&job, "slice_rules", b"debug_log\0rules\0");
    assert_eq!(
        result,
        Some(Exited(0)),
        "number of the first slice rule that failed (or it did not end); log:\n{log}"
    );
    assert!(
        log.contains("slice_rules: rules held"),
        "captured log:\n{log}"
    );
    assert_eq!(job.usage(), JobLimits::default());
});

ktest!(slice_rights_never_grow, {
    // A slice's handle holds the rights of the handle it was made from that are among
    // `VMO_SLICE_RIGHTS`: never WRITE, EXECUTE only from EXECUTE, and no slice at all
    // without DUPLICATE. `slice_rules` makes the slices and checks what a program sees; the
    // rights themselves are read here, in its handle table.
    let job = child_job();
    let full = pages_object(&job, 2);
    // An object no handle can write, with the system image's rights: only the image's
    // handle has them outside the tests.
    let exec = pages_object(&job, 2);
    let (ours, theirs) = channel::create(&job).expect("room for a channel");
    let process = start(
        &job,
        "slice_rights",
        alloc::vec![
            (Object::DebugLog, DEBUG_LOG_RIGHTS),
            (Object::Channel(theirs), channel::END_RIGHTS),
            (Object::Memory(full.clone()), memory::VMO_RIGHTS),
            (Object::Memory(exec.clone()), SYSIMAGE_RIGHTS),
            (
                Object::Memory(full.clone()),
                rights::READ | rights::DUPLICATE
            ),
            (Object::Memory(full.clone()), rights::READ | rights::MAP),
        ],
        b"debug_log\0ctl\0full\0exec\0plain\0nodup\0",
    );
    let handles = reported(&ours, 6, &process);
    let expected = [
        // Of `full` (`VMO_RIGHTS`): everything but WRITE; no EXECUTE appears.
        ("of full", SLICE_OF_FULL),
        // Of `exec`: EXECUTE is kept, and WRITE was never there.
        ("of exec", SYSIMAGE_RIGHTS),
        // Of `plain` (`READ | DUPLICATE`): no more than that.
        ("of plain", rights::READ | rights::DUPLICATE),
        // A slice of a slice has what the slice had.
        ("of the slice of exec", SYSIMAGE_RIGHTS),
        ("of the slice of full", SLICE_OF_FULL),
        // Of a duplicate of `exec` narrowed to `READ | MAP | DUPLICATE`: EXECUTE stays gone.
        (
            "of exec narrowed",
            rights::READ | rights::MAP | rights::DUPLICATE,
        ),
    ];
    for (h, (which, rights)) in handles.iter().zip(expected) {
        let (vmo, have) = held(&process, *h);
        assert!(vmo.is_slice(), "{which}");
        assert_eq!(have, rights, "{which}");
        assert_eq!(have & rights::WRITE, 0, "{which}");
        assert_eq!(have & !sumi_abi::VMO_SLICE_RIGHTS, 0, "{which}");
    }
    send(&ours, b"end");
    assert_eq!(
        ended(&process),
        Some(Exited(0)),
        "the number of its first failed check"
    );
    // Its executable mappings are gone with it, and left no count behind.
    assert_eq!((full.mappings(), exec.mappings()), (0, 0));
    assert_eq!(exec.write(0, &[0x10]), Ok(()));
    drop((process, ours, full, exec));
    assert_eq!(job.usage(), JobLimits::default());
});

ktest!(slice_reads_its_range_only, {
    // A slice reads the pages of its range, the parent's bytes at its offset, and nothing
    // past its own end. The kernel's own read is what the loader reads a program through.
    let job = child_job();
    let parent = pages_object(&job, 4);
    let slice = parent.slice(&job, PAGE, 2 * PAGE).expect("a slice");
    assert_eq!((slice.size(), slice.page_count()), (2 * PAGE, 2));
    assert!(slice.is_slice() && !slice.is_on_touch() && !slice.is_physical());
    assert!(!parent.is_slice());
    // Its pages are the parent's frames, not copies.
    assert_eq!(slice.frame(0), parent.frame(1));
    assert_eq!(slice.frame(1), parent.frame(2));
    let (mut ours, mut theirs) = ([0u8; 64], [0u8; 64]);
    for at in [0, PAGE - 32, 2 * PAGE - 64] {
        slice.read(at, &mut ours).expect("in the slice");
        parent.read(PAGE + at, &mut theirs).expect("in the parent");
        assert_eq!(ours, theirs, "at {at}");
    }
    slice.read(PAGE - 2, &mut ours[..4]).expect("in the slice");
    assert_eq!(ours[..4], [0x11, 0x11, 0x12, 0x12]);
    // What the parent's holder writes is read through the slice.
    parent.write(PAGE + 5, b"shared").expect("in range");
    slice.read(5, &mut ours[..6]).expect("in the slice");
    assert_eq!(&ours[..6], b"shared");
    parent.write(PAGE + 5, &[0x11; 6]).expect("in range");
    // Past the slice, though the parent has a page there.
    for (at, len) in [(2 * PAGE, 1), (2 * PAGE - 32, 64), (3 * PAGE, 1)] {
        assert_eq!(
            slice.read(at, &mut ours[..len]),
            Err(Error::Invalid),
            "{len} bytes at {at}"
        );
    }
    assert_eq!(slice.read(u64::MAX, &mut ours), Err(Error::Invalid));
    assert_eq!(slice.check_range(0, 2 * PAGE), Ok(()));
    assert_eq!(slice.check_range(0, 2 * PAGE + 1), Err(Error::Invalid));
    drop(slice);

    // The same through the system calls.
    let mut result = None;
    let log = crate::klog::capture(|| {
        let process = start(
            &job,
            "slice_reads",
            alloc::vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                (Object::Memory(parent.clone()), SLICE_OF_FULL),
            ],
            b"debug_log\0reads\0",
        );
        result = Some(ended_within(&process, 60));
    });
    assert_eq!(
        result,
        Some(Some(Exited(0))),
        "number of the first check that failed (or it did not end); log:\n{log}"
    );
    assert_eq!(parent.mappings(), 0);
    drop(parent);
    assert_eq!(job.usage(), JobLimits::default());
});

ktest!(slice_never_written, {
    // A slice is never written, mapped writable or pinned, whatever rights a handle to it
    // has: the object refuses, not only the rights. Nothing a refusal did stays counted.
    let job = child_job();
    let parent = pages_object(&job, 2);
    let slice = parent.slice(&job, 0, PAGE).expect("a slice");
    assert_eq!(slice.write(0, b"x"), Err(Error::Invalid));
    assert_eq!(slice.write(0, b""), Err(Error::Invalid));
    assert_eq!(slice.writer().err(), Some(Error::Invalid));
    assert_eq!(slice.pin().err(), Some(Error::Invalid));
    assert_eq!(slice.mapped(Access::ReadWrite).err(), Some(Error::Invalid));
    // No refusal left the parent counted as written, pinned or mapped: its slice may still
    // be mapped executable, and that mapping is the parent's to count.
    assert_eq!((parent.mappings(), parent.pins()), (0, 0));
    let executable = slice
        .mapped(Access::ReadExecute)
        .expect("nothing writes the parent");
    assert_eq!((parent.mappings(), slice.mappings()), (1, 1));
    assert_eq!(parent.writer().err(), Some(Error::Invalid));
    drop(executable);
    assert_eq!(parent.mappings(), 0);

    // From ring 3, with a handle to the slice that has WRITE (only a test can make one).
    let dma = Dma::create(&job, ABSENT).expect("the function is free");
    let mut result = None;
    let log = crate::klog::capture(|| {
        let process = start(
            &job,
            "slice_written",
            alloc::vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                (Object::Memory(slice.clone()), memory::VMO_RIGHTS),
                (Object::Dma(dma.clone()), DMA_RIGHTS),
            ],
            b"debug_log\0forged\0dma\0",
        );
        result = Some(ended_within(&process, 60));
    });
    assert_eq!(
        result,
        Some(Some(Exited(0))),
        "number of the first check that failed (or it did not end); log:\n{log}"
    );
    // Not a byte changed, nothing is pinned, and the parent is as writable as it was.
    let mut byte = [0u8; 1];
    slice.read(0, &mut byte).expect("in the slice");
    assert_eq!(byte, [0x10]);
    assert_eq!((parent.mappings(), parent.pins()), (0, 0));
    assert_eq!(parent.write(0, &[0x10]), Ok(()));
    assert_eq!(dma.pin(&parent, &job), Ok(()));
    assert_eq!(dma.unpin(&parent), Ok(()));
    drop((dma, slice, parent));
    assert_eq!(job.usage(), JobLimits::default());
});

ktest!(slice_of_slice_is_flat, {
    // A slice of a slice is a slice of the first object: its parent is never a slice, so a
    // chain of slices is never walked, and a slice holds nothing but that object.
    let job = child_job();
    let parent = pages_object(&job, 4);
    let outer = parent.slice(&job, PAGE, 3 * PAGE).expect("a slice");
    let inner = outer.slice(&job, PAGE, 2 * PAGE).expect("a slice of it");
    let of = |slice: &Arc<MemoryObject>| {
        let (root, first_page, pages) = slice.slice_of().expect("a slice");
        (Arc::ptr_eq(root, &parent), first_page, pages)
    };
    assert_eq!(of(&outer), (true, 1, 3));
    assert_eq!(of(&inner), (true, 2, 2));
    assert!(parent.slice_of().is_none());
    // The inner one does not hold the outer one.
    assert_eq!(Arc::strong_count(&outer), 1);
    drop(outer);
    let mut bytes = [0u8; 2];
    inner.read(PAGE - 1, &mut bytes).expect("in the slice");
    assert_eq!(bytes, [0x12, 0x13]);
    assert_eq!(inner.frame(0), parent.frame(2));
    // A third level, and its ranges count from the slice it was made from.
    let third = inner.slice(&job, PAGE, PAGE).expect("a slice of that");
    assert_eq!(of(&third), (true, 3, 1));
    assert_eq!(
        inner.slice(&job, PAGE, 2 * PAGE).err(),
        Some(Error::Invalid)
    );
    drop((third, inner));

    // The same made through the system calls: the objects behind the two handles.
    let (ours, theirs) = channel::create(&job).expect("room for a channel");
    let process = start(
        &job,
        "slice_flat",
        alloc::vec![
            (Object::DebugLog, DEBUG_LOG_RIGHTS),
            (Object::Channel(theirs), channel::END_RIGHTS),
            (Object::Memory(parent.clone()), SLICE_OF_FULL),
        ],
        b"debug_log\0ctl\0flat\0",
    );
    let handles = reported(&ours, 2, &process);
    let (outer, _) = held(&process, handles[0]);
    let (inner, _) = held(&process, handles[1]);
    assert_eq!(of(&outer), (true, 1, 3));
    assert_eq!(of(&inner), (true, 2, 2));
    let gone = Arc::downgrade(&outer);
    drop((outer, inner));
    // It closes the first slice and the parent's handle, and reads through the second.
    send(&ours, b"close");
    assert_eq!(
        receive(&ours).as_deref(),
        Some(&b"closed"[..]),
        "slice_rules ended with {:?} (the number of its first failed check)",
        process.status()
    );
    assert!(gone.upgrade().is_none(), "the second slice kept the first");
    // The weak reference holds the first slice's record's memory (not the slice): let go,
    // or the job below still pays for it.
    drop(gone);
    send(&ours, b"end");
    assert_eq!(
        ended(&process),
        Some(Exited(0)),
        "the number of its first failed check"
    );
    drop((process, ours, parent));
    assert_eq!(job.usage(), JobLimits::default());
});

ktest!(slice_outlives_parent_handle, {
    // A slice keeps its parent alive, with all the parent's frames, until the slice's own
    // last handle and last mapping are gone: then everything is back.
    let job = child_job();
    let free = pmm::free_frames();
    let parent = pages_object(&job, 8);
    let slice = parent.slice(&job, 2 * PAGE, 3 * PAGE).expect("a slice");
    assert_eq!((job.usage().frames, pmm::free_frames()), (8, free - 8));
    drop(parent);
    // The parent lives whole, not only the slice's three pages.
    assert_eq!((job.usage().frames, pmm::free_frames()), (8, free - 8));
    let mut bytes = [0u8; 2];
    slice.read(PAGE - 1, &mut bytes).expect("in the slice");
    assert_eq!(bytes, [0x12, 0x13]);
    // A mapping holds the slice as a handle does.
    let mapped = slice.mapped(Access::Read).expect("readable");
    drop(slice);
    assert_eq!((job.usage().frames, pmm::free_frames()), (8, free - 8));
    drop(mapped);
    assert_eq!(job.usage(), JobLimits::default());
    assert_eq!(pmm::free_frames(), free);

    // From ring 3, with real handles and a real mapping (`slice_rules` counts its job's
    // frames at each step). After a first run to warm up, a run leaves the root job and
    // the free frames exactly where they were.
    let run = |job: &Arc<Job>| run_part(job, "slice_outlives", b"debug_log\0outlives\0");
    let (result, log) = run(&child_job());
    assert_eq!(
        result,
        Some(Exited(0)),
        "number of the first check that failed (or it did not end); log:\n{log}"
    );
    let (frames, root) = (pmm::free_frames(), Job::root().usage());
    let (result, log) = run(&job);
    assert_eq!(
        result,
        Some(Exited(0)),
        "number of the first check that failed (or it did not end); log:\n{log}"
    );
    assert_eq!(job.usage(), JobLimits::default());
    assert_eq!(Job::root().usage(), root);
    assert_eq!(pmm::free_frames(), frames);
});

ktest!(slice_outlives_its_servers_job, {
    // A server, in a job S, makes an object and two slices of it and hands one to a client
    // in a job C, which maps it read-only. S's job is killed and its process reaped (as when
    // `sysfsd` ends while its clients hold its files). The client still reads the right bytes
    // through its handle and its mapping; the object's frames stay, charged to S, with its
    // record and the client's slice's, until the client's last handle and mapping are gone
    // (invariant M12: the parent is charged to whoever made it, a slice's record to the job
    // that asked for it); then everything is back.
    const PAGES: u64 = 4;
    // What a job pays for when all it holds is an object of four pages, with no handle, and
    // one slice of it: the parent's frames, and the two records as kernel bytes.
    let parent_and_slice = {
        let x = child_job();
        let parent = MemoryObject::create(&x, PAGES * PAGE).expect("room for an object");
        let slice = parent.slice(&x, PAGE, 2 * PAGE).expect("room for a slice");
        drop(parent);
        let usage = x.usage();
        drop(slice);
        heap::settle_releases();
        assert_eq!(x.usage(), JobLimits::default());
        usage
    };
    assert_eq!(parent_and_slice.frames, PAGES);
    assert!(parent_and_slice.kernel_bytes >= heap::PAGE_BYTES);

    // The channels are a third job's, so S and C pay only for what they make.
    let channels = child_job();
    let (server_job, client_job) = (child_job(), child_job());
    let (to_server, server_ctl) = channel::create(&channels).expect("room for a channel");
    let (to_client, client_ctl) = channel::create(&channels).expect("room for a channel");
    let (served, taken) = channel::create(&channels).expect("room for a channel");
    let server = start(
        &server_job,
        "server",
        alloc::vec![
            (Object::Channel(server_ctl), channel::END_RIGHTS),
            (Object::Channel(served), channel::END_RIGHTS),
        ],
        b"ctl\0serve\0",
    );
    let client = start(
        &client_job,
        "client",
        alloc::vec![
            (Object::Channel(client_ctl), channel::END_RIGHTS),
            (Object::Channel(taken), channel::END_RIGHTS),
        ],
        b"ctl\0client\0",
    );
    // The next message on `end` from `process`, which must be `expected`.
    let said = |end: &Arc<End>, process: &Arc<Process>, expected: &[u8]| {
        let got = receive(end);
        assert_eq!(
            got.as_deref(),
            Some(expected),
            "{} ended with {:?} (the number of its first failed check)",
            process.name,
            process.status()
        );
    };
    said(&to_server, &server, b"served");
    said(&to_client, &client, b"mapped");

    // Before: S holds the object (four frames) and both slices' records; C holds a handle and
    // a mapping, and pays for neither the object nor the slice: not a frame of them, and
    // nothing of their records.
    let (server_before, client_before) = (server_job.usage(), client_job.usage());
    let free_before = pmm::free_frames();
    assert!(
        server_before.frames > PAGES,
        "the object's frames and the server's own: {server_before:?}"
    );
    assert!(server_before.kernel_bytes >= parent_and_slice.kernel_bytes);

    // S's job is killed, and its process reaped.
    server_job.kill();
    assert_eq!(
        ended(&server),
        Some(ExitStatus::Killed {
            vector: sumi_abi::KILL_BY_MANAGE
        })
    );
    assert!(server_job.pids().is_empty());
    drop(server);
    heap::settle_releases();

    // Between: of S, the object and the client's slice are left, charged to S exactly as a
    // job that holds nothing but those two; its process and its own frames are gone, the
    // object's four frames are not (the free count rose by S's own frames alone). C pays what
    // it paid.
    assert_eq!(server_job.usage(), parent_and_slice);
    assert_eq!(server_job.usage().kernel_bytes, heap::held(&server_job));
    assert_eq!(
        pmm::free_frames(),
        free_before + (server_before.frames - PAGES) as usize,
        "the object's frames were freed with its maker's process"
    );
    assert_eq!(client_job.usage(), client_before);
    // The client reads the same bytes, through its handle and its mapping.
    send(&to_client, b"read");
    said(&to_client, &client, b"read");
    assert_eq!(client_job.usage(), client_before);
    let free_between = pmm::free_frames();

    // C closes its handle: the mapping holds the slice, and the slice the object.
    send(&to_client, b"close");
    said(&to_client, &client, b"closed");
    assert_eq!(server_job.usage(), parent_and_slice);
    assert_eq!(pmm::free_frames(), free_between);
    assert_eq!(client_job.usage().frames, client_before.frames);
    // C unmaps it: the slice goes, with it the object and its frames, and S pays nothing.
    send(&to_client, b"unmap");
    said(&to_client, &client, b"unmapped");
    heap::settle_releases();
    assert_eq!(server_job.usage(), JobLimits::default());
    assert_eq!(pmm::free_frames(), free_between + PAGES as usize);
    // C's page tables stay until its address space goes (M11); the object's frames were
    // never its.
    assert_eq!(client_job.usage().frames, client_before.frames);
    assert!(client_job.usage().kernel_bytes <= client_before.kernel_bytes);

    send(&to_client, b"end");
    assert_eq!(
        ended(&client),
        Some(Exited(0)),
        "the client's first failed check"
    );
    drop((client, to_client, to_server));
    heap::settle_releases();
    assert_eq!(client_job.usage(), JobLimits::default());
    assert_eq!(server_job.usage(), JobLimits::default());
});

ktest!(slice_bad_ranges, {
    // `Invalid`, and nothing made or charged: a range that is not whole pages, is empty or
    // does not lie inside the object; and any range of an object that has no frames of its
    // own to share (fill-on-touch, device memory).
    let job = child_job();
    let parent = pages_object(&job, 4);
    let before = job.usage();
    let top = !(PAGE - 1);
    for (offset, len) in [
        (1, PAGE),
        (0, PAGE + 1),
        (PAGE - 1, 1),
        (0, 0),
        (PAGE, 0),
        (4 * PAGE, PAGE),
        (3 * PAGE, 2 * PAGE),
        (0, 5 * PAGE),
        (top, PAGE),
        (PAGE, top),
        (top, top),
    ] {
        assert_eq!(
            parent.slice(&job, offset, len).err(),
            Some(Error::Invalid),
            "{len} bytes at {offset}"
        );
    }
    assert_eq!(job.usage(), before);
    assert_eq!(Arc::strong_count(&parent), 1);
    // The whole object and its last page are ranges.
    let whole = parent.slice(&job, 0, 4 * PAGE).expect("the whole object");
    let last = parent.slice(&job, 3 * PAGE, PAGE).expect("its last page");
    assert_eq!((whole.page_count(), last.page_count()), (4, 1));
    // A slice's ranges are checked against its own size.
    assert_eq!(last.slice(&job, PAGE, PAGE).err(), Some(Error::Invalid));
    assert_eq!(last.slice(&job, 0, 2 * PAGE).err(), Some(Error::Invalid));
    drop((whole, last));

    // A fill-on-touch object, with a page there or without.
    let touch = MemoryObject::create_on_touch(&job, 4 * PAGE).expect("room for the record");
    assert_eq!(touch.slice(&job, 0, PAGE).err(), Some(Error::Invalid));
    touch.fill_page(0).expect("room for a page");
    assert_eq!(touch.slice(&job, 0, PAGE).err(), Some(Error::Invalid));
    assert_eq!(touch.slice(&job, 0, 4 * PAGE).err(), Some(Error::Invalid));
    drop(touch);
    // Device memory far above RAM, below MAXPHYADDR (at least 36 bits).
    let device =
        MemoryObject::create_physical(&job, 0xE_0000_0000, 2 * PAGE).expect("a free range");
    assert_eq!(device.slice(&job, 0, PAGE).err(), Some(Error::Invalid));
    drop(device);
    assert_eq!(job.usage(), before);

    // The same through the system call, with the order of its checks.
    let (result, log) = run_part(&job, "slice_ranges", b"debug_log\0ranges\0");
    assert_eq!(
        result,
        Some(Exited(0)),
        "number of the first check that failed (or it did not end); log:\n{log}"
    );
    drop(parent);
    assert_eq!(job.usage(), JobLimits::default());
});

ktest!(slice_charges_its_record, {
    // A slice's record is charged to the job that asks for it (the caller's, for the system
    // call), not to the parent's; a job with no kernel bytes left gets `NoMemory`, and
    // nothing is left behind.
    let owner = child_job();
    let parent = pages_object(&owner, 2);
    let owned = owner.usage();
    let tight = Job::new_child(
        &Job::root(),
        JobLimits {
            kernel_bytes: KERNEL_BYTES_MIN,
            ..JobLimits::UNLIMITED
        },
        false,
    )
    .expect("room for a job");
    let slice = parent.slice(&tight, 0, PAGE).expect("room for a record");
    assert!(tight.usage().kernel_bytes >= heap::PAGE_BYTES);
    assert_eq!(tight.usage().kernel_bytes, heap::held(&tight));
    // No frame: the pages are the parent's, and stay charged where they were.
    assert_eq!(tight.usage().frames, 0);
    assert_eq!(owner.usage(), owned);
    drop(slice);
    heap::settle_releases();
    assert_eq!(tight.usage(), JobLimits::default());

    // No kernel bytes left.
    let fill = Job::charge(&tight, ChargeKind::KernelBytes, KERNEL_BYTES_MIN).expect("it fits");
    let free = pmm::free_frames();
    assert_eq!(parent.slice(&tight, 0, PAGE).err(), Some(Error::NoMemory));
    assert_eq!(
        Arc::strong_count(&parent),
        1,
        "a failed slice kept the parent"
    );
    assert_eq!(parent.mappings(), 0);
    assert_eq!(pmm::free_frames(), free);
    assert_eq!(owner.usage(), owned);
    drop(fill);
    assert_eq!(tight.usage(), JobLimits::default());
    // With room again it works.
    drop(parent.slice(&tight, PAGE, PAGE).expect("room again"));
    heap::settle_releases();
    assert_eq!(tight.usage(), JobLimits::default());
    drop(parent);
    assert_eq!(owner.usage(), JobLimits::default());
});

ktest!(sysimage_handle_rights, {
    // The system image (invariants B2, B3, M6): the bootloader loaded its module, the
    // kernel's object holds its bytes (its own frames, phase 7.8), and `init` gets it as `sysimage` with exactly
    // `SYSIMAGE_RIGHTS`: the one handle the kernel makes with EXECUTE, and never WRITE.
    let module = sysimage_module().expect("the system image module is loaded");
    let image = sysimage();
    assert!(image.size() >= module.len() as u64);
    let mut copy = alloc::vec![0u8; module.len()];
    image.read(0, &mut copy).expect("in range");
    assert!(copy == module, "the object holds the image");
    assert!(!image.is_slice());

    let (handles, names) = init_bootstrap(initrd().0, image.clone());
    let names: Vec<&[u8]> = names
        .split(|&b| b == 0)
        .filter(|name| !name.is_empty())
        .collect();
    assert_eq!(names.len(), handles.len());
    let at = names
        .iter()
        .position(|name| *name == b"sysimage")
        .expect("init gets a handle named sysimage");
    let (object, have) = &handles[at];
    assert!(matches!(object, Object::Memory(vmo) if Arc::ptr_eq(vmo, &image)));
    assert_eq!(*have, SYSIMAGE_RIGHTS);
    assert_eq!(
        SYSIMAGE_RIGHTS,
        rights::READ | rights::MAP | rights::EXECUTE | rights::DUPLICATE | rights::TRANSFER
    );
    assert_eq!(have & rights::WRITE, 0);
    // No other handle of init's carries EXECUTE, and no second handle names the image.
    for (i, (object, have)) in handles.iter().enumerate() {
        assert_eq!(have & rights::EXECUTE != 0, i == at, "handle {i}");
        let image_again = matches!(object, Object::Memory(vmo) if Arc::ptr_eq(vmo, &image));
        assert_eq!(image_again, i == at, "handle {i}");
    }
});

ktest!(wx_counts_through_slices, {
    // W^X counts a slice's mappings on its parent (invariant M6): a slice and its parent
    // are one object. The `wx_rules` writer maps the parent writable in its process; the
    // executor holds a slice of it (given EXECUTE through the test hook) and cannot map it
    // executable until the writer has unmapped; then the writer cannot map or write the
    // parent, the kernel cannot write it, and no device can be given it.
    let job = child_job();
    let parent = pages_object(&job, 2);
    let slice = parent.slice(&job, 0, PAGE).expect("a slice");
    // A second slice, of the page the first does not have: the counts are the object's,
    // not a page's.
    let other = parent.slice(&job, PAGE, PAGE).expect("a slice");
    let start = |role: &str, vmo: &Arc<MemoryObject>, rights| {
        let (ours, theirs) = channel::create(&job).expect("room for a channel");
        let mut names = b"debug_log\0ctl\0".to_vec();
        names.extend_from_slice(role.as_bytes());
        names.push(0);
        let process = start_with(
            &job,
            TEST_WX_RULES_ELF,
            role,
            alloc::vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                (Object::Channel(theirs), channel::END_RIGHTS),
                (Object::Memory(vmo.clone()), rights),
            ],
            &names,
        );
        (process, ours)
    };
    let (writer, writer_ctl) = start("writer", &parent, memory::VMO_RIGHTS);
    let (executor, executor_ctl) = start("executor", &slice, rights::READ | rights::MAP);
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
    // The parent is mapped writable in the writer's space: its slice is not executable in
    // the executor's, nor is the slice of its other page anywhere.
    send(&executor_ctl, b"refuse");
    said(&executor_ctl, b"refused");
    assert_eq!(
        other.mapped(Access::ReadExecute).err(),
        Some(Error::Invalid)
    );
    // The writer's mapping is counted once, on the parent; a slice has no count of its own.
    assert_eq!((parent.mappings(), slice.mappings()), (1, 1));
    // Once the writer has unmapped the parent, the slice may be executable.
    send(&writer_ctl, b"unmap");
    said(&writer_ctl, b"unmapped");
    send(&executor_ctl, b"accept");
    said(&executor_ctl, b"mapped");
    // The other way round. The slice is mapped executable: the writer finds `MAP_WRITE`
    // and `vmo_write` on the parent refused (its checks 7 and 8) and ends; the kernel
    // cannot write the parent either, a device cannot be given it, and the other slice
    // may be executable too.
    send(&writer_ctl, b"check");
    assert_eq!(
        ended(&writer),
        Some(Exited(0)),
        "the writer's first failed check"
    );
    assert_eq!(parent.write(0, b"k"), Err(Error::Invalid));
    assert_eq!(parent.write(PAGE, b"k"), Err(Error::Invalid));
    let dma = Dma::create(&job, ABSENT).expect("the function is free");
    assert_eq!(dma.pin(&parent, &job), Err(Error::Invalid));
    assert_eq!(parent.pins(), 0);
    let also = other
        .mapped(Access::ReadExecute)
        .expect("executable beside executable");
    assert_eq!(parent.mappings(), 2);
    drop(also);
    send(&executor_ctl, b"end");
    assert_eq!(
        ended(&executor),
        Some(Exited(0)),
        "the executor's first failed check"
    );
    // Every mapping is gone with its process: the parent is writable again, and can be
    // pinned; pinned, no slice of it is executable.
    assert_eq!(parent.mappings(), 0);
    assert_eq!(parent.write(0, b"k"), Ok(()));
    assert_eq!(dma.pin(&parent, &job), Ok(()));
    assert_eq!(
        slice.mapped(Access::ReadExecute).err(),
        Some(Error::Invalid)
    );
    assert_eq!(dma.unpin(&parent), Ok(()));
    drop((writer, executor, writer_ctl, executor_ctl, dma));
    drop((slice, other, parent));
    assert_eq!(job.usage(), JobLimits::default());
});
