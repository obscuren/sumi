/// A kernel page no other code maps (the `vmm` tests use the start of this region).
const TEST_PAGE: u64 = 0xFFFF_C000_0010_0000;

/// The running core and another one. Only "the running core" at the time of the call:
/// each test that relies on staying there checks that it did, or keeps the other cores busy
/// so that nothing moves it (`sched::occupy_other_cores`).
fn me_and_other() -> (u32, u32) {
    assert_eq!(smp::cores(), 4, "QEMU runs -smp 4");
    let me = sched::this_core();
    (me, if me == 1 { 2 } else { 1 })
}

fn since(begin: u64) -> u64 {
    time::nanos_since_boot().saturating_sub(begin)
}

/// Fills the frame at `frame` with `byte`, through the HHDM.
fn fill(frame: PhysAddr, byte: u8) {
    // SAFETY: the test allocated the frame and nothing else uses it; the HHDM maps it.
    unsafe {
        core::ptr::write_bytes(
            (boot::hhdm_offset() + frame.as_u64()) as *mut u8,
            byte,
            PAGE_SIZE as usize,
        )
    };
}

/// Reads the byte at `addr` (for `smp::call_on`).
fn read_byte(addr: usize) -> usize {
    // SAFETY: the test keeps a page mapped at `addr` while it calls this.
    usize::from(unsafe { (addr as *const u8).read_volatile() })
}

ktest!(shootdown_reaches_other_core, {
    let (_, other) = me_and_other();
    let v = VirtAddr::new(TEST_PAGE);
    let x = pmm::alloc_frame().expect("a frame");
    let y = pmm::alloc_frame().expect("a frame");
    fill(x, 0xAA);
    fill(y, 0xBB);
    let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE;
    vmm::kernel().lock().map(v, x, flags).expect("map");
    // The other core reads V: its TLB now maps V to X.
    assert_eq!(smp::call_on(other, read_byte, v.as_u64() as usize), 0xAA);
    assert_eq!(vmm::remap_kernel_page(v, y), x);
    assert_eq!(
        smp::call_on(other, read_byte, v.as_u64() as usize),
        0xBB,
        "core {other} read the old frame through a stale TLB entry"
    );
    let back = vmm::kernel().lock().unmap(v);
    assert_eq!(back, Ok(y));
    shootdown(all_cores(), v..v + PAGE_SIZE);
    pmm::free_frame(x);
    pmm::free_frame(y);
});
