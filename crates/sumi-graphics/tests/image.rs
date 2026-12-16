use sumi_graphics::image::*;

#[test]
fn match_the_device_resource_and_keep_policy_separate() {
    let seat = Image::linear(
        1920,
        1200,
        1920,
        Format::Bgrx,
        CPU_READ | CPU_WRITE | TRANSFER,
    )
    .unwrap();
    let mut device = Image {
        usage: CPU_WRITE | TRANSFER,
        ..seat
    };
    assert_eq!(seat_path(&seat, &device, true), Ok(SeatPath::Direct));
    assert_eq!(
        seat_path(&seat, &device, false),
        Ok(SeatPath::Copy(CopyReason::Policy))
    );
    device.planes[0].pitch = 2048 * 4;
    assert_eq!(
        seat_path(&seat, &device, true),
        Ok(SeatPath::Copy(CopyReason::Layout))
    );
    device.planes[0] = seat.planes[0];
    device.format = Format::Rgbx;
    assert_eq!(
        seat_path(&seat, &device, true),
        Ok(SeatPath::Copy(CopyReason::Layout))
    );
    device.format = seat.format;
    device.usage = CPU_WRITE;
    assert_eq!(
        seat_path(&seat, &device, true),
        Ok(SeatPath::Copy(CopyReason::Usage))
    );
    let writer = Image {
        usage: CPU_WRITE | TRANSFER,
        ..seat
    };
    assert_eq!(seat_path(&writer, &device, true), Err(Error::Unsupported));
    device.height -= 1;
    assert_eq!(seat_path(&seat, &device, false), Err(Error::Unsupported));
}

#[test]
fn a_copy_is_no_escape_from_unsupported_cpu_access() {
    let seat = Image::linear(8, 8, 8, Format::Rgbx, CPU_READ | CPU_WRITE | TRANSFER).unwrap();
    for bad in [
        Image {
            coherency: Coherency::Explicit,
            ..seat
        },
        Image {
            coherency: Coherency::Inaccessible,
            ..seat
        },
        Image {
            format: Format::PremultipliedBgra,
            ..seat
        },
        Image {
            modifier: 17,
            ..seat
        },
        Image {
            usage: CPU_READ,
            ..seat
        },
    ] {
        assert_eq!(seat_path(&bad, &seat, true), Err(Error::Unsupported));
        assert_eq!(seat_path(&seat, &bad, false), Err(Error::Unsupported));
    }
}

#[test]
fn producer_and_display_requirements_must_fit_the_allocator() {
    let render = Support {
        format: Format::Rgbx,
        modifier: 0,
        pitch_alignment: 8,
        coherency: Coherency::Explicit,
        contiguous: false,
        usage: RENDER | SAMPLED,
    };
    let display = Support {
        usage: SCANOUT,
        pitch_alignment: 64,
        contiguous: true,
        ..render
    };
    let allocator = Support {
        usage: USAGES,
        pitch_alignment: 256,
        ..display
    };
    for usage in [CPU_READ, CPU_WRITE, SCANOUT, TRANSFER, SAMPLED, RENDER] {
        let one = Support { usage, ..render };
        assert_eq!(one.allocate_linear(1, 1, allocator).unwrap().usage, usage);
        let missing = Support {
            usage: USAGES & !usage,
            ..allocator
        };
        assert_eq!(one.allocate_linear(1, 1, missing), Err(Error::Unsupported));
    }
    let request = render.shared(display).unwrap();
    let image = request.allocate_linear(641, 480, allocator).unwrap();
    assert_eq!(image.planes[0].pitch, 11 * 256);
    assert_eq!(image.usage, RENDER | SAMPLED | SCANOUT);
    assert_eq!(image.coherency, Coherency::Explicit);
    for unsupported in [
        Support {
            contiguous: false,
            ..allocator
        },
        Support {
            usage: USAGES & !SAMPLED,
            ..allocator
        },
        Support {
            coherency: Coherency::Coherent,
            ..allocator
        },
        Support {
            modifier: 2,
            ..allocator
        },
    ] {
        assert_eq!(
            request.allocate_linear(641, 480, unsupported),
            Err(Error::Unsupported)
        );
    }
    assert_eq!(
        request.allocate_linear(u32::MAX / 4, 1, allocator),
        Err(Error::Overflow)
    );
    assert_eq!(
        request.allocate_linear(0, 1, allocator),
        Err(Error::Invalid)
    );
    for usage in [0, USAGES + 1] {
        assert_eq!(
            render.shared(Support { usage, ..display }),
            Err(Error::Invalid)
        );
    }
}
