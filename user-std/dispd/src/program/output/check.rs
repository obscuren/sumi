//! Disposable desktop-test image only. No command receiver or interactive
//! surface is added to the real display service.
use super::*;
use std::{thread::sleep, time::Duration};
use sumi_proto::scanout::CAP_CURSOR;

fn fill(fb: &mut [u32], m: Mode, r: Rect, pixel: u32) {
    let stride = m.stride as usize;
    for y in r.y..r.y + r.h {
        let at = y as usize * stride + r.x as usize;
        fb[at..at + r.w as usize].fill(pixel);
    }
}
fn shot(log: Handle, message: &str) {
    let _ = debug_write(log, message);
    sleep(Duration::from_millis(1200));
}
pub(super) fn run(
    log: Handle,
    view: Handle,
    info: &FramebufferInfo,
    fb: &mut [u32],
    output: &mut Output,
) -> Result<(), Error> {
    let mode = Mode {
        width: info.width,
        height: info.height,
        stride: info.stride,
        format: if info.red_shift == 16 { BGRX } else { RGBX },
    };
    let backend = match output {
        Output::Linear { .. } => None,
        Output::Virtio {
            channel: Some(ch),
            pixels,
            ..
        } => Some((*ch, *pixels)),
        _ => return Err(Error::Invalid),
    };
    let show = |r| {
        if let Some((ch, _)) = backend {
            present(ch, r)
        } else {
            Ok(())
        }
    };
    let colour = |r: u32, g: u32, b: u32| {
        (r << info.red_shift) | (g << info.green_shift) | (b << info.blue_shift)
    };
    let base = colour(17, 34, 51);
    let patch = Rect {
        x: mode.width - 93,
        y: mode.height - 61,
        w: 93,
        h: 61,
    };
    fb.fill(base);
    show(mode.full())?;
    // Deliberately change a pixel outside the advertised damage. It must
    // remain the original colour in the device resource.
    if backend.is_some() {
        fb[0] = colour(255, 255, 255)
    }
    fill(fb, mode, patch, colour(229, 53, 71));
    show(patch)?;
    shot(log, "scanout patch ready");
    fb[0] = base;
    if let Some((ch, pixels)) = backend {
        let small = Mode {
            width: 640,
            height: 480,
            stride: 640,
            format: BGRX,
        };
        let second = vmo_create(small.bytes().map_err(|_| Error::Invalid)?)?;
        let Output::Virtio { link, .. } = output else {
            return Err(Error::Invalid);
        };
        let caps = link.configure(ch, small, second)?.ok_or(Error::Invalid)?;
        close(&[second]);
        present(ch, small.full())?;
        shot(log, "scanout 640x480 ready");
        if caps & CAP_CURSOR == 0 {
            return Err(Error::Invalid);
        }
        let cursor = vmo_create(16384)?;
        let mut pixels_bgra = vec![0u8; 16384];
        for i in 0..64 {
            pixels_bgra[i * 260..i * 260 + 4].fill(255);
        }
        sumi_rt::vmo_write(cursor, 0, &pixels_bgra)?;
        exchange_owned(
            link,
            ch,
            Command::Cursor {
                x: 8,
                y: 10,
                hot_x: 0,
                hot_y: 0,
            },
            cursor,
        )?
        .ok_or(Error::Invalid)?;
        close(&[cursor]);
        send(
            ch,
            Command::Move {
                x: 431,
                y: 203,
                visible: true,
            },
        )?;
        send(
            ch,
            Command::Move {
                x: 0,
                y: 0,
                visible: false,
            },
        )?;
        send(ch, Command::Disable)?;
        link.configure(ch, mode, pixels)?.ok_or(Error::Invalid)?;
        present(ch, mode.full())?;
        shot(log, "scanout cursor and restore ready");
    }
    for (name, rect, count) in [("frame", mode.full(), 120), ("patch", patch, 1024)] {
        let _ = debug_format(log, format_args!("scanout bench {name} begin"));
        let start = clock_get();
        for n in 0..count {
            fill(
                fb,
                mode,
                rect,
                if n % 2 == 0 {
                    base
                } else {
                    colour(85, 170, 255)
                },
            );
            std::hint::black_box(&*fb);
            show(rect)?;
        }
        let us = clock_get().saturating_sub(start) / 1000;
        let _ = debug_format(
            log,
            format_args!("scanout bench {name} end count={count} us={us}"),
        );
    }
    if let Some((ch, _)) = backend {
        // Leave the channel alive but remove its resource. The next valid
        // damage request must be rejected, causing the normal fallback path.
        // The desktop test independently kills and restarts the driver.
        send(ch, Command::Disable)?;
        fb.fill(base);
        fill(fb, mode, patch, colour(229, 53, 71));
        output.full();
        output.finish_frame(log, view, fb);
        if !matches!(output, Output::Virtio { channel: None, .. }) {
            return Err(Error::Invalid);
        }
        shot(log, "scanout fallback ready");
        output.flush(log, view, fb);
        if !matches!(
            output,
            Output::Virtio {
                channel: Some(_),
                ..
            }
        ) {
            return Err(Error::Invalid);
        }
        shot(log, "scanout recovered");
    }
    let _ = debug_write(log, "scanout check passed");
    Ok(())
}
