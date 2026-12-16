/// A core's mailbox for [`call_on`]: one call at a time, from its posting until the target's
/// handler has taken it (the result goes to the caller's own [`Reply`]).
struct Mailbox {
    /// Claimed by a caller, with interrupts off until it has posted and sent the IPI; freed by
    /// the target's handler once it has taken the call.
    busy: AtomicBool,
    /// The posted `fn(usize) -> usize`, as an address.
    func: AtomicUsize,
    arg: AtomicUsize,
    /// The caller's [`Reply`]; set last, so non-null means "posted". The handler takes it.
    reply: AtomicPtr<Reply>,
}

/// Where a call's result goes: a local of the [`call_on`] that waits for it.
struct Reply {
    result: AtomicUsize,
    /// The call has run and `result` holds its result.
    done: AtomicBool,
}

static MAILBOXES: [Mailbox; MAX_CPUS] = [const {
    Mailbox {
        busy: AtomicBool::new(false),
        func: AtomicUsize::new(0),
        arg: AtomicUsize::new(0),
        reply: AtomicPtr::new(core::ptr::null_mut()),
    }
}; MAX_CPUS];

/// Runs `f(arg)` on core `cpu`, with interrupts off there (in its call interrupt handler),
/// and returns its result. The caller waits with interrupts on, so it still serves calls and
/// IPIs aimed at its own core meanwhile; it runs `f` itself, with interrupts off, if `cpu` is
/// its own core. `f` must be short and must not block. Panics if `cpu` is not up, or does not
/// run `f` within [`CALL_TIMEOUT_NS`].
///
/// A caller holds `cpu`'s mailbox only with interrupts off, from claiming it to sending the
/// IPI; the target frees it when its handler takes the call. So no preempted caller can keep
/// the mailbox from a higher-priority thread on its core that spins for it.
#[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests (and later shootdowns)
pub fn call_on(cpu: u32, f: fn(usize) -> usize, arg: usize) -> usize {
    assert!(
        interrupts::are_enabled(),
        "smp::call_on with interrupts off"
    );
    let target = percpu::get(cpu).unwrap_or_else(|| panic!("smp::call_on: core {cpu} is not up"));
    let mailbox = &MAILBOXES[cpu as usize];
    // Alive until `done` is seen set below, which is the handler's last touch of it.
    let reply = Reply {
        result: AtomicUsize::new(0),
        done: AtomicBool::new(false),
    };
    let begin = time::nanos_since_boot();
    loop {
        {
            let _irq = IrqOff::new();
            if percpu::index() == cpu {
                return f(arg);
            }
            // Acquire: pairs with the handler's Release when it freed the mailbox, so its
            // reads of the previous call happen before the writes below.
            if mailbox
                .busy
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
            {
                mailbox.func.store(f as usize, Ordering::Relaxed);
                mailbox.arg.store(arg, Ordering::Relaxed);
                // Release: the handler (Acquire) sees `func` and `arg`. The IPI is sent after
                // this store. The architecture orders device delivery after posting.
                mailbox
                    .reply
                    .store(core::ptr::from_ref(&reply).cast_mut(), Ordering::Release);
                send_call(target);
                break;
            }
        }
        // Another caller's call is in the mailbox: wait (interrupts on) for its handler.
        assert!(
            since(begin) < CALL_TIMEOUT_NS,
            "smp::call_on: core {cpu}'s mailbox stayed busy for {} s",
            CALL_TIMEOUT_NS / 1_000_000_000
        );
        core::hint::spin_loop();
    }
    // The thread may move to `cpu` from here on: the IPI then interrupts its own core, which
    // serves it as soon as the thread waits below with interrupts on.
    let begin = time::nanos_since_boot();
    // Acquire: pairs with the handler's Release, so `result` is the call's.
    while !reply.done.load(Ordering::Acquire) {
        assert!(
            since(begin) < CALL_TIMEOUT_NS,
            "smp::call_on: core {cpu} did not run the call within {} s",
            CALL_TIMEOUT_NS / 1_000_000_000
        );
        core::hint::spin_loop();
    }
    reply.result.load(Ordering::Relaxed)
}

pub(super) fn take_call() {
    let mailbox = &MAILBOXES[percpu::index() as usize];
    // Acquire: pairs with the caller's Release, so `func` and `arg` are the call's.
    let reply = mailbox.reply.swap(core::ptr::null_mut(), Ordering::Acquire);
    if !reply.is_null() {
        let f = mailbox.func.load(Ordering::Relaxed);
        let arg = mailbox.arg.load(Ordering::Relaxed);
        // Release: the reads above happen before the next caller's writes.
        mailbox.busy.store(false, Ordering::Release);
        // SAFETY: `call_on` stores only `fn(usize) -> usize` pointers, as addresses.
        let f = unsafe { core::mem::transmute::<usize, fn(usize) -> usize>(f) };
        let result = f(arg);
        // SAFETY: the caller waits until `done` is set, so its `Reply` is alive until the
        // store below, the last touch of it here.
        let reply = unsafe { &*reply };
        reply.result.store(result, Ordering::Relaxed);
        // Release: the caller (Acquire) sees `result`.
        reply.done.store(true, Ordering::Release);
    }
}
