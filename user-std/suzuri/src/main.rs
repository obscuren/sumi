#![cfg_attr(target_os = "sumi", feature(sumi_ext))]
#[cfg(target_os = "sumi")]
#[global_allocator]
static HEAP: consoled::heap::Counting = consoled::heap::Counting;

#[cfg(target_os = "sumi")]
mod client;

// Activity belongs to the window. Keep the application instance intact
// for registration with the broker even when the first frame is covered.
#[cfg(any(test, target_os = "sumi"))]
fn window_launch(mut launch: sumi_app::Launch, identity: (u64, u64)) -> sumi_app::Launch {
    (launch.generation, launch.window) = identity;
    launch
}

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

#[test]
fn covered_restore_opens_on_window_activity_without_a_frame_done() {
    use sumi_app::{Activity, Dispatcher, Launch, OBSCURED, OFF_DESK};
    use sumi_proto::app::{Instance, Intent};

    let instance = Instance {
        session: 31,
        serial: 7,
    };
    let launch = window_launch(
        Launch {
            instance: Some(instance),
            generation: instance.session,
            window: 0,
            reason: Intent::Restore,
        },
        (12, 3),
    );
    assert_eq!(launch.instance, Some(instance));
    let mut app = Dispatcher::<()>::new(launch);
    while let Some(event) = app.poll() {
        app.default_action(&event);
    }
    let mut activity = Activity {
        generation: instance.session,
        serial: 1,
        main: 3,
        key: 0,
        child: 0,
        main_visibility: OBSCURED,
        child_visibility: OFF_DESK,
    };
    assert!(!app.activity(&activity));
    activity.generation = 12;
    assert!(app.activity(&activity));
    assert_eq!(app.main_window(), Some(3));
    assert_eq!(app.key_window(), None);
}
