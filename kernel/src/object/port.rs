//! Ports: queues of packets (`port_create`, `port_wait`, `port_queue`).
//!
//! A port holds two kinds of packet, taken oldest first:
//! - **signal packets**, posted by observations (`wait_async`, see `wait`'s "Observations").
//!   Each is part of its observation ([`PacketLink`], inside a `wait::Observer`), so posting one
//!   links it into the port and never allocates or fails. They form an intrusive doubly linked
//!   list, so a cancel can take one back out from anywhere in it.
//! - **user packets** (`port_queue`), allocated and charged ([`PACKET_BYTES`]) to the caller's
//!   job until read or the port dies.
//!
//! Each packet gets a sequence number when it is queued; a take picks the head of the two
//! lists with the lower one.
//!
//! **Taking a packet.** [`Port::wait_through`] (and [`Port::wait`] for kernel threads) copies
//! the packet out *under the port's lock*, before it leaves the queue: if the copy faults, the
//! packet stays at the head and the call returns `Fault` (phase 5's commit-point rule). Once it
//! has left, a signal packet's observation is freed by the reader (`wait::consume`), after the
//! port's lock is dropped, while the reader still holds the port.
//!
//! **A port that dies** frees its user packets and nothing else: it never walks its signal
//! packets, which stay linked to each other in memory nobody reads any more. Their
//! observations are freed by whoever next takes them off their object's list (a cancel, which
//! finds the port gone). So a cancel never races a teardown over the links.
//!
//! **Locks.** A port's lock comes after observer lists and before waiter lists (see `wait`'s
//! "Locks"). A port's teardown takes only its own `IrqSpinLock` and frees memory, so it may run
//! in interrupt context, but never under an observer list's lock (asserted in ktest builds).

use alloc::collections::LinkedList;
use alloc::sync::Arc;
use core::fmt;
use core::ptr;

use sumi_abi::{Error, Handle, PACKET_USER, Packet};

use super::job::{Charge, ChargeKind, Job, entry_bytes};
use super::wait::{self, KILLED, Observer, WaiterList};
use crate::sched::{self, Wake};
use crate::sync::IrqSpinLock;
use crate::user::process::Process;

/// What a [`Port`] takes in its `Arc`.
pub const PORT_BYTES: u64 = (size_of::<Port>() + 2 * size_of::<usize>()) as u64;

/// What a queued user packet is charged: its node in the port's list.
pub const PACKET_BYTES: u64 = entry_bytes::<UserPacket>();

/// A queue of packets, and the threads waiting for one.
pub struct Port {
    queue: IrqSpinLock<Queue>,
    waiters: WaiterList,
    /// [`PORT_BYTES`], to the job of the process that created it.
    _charge: Charge,
}

/// A port's packets.
struct Queue {
    /// The oldest and newest signal packet, linked through their [`PacketLink`]s.
    first: *mut Observer,
    last: *mut Observer,
    /// The user packets, oldest first.
    user: LinkedList<UserPacket>,
    /// The sequence number of the next packet queued.
    next_seq: u64,
}

// SAFETY: the observation pointers are followed only under the port's lock, and point at
// observations that stay alive while their packets are linked here (see "Who frees an
// observation" in `wait`); a dead port never follows them.
unsafe impl Send for Queue {}

/// A user packet in a port.
struct UserPacket {
    seq: u64,
    packet: Packet,
    /// [`PACKET_BYTES`], to the job of the process that queued it.
    _charge: Charge,
}

/// An observation's place in its port's queue, and its packet. Part of a `wait::Observer`;
/// under the port's lock.
pub struct PacketLink {
    prev: *mut Observer,
    next: *mut Observer,
    /// Whether it is in the port's queue now.
    queued: bool,
    seq: u64,
    packet: Packet,
}

impl PacketLink {
    /// Not queued anywhere.
    pub const fn new() -> PacketLink {
        PacketLink {
            prev: ptr::null_mut(),
            next: ptr::null_mut(),
            queued: false,
            seq: 0,
            packet: Packet {
                key: 0,
                kind: 0,
                reserved: 0,
                data: [0; 4],
            },
        }
    }
}

impl Default for PacketLink {
    fn default() -> PacketLink {
        PacketLink::new()
    }
}

/// A packet taken off the queue, to be finished with ([`Port::finish`]) once the port's lock
/// is dropped.
enum Taken {
    /// A signal packet: its observation, which the reader frees.
    Signal(*mut Observer),
    /// A user packet, alone in its list, freed (with its charge) when dropped.
    User(LinkedList<UserPacket>),
}

/// The packet links of `obs`.
///
/// # Safety
///
/// `obs` is live, and the caller holds the lock of the port it is (or is to be) queued in.
unsafe fn link<'a>(obs: *mut Observer) -> &'a mut PacketLink {
    // SAFETY: the caller's guarantees: the links are ours under the port's lock.
    unsafe { &mut *Observer::packet_link(obs) }
}

impl Queue {
    /// Unlinks the signal packet of `obs`.
    ///
    /// # Safety
    ///
    /// `obs` is live and its packet is queued here; the port's lock is held (`self`).
    unsafe fn unlink(&mut self, obs: *mut Observer) {
        // SAFETY: the caller's guarantees: `obs` and its neighbours are queued here, under
        // this lock.
        unsafe {
            let l = link(obs);
            let (prev, next) = (l.prev, l.next);
            if prev.is_null() {
                self.first = next;
            } else {
                link(prev).next = next;
            }
            if next.is_null() {
                self.last = prev;
            } else {
                link(next).prev = prev;
            }
            l.prev = ptr::null_mut();
            l.next = ptr::null_mut();
            l.queued = false;
        }
    }

    fn is_empty(&self) -> bool {
        self.first.is_null() && self.user.is_empty()
    }
}

impl fmt::Debug for Port {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Port").finish_non_exhaustive()
    }
}

impl Port {
    /// An empty port, charged ([`PORT_BYTES`]) to `job`.
    pub fn new(job: &Arc<Job>) -> Result<Arc<Port>, Error> {
        let charge = Job::charge(job, ChargeKind::KernelBytes, PORT_BYTES)?;
        Ok(Arc::new(Port {
            queue: IrqSpinLock::new(Queue {
                first: ptr::null_mut(),
                last: ptr::null_mut(),
                user: LinkedList::new(),
                next_seq: 0,
            }),
            waiters: WaiterList::new(),
            _charge: charge,
        }))
    }

    /// `SIG_READABLE` while it holds a packet.
    pub fn signals(&self) -> u32 {
        if self.queue.lock().is_empty() {
            0
        } else {
            sumi_abi::SIG_READABLE
        }
    }

    /// The threads waiting on it (`port_wait`, and `wait_one` for `SIG_READABLE`).
    pub fn waiters(&self) -> &WaiterList {
        &self.waiters
    }

    /// Queues `packet` as a user packet (`kind` [`PACKET_USER`], reserved word 0), charged
    /// ([`PACKET_BYTES`]) to `job` until it is read or the port dies. `NoMemory` if `job` has
    /// no room.
    pub fn queue_user(&self, job: &Arc<Job>, packet: Packet) -> Result<(), Error> {
        let charge = Job::charge(job, ChargeKind::KernelBytes, PACKET_BYTES)?;
        // Allocated here, before the lock; linked under it without allocating.
        let mut one = LinkedList::new();
        one.push_back(UserPacket {
            seq: 0,
            packet: Packet {
                kind: PACKET_USER,
                reserved: 0,
                ..packet
            },
            _charge: charge,
        });
        {
            let mut q = self.queue.lock();
            if let Some(p) = one.front_mut() {
                p.seq = q.next_seq;
            }
            q.next_seq += 1;
            q.user.append(&mut one);
        }
        self.waiters.wake_all();
        Ok(())
    }

    /// Links the packet of the observation `obs`, set to `packet`, at the tail of the queue and
    /// wakes the waiters. Never allocates or fails. Called by `ObserverList::notify`, under the
    /// observation's list's lock, holding this port.
    ///
    /// # Safety
    ///
    /// `obs` is live, posted (by the caller, under its list's lock), its port is this one, and
    /// its packet is not queued.
    pub(super) unsafe fn post(&self, obs: *mut Observer, packet: Packet) {
        {
            let mut q = self.queue.lock();
            // SAFETY: the caller's guarantees; the port's lock is held.
            unsafe {
                let l = link(obs);
                assert!(!l.queued, "port: a packet posted twice");
                l.packet = packet;
                l.seq = q.next_seq;
                l.queued = true;
                l.prev = q.last;
                l.next = ptr::null_mut();
                if q.last.is_null() {
                    q.first = obs;
                } else {
                    link(q.last).next = obs;
                }
            }
            q.next_seq += 1;
            q.last = obs;
        }
        self.waiters.wake_all();
    }

    /// Takes the packet of the observation `obs` back out of the queue if it is still there;
    /// whether it was (if not, a reader took it). Called by a cancel, under the observation's
    /// list's lock.
    ///
    /// # Safety
    ///
    /// `obs` is live, posted, and its port is this one.
    pub(super) unsafe fn withdraw(&self, obs: *mut Observer) -> bool {
        let mut q = self.queue.lock();
        // SAFETY: the caller's guarantees; the port's lock is held, and a queued packet is in
        // this queue.
        unsafe {
            if !link(obs).queued {
                return false;
            }
            q.unlink(obs);
        }
        true
    }

    /// Copies the oldest packet out through `out`, under the port's lock, and takes it off the
    /// queue if that succeeded. `None` if the queue is empty; `Some(Err(..))`, with the packet
    /// still at the head, if `out` failed.
    fn take(
        &self,
        out: &mut impl FnMut(&Packet) -> Result<(), Error>,
    ) -> Option<Result<Taken, Error>> {
        let mut q = self.queue.lock();
        // SAFETY: a queued signal packet's observation is live; the port's lock is held.
        let signal = (!q.first.is_null()).then(|| unsafe { link(q.first).seq });
        let user = q.user.front().map(|p| p.seq);
        let from_signal = match (signal, user) {
            (None, None) => return None,
            (Some(s), Some(u)) => s < u,
            (Some(_), None) => true,
            (None, Some(_)) => false,
        };
        if from_signal {
            let obs = q.first;
            // SAFETY: as above.
            if let Err(e) = out(unsafe { &link(obs).packet }) {
                return Some(Err(e));
            }
            // SAFETY: `obs` is the head of this queue, under its lock.
            unsafe { q.unlink(obs) };
            Some(Ok(Taken::Signal(obs)))
        } else {
            let head = q.user.front().map(|p| p.packet)?;
            if let Err(e) = out(&head) {
                return Some(Err(e));
            }
            // Splitting moves the nodes without freeing any: the taken one is freed, with its
            // charge, once the lock is dropped.
            let rest = q.user.split_off(1);
            Some(Ok(Taken::User(core::mem::replace(&mut q.user, rest))))
        }
    }

    /// Finishes with a packet [`take`](Port::take) took, after the port's lock is dropped:
    /// frees a signal packet's observation (taking it off its object's list), or the user
    /// packet. The caller holds the port (it calls this through an `Arc`), so a cancel that
    /// finds the observation taken leaves it alone.
    fn finish(&self, taken: Taken) {
        match taken {
            Taken::Signal(obs) => {
                #[cfg(feature = "ktest")]
                tests::consume_delay();
                // SAFETY: `take` took its packet off this port's queue, and the caller still
                // holds this port.
                unsafe { wait::consume(obs) };
            }
            Taken::User(packet) => drop(packet),
        }
    }

    /// Blocks until a packet is queued, copies it out through `out` (under the port's lock:
    /// see "Taking a packet") and takes it, or returns `TimedOut` once `deadline` has passed
    /// with none queued (`None` waits forever; a deadline already passed checks once). Each
    /// check first confirms that `handle` still names a port in the table of `process` (the
    /// `port_wait` system call, for a thread of `process`): `BadHandle` if it does not, at the
    /// start or once a close or move of the handle wakes the wait. `Fault` (or whatever `out`
    /// returned), with the packet left at the head, if `out` failed. A killed thread gives up
    /// at once (see `wait::KILLED`). The caller holds the port, and has checked the handle's
    /// type and rights.
    pub fn wait_through(
        &self,
        process: &Process,
        handle: Handle,
        deadline: Option<u64>,
        mut out: impl FnMut(&Packet) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.wait_checking(deadline, &mut out, || process.handles.lock().names(handle))
    }

    /// [`wait_through`](Port::wait_through) for a kernel thread, which holds the port: no
    /// handle to check, and the packet is returned.
    #[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests
    pub fn wait(&self, deadline: Option<u64>) -> Result<Packet, Error> {
        let mut got = Packet::default();
        self.wait_checking(
            deadline,
            &mut |p| {
                got = *p;
                Ok(())
            },
            || true,
        )?;
        Ok(got)
    }

    fn wait_checking(
        &self,
        deadline: Option<u64>,
        out: &mut impl FnMut(&Packet) -> Result<(), Error>,
        named: impl Fn() -> bool,
    ) -> Result<(), Error> {
        loop {
            let ready = || {
                if !named() {
                    return Some(Err(Error::BadHandle));
                }
                self.take(out)
            };
            match sched::block_on(&[&self.waiters], deadline, ready) {
                Wake::Ready(Ok(taken)) => {
                    self.finish(taken);
                    return Ok(());
                }
                Wake::Ready(Err(e)) => return Err(e),
                Wake::TimedOut => return Err(Error::TimedOut),
                Wake::Killed => return Err(KILLED),
                Wake::Woken => {}
            }
        }
    }

    /// How many packets are queued (ktest builds).
    #[cfg(feature = "ktest")]
    pub fn len(&self) -> usize {
        let q = self.queue.lock();
        let (mut n, mut at) = (q.user.len(), q.first);
        while !at.is_null() {
            n += 1;
            // SAFETY: a queued packet's observation is live; the port's lock is held.
            at = unsafe { link(at).next };
        }
        n
    }
}

impl Drop for Port {
    fn drop(&mut self) {
        // Its teardown may take the last references to user packets' jobs; it must not run
        // under an observer list's lock (see `wait`'s "Dropping what a post upgraded").
        #[cfg(feature = "ktest")]
        assert!(
            !wait::observer_lock_held(),
            "port: torn down under an observer list's lock"
        );
        // The user packets go with the queue. The signal packets still linked are left as they
        // are: their observations are freed by whoever takes them off their lists.
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::sync::Arc;
    use alloc::vec::Vec;
    use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

    use sumi_abi::{Error, JobLimits, PACKET_SIGNAL, Packet, SIG_EXITED, SIG_READABLE};

    use super::*;
    use crate::ktest::ktest;
    use crate::object::channel;
    use crate::object::memory::{MemoryObject, VMO_RIGHTS};
    use crate::object::wait::tests::{code, exited_within, hold, job, process, write};
    use crate::object::wait::{self, Waitable, deadline_after, observe, observers_of};
    use crate::object::{DEBUG_LOG_RIGHTS, JOB_RIGHTS, Object};
    use crate::sched::{self, ExitStatus, ThreadId};
    use crate::time;
    use crate::user::identity::Identity;
    use crate::user::process;
    use crate::user::{TEST_EXIT_ZERO_ELF, TEST_PORT_RULES_ELF};

    /// How the reader of a signal packet pauses between taking it and consuming it, to widen
    /// the window a close can fall into: 0 not at all, [`HOLD`] until [`RELEASE`] is set (at
    /// most 5 s), anything else sleeps that many nanoseconds.
    static CONSUME_DELAY_NS: AtomicU64 = AtomicU64::new(0);
    const HOLD: u64 = u64::MAX;
    /// Set while a reader pauses in that window.
    static IN_WINDOW: AtomicBool = AtomicBool::new(false);
    /// Ends a [`HOLD`].
    static RELEASE: AtomicBool = AtomicBool::new(false);

    pub(super) fn consume_delay() {
        match CONSUME_DELAY_NS.load(Ordering::SeqCst) {
            0 => {}
            HOLD => {
                IN_WINDOW.store(true, Ordering::SeqCst);
                let start = time::nanos_since_boot();
                while !RELEASE.swap(false, Ordering::SeqCst)
                    && time::nanos_since_boot() - start < 5_000_000_000
                {
                    sched::sleep(1_000_000);
                }
                IN_WINDOW.store(false, Ordering::SeqCst);
            }
            ns => sched::sleep(ns),
        }
    }

    fn user(key: u64) -> Packet {
        Packet {
            key,
            kind: 99,
            reserved: 7,
            data: [key, 2 * key, 3 * key, 4 * key],
        }
    }

    ktest!(port_rules_hold, {
        let job = job();
        let spawn_into = job_child(&job);
        let image = MemoryObject::create(&job, TEST_EXIT_ZERO_ELF.len() as u64).expect("room");
        image.write(0, TEST_EXIT_ZERO_ELF).expect("in range");
        let (_, program) = process::spawn(
            &job,
            TEST_PORT_RULES_ELF,
            "port_rules",
            Identity::ROOT,
            alloc::vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                (Object::Job(spawn_into.clone()), JOB_RIGHTS),
                (Object::Memory(image), VMO_RIGHTS),
            ],
            b"debug_log\0job\0exit_zero\0",
        )
        .expect("port_rules loads");
        let ended = wait::wait_one(
            &Waitable::Process(program.clone()),
            SIG_EXITED,
            deadline_after(120_000_000_000),
        );
        assert_eq!(ended, Ok(SIG_EXITED), "port_rules did not end in time");
        assert_eq!(
            program.status(),
            Some(ExitStatus::Exited(0)),
            "number of the first port rule that failed"
        );
        drop(program);
        assert!(spawn_into.pids().is_empty());
        assert_eq!(spawn_into.usage(), JobLimits::default());
        drop(spawn_into);
        assert_eq!(job.usage(), JobLimits::default());
    });

    fn job_child(job: &Arc<Job>) -> Arc<Job> {
        Job::new_child(job, JobLimits::UNLIMITED).expect("room for a job")
    }

    ktest!(user_packet_charged, {
        let job = job();
        let port = Port::new(&job).expect("room for a port");
        let start = job.usage().kernel_bytes;
        for key in 1..=3 {
            port.queue_user(&job, user(key)).unwrap();
            assert_eq!(job.usage().kernel_bytes, start + key * PACKET_BYTES);
        }
        assert_eq!(port.signals(), SIG_READABLE);
        for key in 1..=3 {
            let got = port.wait(Some(0)).unwrap();
            assert_eq!(
                got,
                Packet {
                    kind: PACKET_USER,
                    reserved: 0,
                    ..user(key)
                }
            );
            assert_eq!(job.usage().kernel_bytes, start + (3 - key) * PACKET_BYTES);
        }
        assert_eq!(port.signals(), 0);
        assert_eq!(port.wait(Some(0)), Err(Error::TimedOut));
        // A packet still queued goes, with its charge, with the port.
        port.queue_user(&job, user(9)).unwrap();
        drop(port);
        assert_eq!(job.usage(), JobLimits::default());
        // No room: NoMemory, and nothing queued.
        let tight = Job::new_child(
            &job,
            JobLimits {
                kernel_bytes: PORT_BYTES,
                ..JobLimits::UNLIMITED
            },
        )
        .expect("room for a job");
        let port = Port::new(&tight).expect("room for the port alone");
        assert_eq!(port.queue_user(&tight, user(1)), Err(Error::NoMemory));
        assert_eq!(port.len(), 0);
        drop((port, tight));
        assert_eq!(job.usage(), JobLimits::default());
    });

    /// The port the threads of [`port_wait_many_threads`] wait on.
    static MANY: IrqSpinLock<Option<Arc<Port>>> = IrqSpinLock::new(None);
    /// The keys they received (each bit once), and how many.
    static SEEN: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];
    static COUNT: AtomicU32 = AtomicU32::new(0);
    static REPEATS: AtomicU32 = AtomicU32::new(0);
    const MANY_PACKETS: u32 = 400;

    /// Takes packets from [`MANY`] until 400 were counted overall or none came for 5 s;
    /// exits with the sum of its keys.
    fn take_many() {
        let port = MANY.lock().clone().expect("a port");
        let mut sum = 0i64;
        while COUNT.load(Ordering::SeqCst) < MANY_PACKETS {
            match port.wait(deadline_after(5_000_000_000)) {
                Ok(p) => {
                    let bit = 1u64 << (p.key % 64);
                    if SEEN[(p.key / 64) as usize].fetch_or(bit, Ordering::SeqCst) & bit != 0 {
                        REPEATS.fetch_add(1, Ordering::SeqCst);
                    }
                    sum += p.key as i64;
                    COUNT.fetch_add(1, Ordering::SeqCst);
                }
                Err(_) => break,
            }
        }
        drop(port);
        sched::exit(sum)
    }

    ktest!(port_wait_many_threads, {
        let job = job();
        let port = Port::new(&job).expect("room for a port");
        *MANY.lock() = Some(port.clone());
        let ids: Vec<ThreadId> = (0..4)
            .map(|_| sched::spawn_kernel(take_many, "port-taker").expect("a thread"))
            .collect();
        for key in 1..=u64::from(MANY_PACKETS) {
            port.queue_user(&job, user(key)).unwrap();
        }
        let mut sum = 0;
        for id in ids {
            match sched::join_within(id, 60_000_000_000) {
                ExitStatus::Exited(s) => sum += s,
                other => panic!("a taker ended as {other:?}"),
            }
        }
        // Threads still blocked when the last packet went wake by their deadline.
        assert_eq!(COUNT.load(Ordering::SeqCst), MANY_PACKETS);
        assert_eq!(REPEATS.load(Ordering::SeqCst), 0, "a key came twice");
        assert_eq!(sum, 80_200);
        MANY.lock().take();
        assert_eq!(port.len(), 0);
        drop(port);
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(many_observers_one_port, {
        let job = job();
        let p = process(&job);
        let port = Port::new(&job).expect("room for a port");
        let start = job.usage();
        let mut writers = Vec::new();
        for key in 0..1000 {
            let (a, b) = channel::create(&job).expect("room for a channel");
            let hb = hold(&p, b.clone());
            observe(&Object::Channel(b), &p, hb, SIG_READABLE, &port, key, &job).unwrap();
            writers.push((a, hb));
        }
        assert_eq!(port.len(), 0);
        for (a, _) in &writers {
            write(&job, a, b"x");
        }
        assert_eq!(port.len(), 1000);
        let mut seen = [false; 1000];
        for _ in 0..1000 {
            let got = port.wait(Some(0)).expect("a packet");
            assert_eq!(got.kind, PACKET_SIGNAL);
            assert!(!seen[got.key as usize], "key {} came twice", got.key);
            seen[got.key as usize] = true;
        }
        assert_eq!(port.wait(Some(0)), Err(Error::TimedOut));
        for (a, hb) in writers {
            p.close_handle(hb).expect("the handle is open");
            drop(a);
        }
        // Only the handle table's growth is left, on top of where it started.
        assert_eq!(job.usage().frames, start.frames);
        drop((p, port));
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(dead_port_frees_observations, {
        let job = job();
        // The writes are charged elsewhere, so only the observations change `job`'s usage.
        let writes = job_child(&Job::root());
        let p = process(&job);
        let mut ends = Vec::new();
        for _ in 0..100 {
            let (a, b) = channel::create(&job).expect("room for a channel");
            let hb = hold(&p, b.clone());
            ends.push((a, b, hb));
        }
        let before = job.usage();
        let port = Port::new(&job).expect("room for a port");
        for (key, (_, b, hb)) in ends.iter().enumerate() {
            let object = Object::Channel(b.clone());
            observe(&object, &p, *hb, SIG_READABLE, &port, key as u64, &job).unwrap();
        }
        drop(port);
        assert_eq!(
            job.usage().kernel_bytes,
            before.kernel_bytes + 100 * wait::OBSERVER_BYTES
        );
        // Triggered with their port gone, they free themselves and their charge.
        for (a, b, _) in &ends {
            write(&writes, a, b"x");
            assert_eq!(observers_of(&Object::Channel(b.clone())).unwrap().len(), 0);
        }
        assert_eq!(job.usage(), before);
        drop(ends);
        drop(p);
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(writes.usage(), JobLimits::default());
    });

    /// A port, a process and its handle to the port.
    type PortHandle = (Arc<Port>, Arc<Process>, Handle);

    /// Hands a [`PortHandle`] to a kernel thread.
    static WAIT_ON: IrqSpinLock<Option<PortHandle>> = IrqSpinLock::new(None);

    /// Waits, without a deadline, through the handle in [`WAIT_ON`]; exits with the key or
    /// the error's code.
    fn port_wait_through() {
        let (port, p, h) = WAIT_ON.lock().take().expect("a port to wait on");
        let mut key = 0;
        let result = port.wait_through(&p, h, deadline_after(10_000_000_000), |got| {
            key = got.key;
            Ok(())
        });
        drop((port, p));
        sched::exit(result.map_or_else(|e| e as i64, |()| key as i64))
    }

    ktest!(close_port_while_waiting, {
        let job = job();
        let p = process(&job);
        let port = Port::new(&job).expect("room for a port");
        let h = p
            .handles
            .lock()
            .insert(Object::Port(port.clone()), sumi_abi::PORT_RIGHTS)
            .unwrap();
        *WAIT_ON.lock() = Some((port.clone(), p.clone(), h));
        let waiter = sched::spawn_kernel(port_wait_through, "port-waiter").expect("a thread");
        assert!(
            wait::tests::until_blocked(waiter),
            "the waiter ended without blocking"
        );
        p.close_handle(h).expect("the handle is open");
        assert!(
            exited_within(waiter, 2_000_000_000),
            "closing the handle did not end the wait"
        );
        assert_eq!(
            sched::join(waiter),
            ExitStatus::Exited(code(Err(Error::BadHandle)))
        );
        // A packet queued now is still there: the waiter took nothing.
        port.queue_user(&job, user(4)).unwrap();
        assert_eq!(port.len(), 1);
        drop((p, port));
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(close_races_port_wait, {
        // Each round: a packet posted for an observation; a reader takes it while the
        // observation's handle is closed. Even rounds close inside the reader's window between
        // take and consume (the cancel must leave the observation to the reader); odd rounds
        // close after giving the reader a varying head start, and either may come first. A user packet queued after
        // the close ends the reader's wait if the cancel took the signal packet back.
        const ROUNDS: u32 = 40;
        let job = job();
        let (mut read, mut withdrawn, mut skipped) = (0, 0, 0);
        for round in 0..ROUNDS {
            let p = process(&job);
            let port = Port::new(&job).expect("room for a port");
            let (a, b) = channel::create(&job).expect("room for a channel");
            let hb = hold(&p, b.clone());
            let object = Object::Channel(b);
            observe(&object, &p, hb, SIG_READABLE, &port, 1, &job).unwrap();
            let list = observers_of(&object).expect("an end").clone();
            drop(object);
            write(&job, &a, b"x");
            assert_eq!(port.len(), 1);
            let in_window = round % 2 == 0;
            CONSUME_DELAY_NS.store(if in_window { HOLD } else { 1_000_000 }, Ordering::SeqCst);
            let (w0, s0) = (wait::tests::withdrawn(), wait::tests::skipped());
            // The reader waits through a handle of its own to the port.
            let h = p
                .handles
                .lock()
                .insert(Object::Port(port.clone()), sumi_abi::PORT_RIGHTS)
                .unwrap();
            *WAIT_ON.lock() = Some((port.clone(), p.clone(), h));
            let reader = sched::spawn_kernel(port_wait_through, "port-reader").expect("a thread");
            let start = time::nanos_since_boot();
            if in_window {
                while !IN_WINDOW.load(Ordering::SeqCst) {
                    assert!(
                        time::nanos_since_boot() - start < 5_000_000_000,
                        "the reader never took the packet"
                    );
                    sched::sleep(1_000_000);
                }
            } else {
                // A varying head start for the reader, 0 to 4 ms, so the close lands before,
                // during or after its take.
                let head_start = u64::from(round / 2 % 5) * 1_000_000;
                while time::nanos_since_boot() - start < head_start {
                    core::hint::spin_loop();
                }
            }
            p.close_handle(hb).expect("the handle is open");
            RELEASE.store(true, Ordering::SeqCst);
            port.queue_user(&job, user(2)).unwrap();
            let status = sched::join_within(reader, 15_000_000_000);
            CONSUME_DELAY_NS.store(0, Ordering::SeqCst);
            RELEASE.store(false, Ordering::SeqCst);
            let (dw, ds) = (wait::tests::withdrawn() - w0, wait::tests::skipped() - s0);
            let got_signal = match status {
                ExitStatus::Exited(1) => true,
                ExitStatus::Exited(2) => false,
                other => panic!("round {round}: the reader ended as {other:?}"),
            };
            if in_window {
                assert!(got_signal, "round {round}: the reader lost its packet");
                assert_eq!((dw, ds), (0, 1), "round {round}: the cancel took it back");
            }
            // Either the reader consumed it or the cancel took it back: never both, never
            // neither.
            assert_eq!(u32::from(got_signal) + dw, 1, "round {round}");
            read += u32::from(got_signal);
            withdrawn += dw;
            skipped += ds;
            assert_eq!(list.len(), 0);
            // Only the user packet can be left.
            while let Ok(left) = port.wait(Some(0)) {
                assert_eq!(left.key, 2);
            }
            drop((p, port, a, list));
            assert_eq!(job.usage(), JobLimits::default());
        }
        crate::klog::kinfo!(
            tag: "port",
            "close_races_port_wait: {ROUNDS} rounds: {read} read ({skipped} with the close \
             in the window), {withdrawn} taken back by the close"
        );
    });
}
