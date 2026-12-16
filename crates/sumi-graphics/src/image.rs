//! Descriptors use byte pitches throughout. A scanout may have a larger
//! pitch than a seat, and an opaque render target need not be CPU mappable.

pub const CPU_READ: u32 = 1;
pub const CPU_WRITE: u32 = 2;
pub const SCANOUT: u32 = 4;
pub const TRANSFER: u32 = 8;
pub const SAMPLED: u32 = 16;
pub const RENDER: u32 = 32;
pub const USAGES: u32 = CPU_READ | CPU_WRITE | SCANOUT | TRANSFER | SAMPLED | RENDER;
pub const MAX_PLANES: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Bgrx,
    Rgbx,
    PremultipliedBgra,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coherency {
    Coherent,
    Explicit,
    Inaccessible,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Plane {
    pub backing: u8,
    pub offset: u64,
    pub pitch: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub format: Format,
    /// Zero is linear. Any other modifier requires a device validator.
    pub modifier: u64,
    pub usage: u32,
    pub coherency: Coherency,
    pub planes: [Plane; MAX_PLANES],
    pub plane_count: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Invalid,
    Overflow,
    Unsupported,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Support {
    pub format: Format,
    pub modifier: u64,
    pub usage: u32,
    pub pitch_alignment: u32,
    pub contiguous: bool,
    pub coherency: Coherency,
}

impl Support {
    /// Select a layout that every participant can use. Contiguity is an
    /// allocation constraint, and must be satisfied by the allocator.
    pub fn shared(self, other: Self) -> Result<Self, Error> {
        if !self.pitch_alignment.is_power_of_two()
            || !other.pitch_alignment.is_power_of_two()
            || self.usage == 0
            || other.usage == 0
            || (self.usage | other.usage) & !USAGES != 0
        {
            return Err(Error::Invalid);
        }
        if self.format != other.format
            || self.modifier != other.modifier
            || self.coherency != other.coherency
        {
            return Err(Error::Unsupported);
        }
        let usage = self.usage | other.usage;
        if self.coherency == Coherency::Inaccessible && usage & (CPU_READ | CPU_WRITE) != 0 {
            return Err(Error::Unsupported);
        }
        Ok(Self {
            usage,
            pitch_alignment: self.pitch_alignment.max(other.pitch_alignment),
            contiguous: self.contiguous || other.contiguous,
            ..self
        })
    }

    /// Validate the combined requirements before spending quota. Here
    /// `allocator.usage` and `allocator.contiguous` describe what can be
    /// supplied. Never add unused access rights just because they exist.
    pub fn allocate_linear(self, width: u32, height: u32, allocator: Self) -> Result<Image, Error> {
        let limits = self.shared(allocator)?;
        if self.modifier != 0
            || self.usage & !allocator.usage != 0
            || (self.contiguous && !allocator.contiguous)
        {
            return Err(Error::Unsupported);
        }
        let pitch = width
            .checked_mul(4)
            .and_then(|row| row.checked_next_multiple_of(limits.pitch_alignment))
            .ok_or(Error::Overflow)?;
        Image::with_pitch(
            width,
            height,
            pitch,
            self.format,
            self.usage,
            self.coherency,
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SeatPath {
    Direct,
    Copy(CopyReason),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CopyReason {
    Policy,
    Layout,
    Usage,
}

/// Compare a desktop allocation with the intended device resource. Only
/// dispd can establish authority, reader lifetime and absence of protected
/// content. Pass false if any of these guarantees is missing. A layout
/// mismatch requires a pitch-aware copy with channel conversion as needed.
pub fn seat_path(seat: &Image, output: &Image, direct_allowed: bool) -> Result<SeatPath, Error> {
    for image in [seat, output] {
        image.linear_bytes()?;
        if image.coherency != Coherency::Coherent
            || image.usage & CPU_WRITE == 0
            || image.format == Format::PremultipliedBgra
        {
            return Err(Error::Unsupported);
        }
    }
    if (seat.width, seat.height) != (output.width, output.height) {
        return Err(Error::Unsupported);
    }
    let reason = if !direct_allowed {
        CopyReason::Policy
    } else if seat.format != output.format
        || seat.planes[0] != output.planes[0]
        || seat.planes[0].offset != 0
    {
        CopyReason::Layout
    } else if seat.usage & output.usage & TRANSFER == 0 {
        CopyReason::Usage
    } else {
        return Ok(SeatPath::Direct);
    };
    if seat.usage & CPU_READ == 0 {
        return Err(Error::Unsupported);
    }
    Ok(SeatPath::Copy(reason))
}

/// Packed 32-bit CPU seats may also have a legacy, non-standard channel
/// order. Their allocation has the same size independent of channel order.
pub fn packed_bytes(width: u32, height: u32, stride_pixels: u32) -> Result<u64, Error> {
    let pitch = stride_pixels.checked_mul(4).ok_or(Error::Overflow)?;
    packed_span(width, height, pitch)
}

fn packed_span(width: u32, height: u32, pitch: u32) -> Result<u64, Error> {
    let row = width.checked_mul(4).ok_or(Error::Overflow)?;
    if width == 0 || height == 0 || pitch < row || !pitch.is_multiple_of(4) {
        return Err(Error::Invalid);
    }
    Ok(u64::from(pitch) * u64::from(height))
}

impl Image {
    pub fn linear(
        width: u32,
        height: u32,
        stride_pixels: u32,
        format: Format,
        usage: u32,
    ) -> Result<Self, Error> {
        let pitch = stride_pixels.checked_mul(4).ok_or(Error::Overflow)?;
        Self::with_pitch(width, height, pitch, format, usage, Coherency::Coherent)
    }

    fn with_pitch(
        width: u32,
        height: u32,
        pitch: u32,
        format: Format,
        usage: u32,
        coherency: Coherency,
    ) -> Result<Self, Error> {
        let mut planes = [Plane::default(); MAX_PLANES];
        planes[0].pitch = pitch;
        let image = Self {
            width,
            height,
            format,
            modifier: 0,
            usage,
            coherency,
            plane_count: 1,
            planes,
        };
        image.linear_bytes()?;
        Ok(image)
    }

    fn basic(&self) -> Result<(), Error> {
        let n = self.plane_count as usize;
        if self.width == 0
            || self.height == 0
            || self.usage == 0
            || self.usage & !USAGES != 0
            || !(1..=MAX_PLANES).contains(&n)
            || self.planes[n..].iter().any(|p| *p != Plane::default())
        {
            return Err(Error::Invalid);
        }
        if self.coherency == Coherency::Inaccessible && self.usage & (CPU_READ | CPU_WRITE) != 0 {
            return Err(Error::Unsupported);
        }
        Ok(())
    }

    /// Full backing extent, including final-row padding and starting offset.
    pub fn linear_bytes(&self) -> Result<u64, Error> {
        self.basic()?;
        if self.modifier != 0 {
            return Err(Error::Unsupported);
        }
        let p = self.planes[0];
        let span = packed_span(self.width, self.height, p.pitch)?;
        if self.plane_count != 1 || p.backing != 0 || !p.offset.is_multiple_of(4) {
            return Err(Error::Invalid);
        }
        p.offset.checked_add(span).ok_or(Error::Overflow)
    }

    /// The caller supplies authoritative lengths. A device-specific
    /// validator must establish each opaque plane's byte span and geometry.
    pub fn check(
        &self,
        lengths: &[u64],
        mut opaque_span: impl FnMut(&Self, usize) -> Result<u64, Error>,
    ) -> Result<(), Error> {
        self.basic()?;
        if lengths.is_empty() || lengths.len() > MAX_PLANES {
            return Err(Error::Invalid);
        }
        if self.modifier == 0 {
            if lengths.len() != 1 || self.linear_bytes()? > lengths[0] {
                return Err(Error::Invalid);
            }
            return Ok(());
        }
        let mut ends = [0; MAX_PLANES];
        let mut referenced = 0;
        for (i, p) in self.planes[..self.plane_count as usize].iter().enumerate() {
            let size = *lengths.get(p.backing as usize).ok_or(Error::Invalid)?;
            referenced |= 1usize << p.backing;
            let span = opaque_span(self, i)?;
            let end = p.offset.checked_add(span).ok_or(Error::Overflow)?;
            if span == 0 || end > size {
                return Err(Error::Invalid);
            }
            for (prev, &prev_end) in self.planes[..i].iter().zip(&ends) {
                if prev.backing == p.backing && prev_end > p.offset && end > prev.offset {
                    return Err(Error::Invalid);
                }
            }
            ends[i] = end;
        }
        if referenced != (1usize << lengths.len()) - 1 {
            return Err(Error::Invalid);
        }
        Ok(())
    }

    pub fn offset(&self, x: u32, y: u32, w: u32, h: u32) -> Result<u64, Error> {
        self.linear_bytes()?;
        if w == 0
            || h == 0
            || x.checked_add(w).is_none_or(|end| end > self.width)
            || y.checked_add(h).is_none_or(|end| end > self.height)
        {
            return Err(Error::Invalid);
        }
        let p = self.planes[0];
        Ok(p.offset + u64::from(y) * u64::from(p.pitch) + u64::from(x) * 4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pitches_and_last_visible_pixel() {
        let mut m = Image::linear(1920, 1200, 2048, Format::Bgrx, CPU_WRITE | TRANSFER).unwrap();
        let len = 2400 * 4096;
        assert_eq!(m.linear_bytes(), Ok(len));
        assert_eq!(m.offset(1919, 1199, 1, 1), Ok((1199 * 2048 + 1919) * 4));
        assert!(m.offset(1920, 1199, 1, 1).is_err());
        assert!(m.offset(u32::MAX, 0, 1, 1).is_err());
        assert!(m.check(&[len - 1], |_, _| unreachable!()).is_err());
        assert!(m.check(&[len], |_, _| unreachable!()).is_ok());
        m.planes[0].offset = u64::MAX - 3;
        assert_eq!(m.linear_bytes(), Err(Error::Overflow));
        assert!(Image::linear(1, 1, u32::MAX, Format::Rgbx, CPU_READ).is_err());
    }
    #[test]
    fn opaque_two_plane_device_requires_a_trusted_validator() {
        let mut m = Image::linear(64, 64, 64, Format::Rgbx, RENDER).unwrap();
        m.coherency = Coherency::Inaccessible;
        m.modifier = 17;
        m.plane_count = 2;
        m.planes[1].offset = 2048;
        assert_eq!(m.linear_bytes(), Err(Error::Unsupported));
        assert_eq!(
            m.check(&[4096], |_, _| Err(Error::Unsupported)),
            Err(Error::Unsupported)
        );
        m.check(&[4096], |_, _| Ok(2048)).unwrap();
        assert_eq!(m.check(&[8192], |_, _| Ok(2049)), Err(Error::Invalid));
        m.planes[1].backing = 1;
        assert!(m.check(&[4096], |_, _| Ok(1)).is_err());
        m.usage |= CPU_WRITE;
        assert!(m.check(&[4096, 4096], |_, _| Ok(1)).is_err());
    }
    #[test]
    fn separate_render_and_display_constraints() {
        let render = Support {
            format: Format::Bgrx,
            modifier: 3,
            usage: RENDER,
            pitch_alignment: 16,
            contiguous: false,
            coherency: Coherency::Explicit,
        };
        let display = Support {
            usage: SCANOUT,
            contiguous: true,
            pitch_alignment: 256,
            ..render
        };
        let shared = render.shared(display).unwrap();
        assert!(shared.contiguous);
        assert_eq!(
            (shared.pitch_alignment, shared.usage),
            (256, SCANOUT | RENDER)
        );
        assert_eq!(
            render.shared(Support {
                modifier: 0,
                ..display
            }),
            Err(Error::Unsupported)
        );
        assert_eq!(
            render.shared(Support {
                coherency: Coherency::Coherent,
                ..display
            }),
            Err(Error::Unsupported)
        );
    }
}
