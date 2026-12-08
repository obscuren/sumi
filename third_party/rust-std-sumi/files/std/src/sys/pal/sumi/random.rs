//! Random bytes (`HashMap`'s keys and the rest) from the kernel's generator (`random_get`).

pub fn fill_bytes(bytes: &mut [u8]) {
    // It fails only for memory that is not this process's, which a slice is not.
    if sumi_sys::random_get(bytes).is_err() {
        rtabort!("random_get failed");
    }
}
