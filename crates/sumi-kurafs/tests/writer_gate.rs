//! An integration test links the same library as a tool or guest, even
//! when the opt-in unit fixtures are enabled in the same cargo invocation.
use sumi_kurafs::{FormatOptions, Pool, format::FORMAT_VERSION, sim::SimDisk};

#[test]
fn normal_library_never_opts_into_the_experimental_writer() {
    assert_eq!(FORMAT_VERSION, 0x0001_0005);
    let pool = Pool::format(
        SimDisk::new(sumi_kurafs::MIN_POOL_BYTES),
        &FormatOptions {
            pool_uuid: [1; 16],
            device_uuid: [2; 16],
            now_ns: 1,
        },
    )
    .unwrap();
    let disk = pool.into_disk();
    assert_eq!(&disk.image()[8..12], &0x0001_0005u32.to_le_bytes());
}
