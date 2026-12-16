fn whoami(_: usize) -> usize {
    // Runs with interrupts off (in the call handler, or inline under the caller's guard).
    assert!(!interrupts::are_enabled(), "call_on ran with interrupts on");
    percpu::index() as usize
}

ktest!(call_on_runs_there, {
    assert_eq!(cores(), 4);
    for c in 0..cores() {
        assert_eq!(call_on(c, whoami, 0), c as usize, "call_on({c})");
    }
    // The argument and result pass through.
    assert_eq!(call_on(1, |x| x * 3, 14), 42);
});

fn ticks_here(_: usize) -> usize {
    percpu::current().ticks() as usize
}

ktest!(aps_tick, {
    assert_eq!(cores(), 4);
    let before: [usize; 4] = core::array::from_fn(|c| call_on(c as u32, ticks_here, 0));
    let start = time::nanos_since_boot();
    while since(start) < 100_000_000 {
        core::hint::spin_loop();
    }
    for c in 1..4 {
        let n = call_on(c, ticks_here, 0) - before[c as usize];
        assert!(n >= 5, "core {c}: only {n} timer ticks in 100 ms");
    }
});
