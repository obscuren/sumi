ktest!(core_sets_display_as_lists, {
    assert_eq!(alloc::format!("{}", CoreSet(0b1110)), "1 2 3");
    assert_eq!(alloc::format!("{}", CoreSet(1 << 63 | 1)), "0 63");
    assert_eq!(alloc::format!("{}", CoreSet(0)), "");
});

/// The core [`record_core`] ran on (`u64::MAX` before it ran).
static RAN_ON: AtomicU64 = AtomicU64::new(u64::MAX);

fn record_core() {
    RAN_ON.store(
        u64::from(interrupts::without_interrupts(percpu::index)),
        Ordering::SeqCst,
    );
}

ktest!(kernel_thread_spawned_on_a_core_runs_there, {
    assert_eq!(cores(), 4);
    RAN_ON.store(u64::MAX, Ordering::SeqCst);
    // Another core than this thread's.
    let target = (sched::this_core() + 1) % cores();
    // Queued on the target core, whose idle loop runs it (an idle core's queue is never
    // stolen from). This thread spins meanwhile, so its own core is not idle either.
    let id = sched::spawn_kernel_on(target, record_core, "recorder").expect("a thread");
    let start = time::nanos_since_boot();
    while RAN_ON.load(Ordering::SeqCst) == u64::MAX {
        assert!(
            since(start) < 10_000_000_000,
            "the thread spawned on core {target} did not run"
        );
        core::hint::spin_loop();
    }
    assert_eq!(
        sched::join_within(id, 10_000_000_000),
        ExitStatus::Exited(0)
    );
    assert_eq!(RAN_ON.load(Ordering::SeqCst), u64::from(target));
});

ktest!(smp1_smoke, {
    // Run on its own at -smp 1 (xtask), and with every other test at -smp 4.
    assert_eq!(
        process::run_program(&Job::root(), TEST_EXIT_ZERO_ELF, "exit_zero"),
        ExitStatus::Exited(0)
    );
    // One channel round trip: a ping one way, a pong back.
    let job = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).expect("room for a job");
    let mut table = HandleTable::new(&job);
    let (a, b) = channel::create(&job).expect("room for a channel");
    let send = |from: &Arc<channel::End>, table: &mut HandleTable, bytes: &[u8]| {
        let mut m = Message::new(from, Identity::ROOT.stamp(1, 1), bytes.len(), 0).expect("room");
        m.bytes_mut().copy_from_slice(bytes);
        from.write(m, table, &[]).expect("the peer is open");
    };
    let receive = |at: &Arc<channel::End>, table: &mut HandleTable| {
        let got = at
            .read(table, MSG_MAX_BYTES, MSG_MAX_HANDLES)
            .map_err(|(e, _)| e)
            .expect("a message is queued");
        alloc::vec::Vec::from(got.bytes())
    };
    send(&a, &mut table, b"ping");
    assert_eq!(receive(&b, &mut table), b"ping");
    send(&b, &mut table, b"pong");
    assert_eq!(receive(&a, &mut table), b"pong");
});
