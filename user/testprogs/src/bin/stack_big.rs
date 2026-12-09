//! A program whose file asks for a 300 MiB main stack (`build.rs` links it with
//! `-z stack-size=314572800`, which the linker writes as the size of the `PT_GNU_STACK`
//! program header), for the kernel test `stack_big_refused` (invariant M10): the most a stack
//! may be is 256 MiB, so it never starts, and the kernel logs `stack_big: asks for a 300 MiB
//! stack; the most is 256 MiB`. If it ever ran it would exit with 1.
#![no_std]
#![no_main]

// Links the runtime (`_start`, the panic handler).
use sumi_rt as _;

#[unsafe(no_mangle)]
fn main() -> i64 {
    1
}
