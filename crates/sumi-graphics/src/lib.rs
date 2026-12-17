//! Checked graphics contracts shared by producers, displays and drivers.
//! No handles, allocation, scheduler or assumption of CPU-addressable storage.
#![no_std]
#![forbid(unsafe_code)]

pub mod image;
pub mod mode;
pub mod present;
pub mod timeline;
