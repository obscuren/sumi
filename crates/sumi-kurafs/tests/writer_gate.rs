//! The linked engine has exactly one writer, independent of unit-test features.
#[path = "support/activation.rs"]
mod activation;
use sumi_kurafs::{FormatOptions, Pool, format::FORMAT_VERSION, sim::SimDisk};

#[test]
fn linked_engine_always_formats_revision_six() {
    assert_eq!(FORMAT_VERSION, 0x0001_0006);
    let pool = Pool::format(
        SimDisk::new(sumi_kurafs::MIN_POOL_BYTES),
        &FormatOptions {
            pool_uuid: [1; 16],
            device_uuid: [2; 16],
            install_uuid: [0x49; 16],
            now_ns: 1,
        },
    )
    .unwrap();
    let disk = pool.into_disk();
    assert_eq!(&disk.image()[8..12], &0x0001_0006u32.to_le_bytes());
}
