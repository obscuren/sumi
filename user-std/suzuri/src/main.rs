#![cfg_attr(target_os = "sumi", feature(sumi_ext))]
#[cfg(target_os = "sumi")]
#[global_allocator]
static HEAP: consoled::heap::Counting = consoled::heap::Counting;

#[cfg(target_os = "sumi")]
mod client;
#[cfg(target_os = "sumi")]
fn main() -> std::process::ExitCode {
    use std::process::ExitCode;
    match std::thread::Builder::new()
        .name("Suzuri".into())
        .stack_size(1 << 20)
        .spawn(client::run)
        .map(|w| w.join())
    {
        Ok(Ok(Ok(()))) => ExitCode::SUCCESS,
        Ok(Ok(Err(e))) => {
            eprintln!("Suzuri: {e:?}");
            ExitCode::FAILURE
        }
        _ => ExitCode::FAILURE,
    }
}
#[cfg(not(target_os = "sumi"))]
fn main() {
    eprintln!("Suzuri requires a Sumi desktop session.")
}
