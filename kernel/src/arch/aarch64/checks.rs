//! Scheduler and object checks for the isolated ARM boot profile.
use super::{Console, gic, percpu, smp};
use crate::mm::heap;
use crate::object::{
    job::{Job, KERNEL_BYTES_MIN},
    port::Port,
    timer::{Timer, TimerCount},
};
use crate::sched::{self, ExitStatus};
use crate::sync::Mutex;
use crate::time::nanos_since_boot;
use core::fmt::Write;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use sumi_abi::{Error, JobLimits, PACKET_USER, Packet, SIG_SIGNALED};

static RAN: AtomicBool = AtomicBool::new(false);
static FINISHED: AtomicU64 = AtomicU64::new(0);
static LOCK: Mutex<u64> = Mutex::new(0);

fn witness() {
    assert_eq!(percpu::index(), 0);
    RAN.store(true, Ordering::Release);
}

fn worker() {
    let start = nanos_since_boot();
    sched::sleep(8_000_000);
    assert!(nanos_since_boot() - start >= 8_000_000);
    for _ in 0..32 {
        let mut n = LOCK.lock();
        *n += 1;
        sched::yield_now();
    }
    FINISHED.fetch_add(1, Ordering::Release);
}

fn objects() {
    let job = Job::new_child(
        &Job::root(),
        JobLimits {
            kernel_bytes: KERNEL_BYTES_MIN,
            ..JobLimits::UNLIMITED
        },
        false,
    )
    .unwrap();
    let before = job.usage();
    let result = heap::charging(&job, KERNEL_BYTES_MIN + 4096, || {
        panic!("over-quota scope entered")
    });
    assert!(matches!(result, Err(Error::NoMemory)));
    assert_eq!(job.usage(), before);
    {
        let port = Port::new(&job).unwrap();
        let timer = Timer::new(&job, &TimerCount::new()).unwrap();
        assert!(job.usage().kernel_bytes > 0);
        assert_eq!(heap::held(&job), job.usage().kernel_bytes);
        for key in 0..8 {
            port.queue_user(
                &job,
                Packet {
                    key,
                    data: [key; 4],
                    ..Default::default()
                },
            )
            .unwrap();
        }
        for key in 0..8 {
            let packet = port.wait(Some(nanos_since_boot() + 500_000_000)).unwrap();
            assert_eq!(
                (packet.kind, packet.key, packet.data),
                (PACKET_USER, key, [key; 4])
            );
        }
        assert!(matches!(
            port.wait(Some(nanos_since_boot() + 4_000_000)),
            Err(Error::TimedOut)
        ));
        timer.set(nanos_since_boot() + 1_000_000_000);
        timer.cancel();
        assert_eq!(timer.signals(), 0);
        let deadline = nanos_since_boot() + 8_000_000;
        timer.set(deadline);
        loop {
            let wake = sched::block_on(&[timer.waiters()], Some(deadline + 1_000_000_000), || {
                (timer.signals() == SIG_SIGNALED).then_some(())
            });
            match wake {
                sched::Wake::Ready(()) => break,
                sched::Wake::Woken => continue,
                _ => panic!("timer object failed to fire"),
            }
        }
        assert!(nanos_since_boot() >= deadline);
        timer.cancel();
        assert_eq!(timer.signals(), 0);
    }
    let mut limit = crate::time::SpinDeadline::after(2_000_000_000, 1);
    // Deallocation releases the charge before heap::leave decrements
    // the slab count. A timer can release its final reference on another CPU.
    while job.usage() != before || heap::held(&job) != 0 {
        assert!(!limit.passed(), "job charge leak");
        sched::yield_now();
    }
    assert_eq!(heap::held(&job), 0);
    assert_eq!(heap::overruns(), 0);
}

pub(super) fn run() {
    super::paging::check();
    writeln!(Console, "VM: isolation, protection and reclamation passed").unwrap();
    let module = crate::boot::modules().next().unwrap();
    super::user::check(&sumi_initrd::Archive::new(module.bytes));
    // With only CPU 0 registered this loop requires true timer preemption.
    assert_eq!(smp::cores(), 1);
    let id = sched::spawn_kernel(witness, "preempt").unwrap();
    let mut limit = crate::time::SpinDeadline::after(2_000_000_000, 1);
    gic::start_periodic();
    while !RAN.load(Ordering::Acquire) {
        assert!(!limit.passed(), "no timer preemption");
        core::hint::spin_loop();
    }
    assert_eq!(sched::join(id), ExitStatus::Exited(0));
    writeln!(Console, "scheduler: timer preemption passed").unwrap();
    smp::start_schedulers();
    let count = smp::cores();
    let mut ids = alloc::vec::Vec::new();
    for cpu in 0..count {
        ids.push(sched::spawn_kernel_on(cpu, worker, "deadline").unwrap());
    }
    for id in ids {
        assert_eq!(sched::join(id), ExitStatus::Exited(0));
    }
    assert_eq!(FINISHED.load(Ordering::Acquire), u64::from(count));
    writeln!(
        Console,
        "scheduler: sleep and join passed for {count} workers"
    )
    .unwrap();
    assert_eq!(*LOCK.lock(), u64::from(count) * 32);
    objects();
    writeln!(
        Console,
        "objects: mutex, timer, port and job charges passed"
    )
    .unwrap();
    // Kernel TTBR0 is empty. Force each exception-table entry to execute.
    let mut byte = 1u8;
    unsafe {
        assert!(super::uaccess::copy_in(&mut byte, 4096, 1).is_err());
        assert!(super::uaccess::copy_out(4096, &byte, 1).is_err());
    }
    assert!(super::uaccess::read_u32(4096).is_err());
    assert_eq!(byte, 1);
    writeln!(
        Console,
        "uaccess: recoverable load, store and word faults passed"
    )
    .unwrap();
    programs(&sumi_initrd::Archive::new(module.bytes));
    let init = crate::start_init();
    let (tag, expected) = if count == 1 {
        ("hellostd", "goodbye from std")
    } else {
        ("stdrules", "all passed")
    };
    let mut deadline = crate::time::SpinDeadline::after(60_000_000_000, 1);
    let blank = sumi_initrd::Archive::new(module.bytes)
        .find("etc/blank")
        .is_some();
    let mut disk = false;
    let mut done = false;
    loop {
        assert_eq!(init.status(), None, "init ended early");

        crate::log_ring::last_records_unlocked(64, |record| {
            if blank
                && record.tag == "kurafsd"
                && record
                    .text
                    .starts_with("no Kura pool on blk0 (no partition table)")
            {
                disk = true;
            }
            if !blank && record.tag == "diskhello" && record.text.contains("from-kura") {
                disk = true;
            }
            if record.tag == tag && record.text == expected {
                done = true;
            }
        });
        if done && disk {
            break;
        }
        assert!(
            !deadline.passed(),
            "service timeout: std={done} disk={disk}"
        );
        sched::sleep(10_000_000);
    }
    assert!(
        super::its::DISK_IRQ.load(core::sync::atomic::Ordering::Acquire),
        "missing disk MSI-X"
    );
    // A service may still be printing its exit status on a different
    // CPU. Serialize the final records with that writer until poweroff.
    crate::klog::with_serial(|| {
        writeln!(
            Console,
            "virtio-blk: MSI-X delivered, {}",
            if blank {
                "blank disk detected"
            } else {
                "Kura service launched"
            }
        )
        .unwrap();
        writeln!(Console, "services: init, nsd and {tag} passed").unwrap();
        writeln!(Console, "Sumi ARM boot check passed").unwrap();
        super::power_off()
    })
}

fn programs(archive: &sumi_initrd::Archive<'_>) {
    use crate::{
        object::{DEBUG_LOG_RIGHTS, JOB_RIGHTS, Object},
        user::{identity::Identity, process},
    };
    let names = [
        "bad_ptr",
        "copy_fault",
        "read_fault",
        "handle_rules",
        "chan_rules",
        "stack_small",
        "deep_main",
        "vmo_rules",
        "hello-std",
        "cores",
    ];
    for name in names {
        writeln!(Console, "process: {name}").unwrap();
        let job = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).unwrap();
        let mut handles = alloc::vec![(Object::DebugLog, DEBUG_LOG_RIGHTS)];
        let mut labels = &b"debug_log\0"[..];
        if name == "vmo_rules" {
            handles.push((Object::Job(job.clone()), JOB_RIGHTS));
            labels = b"debug_log\0job\0";
        }
        let path = alloc::format!("bin/{name}");
        let (_, child) = process::spawn(
            &job,
            archive.find(&path).unwrap(),
            name,
            Identity::ROOT,
            handles,
            labels,
        )
        .expect("spawn");
        assert_eq!(child.wait_exit(), ExitStatus::Exited(0), "{name}");
        drop(child);
        assert_eq!(job.usage(), JobLimits::default(), "{name} leaked charges");
    }
    writeln!(Console, "process: {} syscall fixtures passed", names.len()).unwrap();
}
