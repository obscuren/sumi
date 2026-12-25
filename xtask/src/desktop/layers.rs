//! Device-driven interaction with two isolated process jobs.
use super::*;

pub(super) fn steps<'a>(steps: &mut Vec<qemu::Step<'a>>, shots: &'a [String; 4]) {
    let desk = |text| Expect {
        tag: "windowd",
        text,
    };
    let app = |text| Expect {
        tag: "windowtest",
        text,
    };
    steps.extend([
        Pause(240),
        Monitor("sendkey f5"),
        desk("client frame 1 pid"),
        Monitor("sendkey m"),
        desk("size=360x220 serial="),
        Monitor(&shots[0]),
        Monitor("sendkey d"),
        desk("application admission full"),
        // Another program opened a window, so a key counts after a pause (D7e).
        Pause(login::REST),
        Monitor("sendkey a"),
        desk("client frame 2 pid"),
        Monitor(&shots[1]),
        // Pointer still over the exposed title of the first window.
        Monitor("mouse_button 1"),
        desk("shown 96,80 488x332 at 340,92 buttons=1"),
        Monitor("mouse_button 0"),
        desk("shown 96,80 488x332 at 340,92 buttons=0"),
        Monitor("sendkey a"),
        desk("size=480x300 serial="),
        Monitor(&shots[2]),
        Monitor("sendkey f4"),
        app("success=true frames=0 kernel_bytes=0"),
        Pause(login::REST),
        Monitor("sendkey a"),
        desk("size=360x220 serial="),
        Monitor(&shots[3]),
        Monitor("sendkey f4"),
        app("success=true frames=0 kernel_bytes=0"),
        // Exact overlap. A non-reading peer covers the first app. Recovery
        // must deliver a fresh redraw before further keyboard input.
        Pause(250),
        Monitor("sendkey d"),
        desk("client frame 1 pid"),
        Monitor("sendkey t"),
        app("wedged reader mapped"),
        // Drag the cascaded second title onto the first. Leave the pointer
        // at (340,92) for the next operation.
        Monitor("mouse_move 0 32"),
        Monitor("mouse_button 1"),
        Monitor("mouse_move -32 -32"),
        Monitor("mouse_button 0"),
        desk("covered=true"),
        Monitor("mouse_move 32 0"),
        // Disabling the optional trace must preserve the timeout report.
        Monitor("sendkey u"),
        desk("client frame timings disabled"),
        Monitor("sendkey f7"),
        desk("client pressure reset owed"),
        Within(6),
        desk("client reader timed out"),
        desk("covered=false"),
        desk("client frame 2 pid"),
        app("success=false frames=0 kernel_bytes=0"),
        Pause(login::REST),
        Monitor("sendkey a"),
        desk("client frame 3 pid"),
        Monitor("sendkey z"),
        desk("client frame 1 pid"),
        // Drag the cascaded second title onto the first. Leave the pointer
        // at (340,92) for the next operation.
        Monitor("mouse_move 0 32"),
        Monitor("mouse_button 1"),
        Monitor("mouse_move -32 -32"),
        Monitor("mouse_button 0"),
        desk("covered=true"),
        Monitor("mouse_move 32 0"),
        Monitor("mouse_move 118 104"),
        Monitor("mouse_move 118 104"),
        Monitor("mouse_move 6 110"),
        desk("at 582,410 buttons=0"),
        Monitor("mouse_button 1"),
        Monitor("mouse_move 64 48"),
        desk("accepted resize before read"),
        app("killed before first read"),
        desk("covered=false"),
        Monitor("mouse_button 0"),
        desk("client frame 4 pid"),
        Pause(login::REST),
        Monitor("sendkey a"),
        desk("client frame 5 pid"),
        // From the released resize at (646,458) back to the title.
        Monitor("mouse_move -102 -122"),
        Monitor("mouse_move -102 -122"),
        Monitor("mouse_move -102 -122"),
        Monitor("sendkey f4"),
        app("success=true frames=0 kernel_bytes=0"),
    ]);
}
pub(super) fn check(paths: &[PathBuf; 4], size: image::Resolution) -> Result<(), String> {
    // Samples in the overlap, transparent strip, opaque strip and back
    // application's key patch. Constants are in RGB order. The independent
    // oracle does not call the guest blender or coordinate code.
    for (i, p) in paths.iter().enumerate() {
        let bytes = fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
        let (w, h, pixels) = qemu::ppm(&bytes)?;
        if (w, h) != (size.0 as usize, size.1 as usize) {
            return Err("layer capture dimensions".into());
        }
        let sample = |x: usize, y: usize, rgb: [u8; 3]| -> Result<(), String> {
            let off = (w * y + x) * 3;
            let got = &pixels[off..off + 3];
            if got != rgb {
                return Err(format!("layer {i} ({x},{y}) expected {rgb:?}, got {got:?}"));
            }
            Ok(())
        };
        sample(
            372,
            230,
            [[115, 94, 97], [199, 78, 57], [198, 92, 66], [87, 119, 132]][i],
        )?;
        sample(
            310,
            230,
            if i == 3 {
                [143, 142, 137]
            } else {
                [198, 92, 66]
            },
        )?;
        sample(645, 230, [36, 59, 66])?;
        sample(
            156,
            164,
            [
                [255, 239, 191],
                [255, 239, 191],
                [36, 59, 66],
                [143, 142, 137],
            ][i],
        )?;
    }
    Ok(())
}
