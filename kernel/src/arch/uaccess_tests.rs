const USER_RW: PageTableFlags = PageTableFlags::PRESENT
    .union(PageTableFlags::USER_ACCESSIBLE)
    .union(PageTableFlags::WRITABLE)
    .union(PageTableFlags::NO_EXECUTE);

/// A user address space with writable user pages at 0x400000 and 0x401000, the first
/// filled with 0x11 and the second with 0x22 (its first word is 0x2222_2222), a read-only
/// one at 0x403000, and nothing at 0x402000.
fn test_space() -> AddressSpace {
    let mut space = AddressSpace::new_user(&Job::root()).expect("a page table root");
    let read_only = USER_RW.difference(PageTableFlags::WRITABLE);
    let pages = [
        (0x40_0000, 0x11, USER_RW),
        (0x40_1000, 0x22, USER_RW),
        (0x40_3000, 0x33, read_only),
    ];
    for (va, fill, flags) in pages {
        let frame = space.map_new(VirtAddr::new(va), flags).expect("map");
        let p = (boot::hhdm_offset() + frame.as_u64()) as *mut u8;
        // SAFETY: the frame was just mapped into an inactive address space; the HHDM
        // maps it.
        unsafe { core::ptr::write_bytes(p, fill, 4096) };
    }
    space
}

/// Runs `f` with `space` active and interrupts off (the copies must work so, and a switch
/// back to this kernel thread would reactivate the kernel's address space).
fn in_space<R>(space: &AddressSpace, f: impl FnOnce() -> R) -> R {
    interrupts::disable();
    space.activate();
    let r = f();
    // SAFETY: interrupts are off; the test space was loaded by `activate` (it never joined
    // its set of active cores), so there is nothing to leave: back to the kernel's.
    unsafe { vmm::switch_to(None, None) };
    interrupts::enable();
    r
}

ktest!(uaccess_copies_and_faults, {
    let space = test_space();
    let before = fixups();
    let mut buf = [0u8; 8];
    let mut tail = [0u8; 8];
    let (read, wrote, back, unmapped_in, unmapped_out, read_only, word, no_word) =
        in_space(&space, || {
            // SAFETY (all four copies): the kernel buffers are valid for their lengths.
            unsafe {
                (
                    copy_in(buf.as_mut_ptr(), 0x40_0ffc, 8),
                    copy_out(0x40_1ffc, [1u8, 2, 3, 4].as_ptr(), 4),
                    copy_in(tail.as_mut_ptr(), 0x40_1ffc, 4),
                    // Runs from a mapped page into the hole: faults part way.
                    copy_in(tail.as_mut_ptr(), 0x40_1ffc, 8),
                    copy_out(0x40_2000, [9u8].as_ptr(), 1),
                    copy_out(0x40_3000, [9u8].as_ptr(), 1),
                    read_u32(0x40_1000),
                    read_u32(0x40_2000),
                )
            }
        });
    assert_eq!(read, Ok(()));
    assert_eq!(buf, [0x11, 0x11, 0x11, 0x11, 0x22, 0x22, 0x22, 0x22]);
    assert_eq!((wrote, back), (Ok(()), Ok(())));
    assert_eq!(tail[..4], [1, 2, 3, 4]);
    assert_eq!(
        (unmapped_in, unmapped_out, read_only),
        (Err(Fault), Err(Fault), Err(Fault))
    );
    assert_eq!((word, no_word), (Ok(0x2222_2222), Err(Fault)));
    assert_eq!(
        fixups() - before,
        4,
        "each faulting access resumed at its fixup"
    );
});

ktest!(uaccess_refuses_ranges_outside_user_space, {
    let mut buf = [0u8; 8];
    let before = fixups();
    // Refused before any access, whatever is mapped: nothing faults.
    // SAFETY: `buf` is valid for 8 bytes.
    unsafe {
        assert_eq!(copy_in(buf.as_mut_ptr(), USER_TOP - 4, 8), Err(Fault));
        assert_eq!(copy_in(buf.as_mut_ptr(), u64::MAX - 3, 8), Err(Fault));
        assert_eq!(copy_out(0xffff_8000_0000_0000, buf.as_ptr(), 8), Err(Fault));
        // Nothing to copy: no address is looked at.
        assert_eq!(copy_in(buf.as_mut_ptr(), u64::MAX, 0), Ok(()));
        assert_eq!(copy_out(0xffff_8000_0000_0000, buf.as_ptr(), 0), Ok(()));
    }
    assert_eq!(read_u32(USER_TOP), Err(Fault));
    assert_eq!(read_u32(0x40_0002), Err(Fault), "not aligned");
    assert_eq!(fixups(), before);
    #[cfg(target_arch = "x86_64")]
    assert_eq!(entries().len(), 2, "one fault site per routine");
});
