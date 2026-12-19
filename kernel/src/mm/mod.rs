//! Memory management.

#[cfg(not(arm_boot_check))]
pub mod boot_memory;
#[cfg_attr(arm_boot_check, allow(dead_code))]
pub mod heap;
pub mod kstack;
pub mod pmm;
#[cfg_attr(arm_boot_check, allow(dead_code))]
pub mod vmm;
