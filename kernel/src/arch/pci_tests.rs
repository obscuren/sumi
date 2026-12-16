ktest!(pci_config_checks_arguments, {
    let vendor = if cfg!(target_arch = "aarch64") {
        0x1b36
    } else {
        0x8086
    };
    assert_eq!(config_read(0, 0, 2), Ok(vendor));
    assert_eq!(config_read(0, 0, 4).map(|v| v & 0xFFFF), Ok(vendor));
    assert_eq!(config_read(0, 1, 1), Ok(vendor >> 8));
    // Unaligned, too wide, too far, not a width, not a function.
    assert_eq!(config_read(0, 2, 4), Err(Error::Invalid));
    assert_eq!(config_read(0, 1, 2), Err(Error::Invalid));
    assert_eq!(config_read(0, 256, 1), Err(Error::Invalid));
    assert_eq!(config_read(0, 0, 3), Err(Error::Invalid));
    assert_eq!(config_read(0, 0, 0), Err(Error::Invalid));
    assert_eq!(config_read(0x1_0000, 0, 2), Err(Error::Invalid));
    assert_eq!(config_read(u64::MAX, 0, 2), Err(Error::Invalid));
    assert_eq!(config_write(0, 0x40, 2, 0x1_0000), Err(Error::Invalid));
    assert_eq!(config_write(0, 0x41, 2, 0), Err(Error::Invalid));
    assert_eq!(config_update(0, 2, 4, |v| v), Err(Error::Invalid));
    assert_eq!(config_update(0x1_0000, 0, 2, |v| v), Err(Error::Invalid));
    // An update reads, then writes the low bytes of what `f` returns: the disk's (00:03.0)
    // command register, its Bus Master Enable bit flipped and flipped back.
    let disk = 0x18;
    let before = config_read(disk, COMMAND, 2).expect("readable");
    let flip = |v: u32| (v ^ COMMAND_BUS_MASTER) | 0xFFFF_0000;
    assert_eq!(config_update(disk, COMMAND, 2, flip), Ok(before));
    assert_eq!(
        config_read(disk, COMMAND, 2),
        Ok(before ^ COMMAND_BUS_MASTER)
    );
    assert_eq!(
        config_update(disk, COMMAND, 2, flip),
        Ok(before ^ COMMAND_BUS_MASTER)
    );
    assert_eq!(config_read(disk, COMMAND, 2), Ok(before));
    // A function that is not there reads as all ones (bus 15, device 31).
    assert_eq!(config_read(0x0FF8, 0, 2), Ok(0xFFFF));
    assert_eq!(config_read(0x0FF8, 0, 4), Ok(0xFFFF_FFFF));
});
