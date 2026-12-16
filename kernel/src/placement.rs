//! Sumi process layout policy, shared by the kernel ELF loaders.
use crate::random;
use sumi_abi::layout;
use sumi_elf::{ElfError, ElfImage, ElfKind};

pub struct Placement {
    pub base: u64,
    pub stack_size: u64,
    pub stack_top: u64,
    #[cfg_attr(arm_boot_check, allow(dead_code))]
    pub interpreter_base: u64,
}

pub fn validate(image: &ElfImage) -> Result<(), ElfError> {
    let limit = match image.kind {
        ElfKind::Exec => layout::EXEC_END,
        ElfKind::Dyn => layout::IMAGE_SPAN_MAX,
    };
    if span(image) > limit {
        return Err(ElfError::SegmentNotUser);
    }
    // A fixed-address file names its own addresses: none in the first page, so that address 0
    // is mapped in no program and a null pointer faults (a position-independent file lies at
    // its base, far above).
    let low = image.segments.iter().map(|s| s.vaddr).min().unwrap_or(0);
    if matches!(image.kind, ElfKind::Exec) && !image.segments.is_empty() && low < layout::EXEC_START
    {
        return Err(ElfError::SegmentNotUser);
    }
    Ok(())
}

/// Draw only after validating the image and any requested interpreter.
pub fn choose(image: &ElfImage) -> Placement {
    let [r_image, r_stack, r_linker] = random_numbers();
    let base = match image.kind {
        ElfKind::Exec => 0,
        // The highest base plus the largest span ends below the linker's zone
        // (`zones_do_not_overlap`).
        ElfKind::Dyn => layout::random_start(layout::IMAGE_BASE, r_image),
    };
    // The program's own, whatever its linker's file asks for.
    let stack_size = sumi_elf::main_stack_size(image);
    let stack_top = layout::stack_top(r_stack);
    Placement {
        base,
        stack_size,
        stack_top,
        interpreter_base: layout::random_start(layout::INTERP_BASE, r_linker),
    }
}

/// How much address space `image` spans from address 0 (its load base, for a
/// position-independent file) to the end of its last segment.
pub fn span(image: &ElfImage) -> u64 {
    // `parse_headers` guarantees vaddr + memsz <= USER_TOP for every segment, so no sum
    // overflows.
    let end = image.segments.iter().map(|s| s.vaddr + s.memsz).max();
    end.unwrap_or(0)
}

/// Three random numbers from the kernel's generator: one for the image's base, one for the
/// main stack's top, one for the run-time linker's base (drawn for every load, used only
/// for a program that has a linker). The bytes are wiped once read: where a program lies is
/// its secret.
fn random_numbers() -> [u64; 3] {
    let mut bytes = [0u8; 24];
    random::fill(&mut bytes);
    let mut numbers = [0u64; 3];
    for (n, b) in numbers.iter_mut().zip(bytes.as_chunks::<8>().0) {
        *n = u64::from_le_bytes(*b);
    }
    random::wipe(&mut bytes);
    numbers
}
