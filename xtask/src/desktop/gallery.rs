use super::*;
pub(super) fn steps<'a>(
    s: &mut Vec<qemu::Step<'a>>,
    shots: &'a [String; 3],
    png: &'a [String; 3],
    controls: &'a str,
) {
    for (i, key, msg) in [
        (0, "sendkey w", "gallery presented scale=1 revision=1"),
        (1, "sendkey c", "gallery presented scale=1 revision=2"),
        (2, "sendkey 2", "gallery presented scale=2 revision=3"),
    ] {
        s.extend([
            Monitor(key),
            Expect {
                tag: "windowtest",
                text: msg,
            },
            Pause(180),
            Monitor(&shots[i]),
            Monitor(&png[i]),
        ]);
    }
    s.extend([
        Monitor("sendkey 1"),
        Expect {
            tag: "windowtest",
            text: "gallery presented scale=1 revision=4",
        },
        Monitor("sendkey w"),
        Expect {
            tag: "windowtest",
            text: "gallery presented scale=1 revision=5",
        },
        Monitor("sendkey down"),
        Expect {
            tag: "windowtest",
            text: "gallery presented scale=1 revision=6",
        },
        Monitor("sendkey tab"),
        Expect {
            tag: "windowtest",
            text: "gallery presented scale=1 revision=7",
        },
        Pause(180),
        Monitor(controls),
        Monitor("sendkey f4"),
        Expect {
            tag: "windowtest",
            text: "success=true frames=0 kernel_bytes=0",
        },
        Pause(200),
    ]);
}
pub(super) fn check(paths: &[PathBuf; 3], size: image::Resolution) -> Result<(), String> {
    for (i, path) in paths.iter().enumerate() {
        let bytes = fs::read(path).map_err(|e| e.to_string())?;
        let (w, h, pixels) = qemu::ppm(&bytes)?;
        if (w, h) != (size.0 as usize, size.1 as usize) {
            return Err("wrong gallery output size".into());
        }
        let at = |x: usize, y: usize| {
            let a = 3 * (100 + x + w * (108 + y));
            &pixels[a..a + 3]
        };
        let seal = if i == 0 { [184, 67, 46] } else { [119, 51, 34] };
        if at(26, 26) != seal
            || at(3, 3) != [201, 200, 195]
            || i < 2 && at(420, 110) != [237, 230, 212]
            || i == 2 && at(420, 110) != [216, 215, 210]
        {
            return Err(format!(
                "gallery mismatch {} {:?} {:?} {:?}",
                path.display(),
                at(26, 26),
                at(3, 3),
                at(420, 110)
            ));
        }
    }
    Ok(())
}
