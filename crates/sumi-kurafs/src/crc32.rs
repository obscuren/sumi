//! CRC-32 (IEEE 802.3, reflected, polynomial 0xEDB88320), the checksum GPT uses.

const TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0u32;
    let mut rest: &mut [u32] = &mut table;
    while let [slot, tail @ ..] = rest {
        let mut c = i;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        *slot = c;
        i += 1;
        rest = tail;
    }
    table
};

/// The CRC-32 of `data`.
pub fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        // The index is at most 255, so `get` always answers; 0 is never used.
        let t = TABLE.get(((c ^ u32::from(b)) & 0xFF) as usize);
        c = t.copied().unwrap_or(0) ^ (c >> 8);
    }
    !c
}
