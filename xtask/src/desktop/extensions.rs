//! Public API only. The supervisor grants and revokes an independent job.
use super::*;
const PET: [u8; 3] = [241, 184, 90];
const PAPER: [u8; 3] = [255, 239, 191];

pub(super) fn steps<'a>(
    s: &mut Vec<qemu::Step<'a>>,
    paths: &'a [PathBuf; 3],
    size: image::Resolution,
) {
    // The geometry event describes the new position. The frame containing
    // the overlay can still be queued. Keep the final multi-pixel checks.
    let visible = |index: usize, to, rgb| Screendump {
        capture: &paths[index],
        wait_for: Some(qemu::PixelMatch {
            reference: qemu::PixelSource::Solid(rgb),
            from: (0, 0),
            to,
            alternate: None,
            size: (1, 1),
        }),
    };
    let app = |text| Expect {
        tag: "windowtest",
        text,
    };
    let desk = |text| Expect {
        tag: "windowd",
        text,
    };
    s.extend([
        Pause(250),
        Monitor("sendkey f5"),
        desk("client frame 1 pid"),
        Monitor("sendkey o"),
        app("pet denied pixel read"),
        app("pet presented, denied title identity process action and close"),
        Within(4),
        visible(0, (158, 57), PET),
        Monitor("sendkey meta_l-right"),
        app("pet tracked window edge"),
        Within(4),
        visible(1, (size.0 as usize / 2 + 62, 17), PET),
        Monitor("sendkey v"),
        desk("extension reduced to geometry"),
        Monitor("sendkey meta_l-down"),
        app("pet lost drawing, kept geometry"),
        Monitor("sendkey meta_l-left"),
        app("pet verified unsubscribe across window move"),
        app("success=true frames=0 kernel_bytes=0"),
        Pause(250),
        Monitor("sendkey y"),
        app("tiler ready, denied title identity process overlay and close"),
        Monitor("sendkey meta_l-shift-t"),
        app("tiler API rejected mismatched generation"),
        app("tiler observed accepted rectangle"),
        desk("size=512x320 serial=5"),
        Within(4),
        visible(2, (88, 130), PAPER),
        Monitor("sendkey v"),
        desk("extension reduced to geometry"),
        Monitor("sendkey meta_l-left"),
        app("tiler lost management and shortcut, kept geometry"),
        app("success=true frames=0 kernel_bytes=0"),
        Pause(250),
    ]);
    check_console_return(s);
    s.extend([
        Monitor("sendkey f4"),
        app("success=true frames=0 kernel_bytes=0"),
        Pause(200),
    ]);
}
pub(super) fn check(paths: &[PathBuf; 3], size: image::Resolution) -> Result<(), String> {
    for (i, p) in paths.iter().enumerate() {
        let bytes = fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
        let (w, h, pixels) = qemu::ppm(&bytes)?;
        if (w, h) != (size.0 as usize, size.1 as usize) {
            return Err("extension capture size".into());
        }
        let at = |x: usize, y: usize| &pixels[3 * (x + y * w)..3 * (x + y * w) + 3];
        let desk = [143, 142, 137];
        let good = if i < 2 {
            let (x, y) = if i == 0 { (136, 40) } else { (w / 2 + 40, 0) };
            at(x + 22, y + 17) == PET
                && at(x + 13, y + 20) == [36, 37, 33]
                && (if i == 1 {
                    at(158, 57) == desk
                } else {
                    at(x + 1, y + 1) == desk
                })
        } else {
            at(45, 50) == desk
                && at(44, 84) == [36, 37, 33]
                && at(88, 130) == PAPER
                && at(564, 380) == desk
        };
        if !good {
            return Err(format!("extension capture failed for {}", p.display()));
        }
    }
    Ok(())
}
