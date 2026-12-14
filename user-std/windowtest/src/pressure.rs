//! Isolate each resource limit inside the process whose job pays for it.
//! Exercise another operation after pressure drains. No drawing authority.
use sumi_abi::{CHANNEL_QUEUE_MAX, HANDLE_TABLE_MAX, MSG_MAX_BYTES, MSG_MAX_HANDLES};
use sumi_rt::{
    Error, channel_create, channel_write, handle_close, handle_duplicate, quota_create, quota_used,
    rights, vmo_create_charged,
};
pub(super) fn exercise() -> Result<(), Error> {
    let quota = quota_create(1)?;
    let vmo = vmo_create_charged(quota, 4096)?;
    if vmo_create_charged(quota, 1) != Err(Error::NoMemory) {
        return Err(Error::Invalid);
    }
    let mut copies = Vec::with_capacity(HANDLE_TABLE_MAX);
    loop {
        match handle_duplicate(vmo, rights::READ) {
            Ok(h) => copies.push(h),
            Err(Error::NoMemory) => break,
            Err(e) => return Err(e),
        }
    }
    if copies.len() < HANDLE_TABLE_MAX - 64 {
        return Err(Error::Invalid);
    }
    for h in copies {
        handle_close(h)?;
    }
    // Reach queue capacity separately from the creator's byte cap.
    let (a, b) = channel_create()?;
    for _ in 0..CHANNEL_QUEUE_MAX {
        channel_write(a, b"x", &[])?;
    }
    if channel_write(a, b"x", &[]) != Err(Error::ShouldWait) {
        return Err(Error::Invalid);
    }
    handle_close(a)?;
    handle_close(b)?;
    let (a, b) = channel_create()?;
    let payload = vec![0; MSG_MAX_BYTES];
    let mut sent = 0;
    for _ in 0..CHANNEL_QUEUE_MAX {
        let mut moved = Vec::new();
        for _ in 0..MSG_MAX_HANDLES {
            moved.push(handle_duplicate(vmo, rights::READ | rights::TRANSFER)?);
        }
        match channel_write(a, &payload, &moved) {
            Ok(()) => sent += 1,
            Err(Error::NoMemory) => {
                for h in moved {
                    handle_close(h)?;
                }
                break;
            }
            Err(e) => return Err(e),
        }
    }
    if sent == 0 || sent == CHANNEL_QUEUE_MAX {
        return Err(Error::Invalid);
    }
    handle_close(vmo)?;
    handle_close(a)?;
    handle_close(b)?;
    if quota_used(quota)? != 0 {
        return Err(Error::Invalid);
    }
    let fresh = vmo_create_charged(quota, 4096)?;
    handle_close(fresh)?;
    handle_close(quota)
}
