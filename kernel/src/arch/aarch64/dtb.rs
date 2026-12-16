//! Checked, allocation-free reader for QEMU virt's top-level devices. Only
//! direct children of the 64-bit root use untranslated physical addresses.
#[derive(Debug, PartialEq, Eq)]
pub struct Platform {
    pub uart: u64,
    /// EDK2 can retain PL031 for runtime services and mark it disabled.
    pub rtc: Option<u64>,
    pub seed_offset: Option<(usize, usize)>,
    pub its: Option<u64>,
    pub gic: u64,
    pub redistributors: u64,
    pub ecam: u64,
    pub timer: u32,
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        bytes.get(at..)?.get(..4)?.try_into().ok()?,
    ))
}
fn number(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(
        bytes.get(at..)?.get(..8)?.try_into().ok()?,
    ))
}
fn string(bytes: &[u8]) -> Option<&[u8]> {
    bytes.get(..bytes.iter().position(|&b| b == 0)?)
}
fn take<'a>(input: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (a, b) = input.split_at_checked(n)?;
    *input = b;
    Some(a)
}
fn once<T>(field: &mut Option<T>, value: T) -> Option<()> {
    field.replace(value).is_none().then_some(())
}

#[derive(Default)]
struct Node<'a> {
    compatible: Option<&'a [u8]>,
    reg: Option<&'a [u8]>,
    method: Option<&'a [u8]>,
    interrupts: Option<&'a [u8]>,
    status: Option<&'a [u8]>,
    phandle: Option<u32>,
    parent: Option<u32>,
    coherent: bool,
    msi_controller: bool,
    msi_map: Option<&'a [u8]>,
    ranges: Option<&'a [u8]>,
}

impl Node<'_> {
    fn is(&self, name: &[u8]) -> bool {
        self.compatible
            .is_some_and(|s| s.ends_with(&[0]) && s.split(|&b| b == 0).any(|p| p == name))
    }
    fn address(&self, index: usize, min: u64) -> Option<u64> {
        let reg = self.reg?;
        let base = number(reg, index * 16)?;
        let len = number(reg, index * 16 + 8)?;
        base.checked_add(len)?;
        (len >= min && base & 4095 == 0).then_some(base)
    }
}

/// Reject unsupported bus geometry, ambiguous resources and malformed lengths.
/// Includes bounds on structure depth and every strings-table reference.
pub fn discover(blob: &[u8]) -> Option<Platform> {
    if word(blob, 0)? != 0xd00dfeed || word(blob, 20)? < 17 || word(blob, 24)? > 17 {
        return None;
    }
    let blob = blob.get(..word(blob, 4)? as usize)?;
    let section = |at, len| {
        blob.get(word(blob, at)? as usize..)?
            .get(..word(blob, len)? as usize)
    };
    let mut structure = section(8, 36)?;
    let strings = section(12, 32)?;
    let (mut depth, mut root) = (0usize, false);
    let (mut ac, mut sc, mut irq_parent) = (None, None, None);
    let (mut uart, mut rtc, mut gic, mut pci, mut timer, mut psci) =
        (None, None, None, None, None, None);
    let mut seed_offset = None;
    let mut chosen = false;
    let mut node = Node::default();
    let mut child = Node::default();
    let (mut its, mut msi_map) = (None, None);
    loop {
        match word(take(&mut structure, 4)?, 0)? {
            1 => {
                let name = string(structure)?;
                take(&mut structure, (name.len() + 1).next_multiple_of(4))?;
                if depth == 0 {
                    if root || !name.is_empty() {
                        return None;
                    }
                    root = true;
                }
                depth += 1;
                if depth > 64 {
                    return None;
                }
                if depth == 3 {
                    child = Node::default();
                }
                if depth == 2 {
                    chosen = name == b"chosen";
                    node = Node::default();
                }
            }
            2 => {
                if depth == 3
                    && node.is(b"arm,gic-v3")
                    && child.is(b"arm,gic-v3-its")
                    && child.msi_controller
                    && matches!(child.status, None | Some(b"okay\0") | Some(b"ok\0"))
                {
                    once(&mut its, (child.address(0, 0x20000)?, child.phandle?))?;
                }
                if depth == 2 && matches!(node.status, None | Some(b"okay\0") | Some(b"ok\0")) {
                    if node.is(b"arm,pl011") {
                        once(&mut uart, node.address(0, 0x1000)?)?;
                    }
                    if node.is(b"arm,pl031") {
                        once(&mut rtc, node.address(0, 0x1000)?)?;
                    }
                    if node.is(b"arm,gic-v3") {
                        once(
                            &mut gic,
                            (
                                node.address(0, 65536)?,
                                node.address(1, 0x20000)?,
                                node.phandle?,
                            ),
                        )?;
                    }
                    if node.is(b"pci-host-ecam-generic") {
                        // The low PCI BARs are only usable with an identity window.
                        let (ranges, tail) = node.ranges?.as_chunks::<28>();
                        if !node.coherent
                            || !tail.is_empty()
                            || !ranges.iter().any(|r| {
                                word(r, 0) == Some(0x02000000)
                                    && number(r, 4) == Some(0x10000000)
                                    && number(r, 12) == Some(0x10000000)
                                    && number(r, 20).is_some_and(|n| n >= 0x2ee00000)
                            })
                        {
                            return None;
                        }
                        msi_map = node.msi_map;
                        once(&mut pci, node.address(0, 0x1000000)?)?;
                    }
                    if node.is(b"arm,armv8-timer") {
                        let desc = node.interrupts?.get(24..36)?;
                        let ppi = word(desc, 4)?;
                        if word(desc, 0)? != 1 || ppi >= 16 || word(desc, 8)? & 15 != 4 {
                            return None;
                        }
                        once(&mut timer, (ppi + 16, node.parent))?;
                    }
                    if node.is(b"arm,psci-0.2") {
                        once(&mut psci, node.method? == b"hvc\0")?;
                    }
                }
                depth = depth.checked_sub(1)?;
            }
            3 if depth > 0 => {
                let size = word(take(&mut structure, 4)?, 0)? as usize;
                let key = string(strings.get(word(take(&mut structure, 4)?, 0)? as usize..)?)?;
                let value = take(&mut structure, size.checked_next_multiple_of(4)?)?.get(..size)?;
                match (depth, key) {
                    (1, b"#address-cells") => once(&mut ac, word(value, 0)?)?,
                    (1, b"#size-cells") => once(&mut sc, word(value, 0)?)?,
                    (1, b"interrupt-parent") => once(&mut irq_parent, word(value, 0)?)?,
                    (2, b"rng-seed")
                        if chosen && value.len() >= 32 && value[..32].iter().any(|&b| b != 0) =>
                    {
                        once(
                            &mut seed_offset,
                            (
                                value.as_ptr() as usize - blob.as_ptr() as usize,
                                value.len(),
                            ),
                        )?
                    }
                    (2, b"msi-map") => once(&mut node.msi_map, value)?,
                    (3, b"compatible") => once(&mut child.compatible, value)?,
                    (3, b"status") => once(&mut child.status, value)?,
                    (3, b"reg") => once(&mut child.reg, value)?,
                    (3, b"phandle") => once(&mut child.phandle, word(value, 0)?)?,
                    (3, b"msi-controller") => child.msi_controller = true,
                    (2, b"compatible") => once(&mut node.compatible, value)?,
                    (2, b"status") => once(&mut node.status, value)?,
                    (2, b"reg") => once(&mut node.reg, value)?,
                    (2, b"method") => once(&mut node.method, value)?,
                    (2, b"interrupts") => once(&mut node.interrupts, value)?,
                    (2, b"interrupt-parent") => once(&mut node.parent, word(value, 0)?)?,
                    (2, b"phandle") => once(&mut node.phandle, word(value, 0)?)?,
                    (2, b"ranges") => once(&mut node.ranges, value)?,
                    (2, b"dma-coherent") => node.coherent = true,
                    _ => {}
                }
            }
            4 => {}
            9 if depth == 0 && root => break,
            _ => return None,
        }
    }
    let (gic, redistributors, phandle) = gic?;
    let (timer, parent) = timer?;
    if ac? != 2 || sc? != 2 || !psci? || parent.or(irq_parent)? != phandle {
        return None;
    }
    // Only the virt profile's identity requester-ID mapping is supported.
    let its = its.zip(msi_map).and_then(|((base, handle), map)| {
        (map.len() == 16
            && word(map, 0)? == 0
            && word(map, 4)? == handle
            && word(map, 8)? == 0
            && word(map, 12)? == 65536
            && base == 0x0808_0000)
            .then_some(base)
    });
    Some(Platform {
        seed_offset,
        its,
        uart: uart?,
        rtc,
        gic,
        redistributors,
        ecam: pci?,
        timer,
    })
}
