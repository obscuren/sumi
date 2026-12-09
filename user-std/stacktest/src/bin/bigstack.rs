//! A program whose file asks for a 300 MiB main stack (`build.rs`): more than the most a stack
//! may be (256 MiB, invariant M10), so it never starts. Starting it is refused with
//! `bigstack: asks for a 300 MiB stack; the most is 256 MiB`, by the kernel (its log line) and
//! by `std::process::Command` (its error), which the fude-start boot checks.

fn main() {
    println!("bigstack ran, which it never should");
}
