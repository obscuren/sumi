//! Exclusive setup. A resource owns its VMO handle while the DMA object
//! independently holds the pin. Dropping the handle never unpins. After
//! uncertain publication the only way out is device reset and quarantine.
use super::*;
use sumi_virtio::gpu::{
    Attachment,
    resource::{self, Device},
};

pub const POINTER: u32 = 2;
pub const SEAT: [u32; SLOTS] = [3, 4];
// Prepare a replacement before touching the current private resource.
const FRAME: u32 = 1;
const ALTERNATE: u32 = 5;

pub struct Vmo(pub Handle);

impl Drop for Vmo {
    fn drop(&mut self) {
        let _ = handle_close(self.0);
    }
}

pub type Resource = resource::Resource<Vmo>;

pub struct Seat {
    pub state: Pool,
    pub mode: Mode,
    images: [Resource; SLOTS],
}

pub enum Failure {
    Refused(Status),
    Lost(Error),
}

impl From<Error> for Failure {
    fn from(err: Error) -> Self {
        Self::Lost(err)
    }
}

/// A resource includes stride padding. Only the logical rectangle may be
/// transferred to the visible scanout.
pub fn backing(mode: Mode) -> Result<sumi_graphics::image::Image, Error> {
    use sumi_graphics::image::{CPU_WRITE, Format, Image, TRANSFER};
    use sumi_proto::scanout::{BGRX, RGBX};
    let format = match mode.format {
        BGRX => Format::Bgrx,
        RGBX => Format::Rgbx,
        _ => return Err(Error::Invalid),
    };
    Image::linear(
        mode.width,
        mode.height,
        mode.stride,
        format,
        CPU_WRITE | TRANSFER,
    )
    .map_err(|_| Error::Invalid)
}

impl Device for Driver<'_> {
    type Error = Error;
    type Vmo = Vmo;

    fn submit(&mut self, op: u32, body: &[u32]) -> Result<[u32; 12], Error> {
        let reply = self.io.submit(op, body)?;
        #[cfg(feature = "desktop-tests")]
        self.io.injection.setup(self.log, op, body, reply[0]);
        Ok(reply)
    }

    fn unpin(&mut self, vmo: Vmo) -> Result<(), Error> {
        self.io.dma.unpin(vmo.0)?;
        self.metrics.unpins += 1;
        Ok(())
    }
}

impl Driver<'_> {
    pub fn test_mode(&self, m: Mode) -> Result<u64, Failure> {
        // QEMU virtio_gpu_check_scanout_bounds rejects smaller crops.
        if m.width < 16 || m.height < 16 {
            return Err(Failure::Refused(UNSUPPORTED));
        }
        let size = backing(m)
            .and_then(|b| b.linear_bytes().map_err(|_| Error::Invalid))
            .map_err(|_| Failure::Refused(BAD_MESSAGE))?;
        Attachment::new(size, self.io.control_size()).map_err(|_| Failure::Refused(UNSUPPORTED))?;
        Ok(size)
    }

    fn create(
        &mut self,
        id: u32,
        vmo: Vmo,
        size: u64,
        dimensions: [u32; 2],
        format: u32,
    ) -> Result<Resource, Failure> {
        let layout = Attachment::new(size, self.io.control_size())
            .map_err(|_| Failure::Refused(UNSUPPORTED))?;
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(layout.words())
            .map_err(|_| Failure::Refused(UNSUPPORTED))?;
        entries.resize(layout.words(), 0);
        // dma_pin rejects a duplicate of an already pinned object, even
        // through a different handle. Never unpin on a rejected pin.
        let pages = self.io.dma.pin(vmo.0, size).map_err(|err| {
            Failure::Refused(if err == Error::NoMemory {
                UNSUPPORTED
            } else {
                BAD_MESSAGE
            })
        })?;
        self.metrics.pins += 1;
        #[cfg(feature = "desktop-tests")]
        self.io.injection.resource(self.log, id, Fault::Pin);
        if layout.encode(id, &pages, &mut entries).is_err() {
            self.unpin(vmo)?;
            return Err(Failure::Refused(BAD_MESSAGE));
        }
        self.attach(Resource { id, vmo }, format, dimensions, &entries)?
            .ok_or(Failure::Refused(UNSUPPORTED))
    }

    pub fn import(
        &mut self,
        generation: u64,
        mode: Mode,
        vmos: [Vmo; SLOTS],
    ) -> Result<(), Failure> {
        if self.seat.is_some() {
            return Err(Failure::Refused(BUSY));
        }
        let current = self.mode.as_ref().ok_or(Failure::Refused(BAD_MESSAGE))?.0;
        if generation <= self.last_generation
            || mode.width != current.width
            || mode.height != current.height
            || mode.format != current.format
            || mode.stride != mode.width
        {
            return Err(Failure::Refused(BAD_MESSAGE));
        }
        let state = Pool::new(generation, mode.width, mode.height)
            .map_err(|_| Failure::Refused(BAD_MESSAGE))?;
        let size = self.test_mode(mode)?;
        let dims = [mode.stride, mode.height];
        // Spend the generation even if preparation needs to roll back.
        self.last_generation = generation;
        let [a, b] = vmos;
        let first = self.create(SEAT[0], a, size, dims, mode.format)?;
        let second = match self.create(SEAT[1], b, size, dims, mode.format) {
            Ok(image) => image,
            Err(e @ Failure::Refused(_)) => {
                self.release(first)?;
                return Err(e);
            }
            Err(e) => return Err(e),
        };
        self.seat = Some(Seat {
            mode,
            state,
            images: [first, second],
        });
        self.metrics.imports += 1;
        let _ = debug_format(
            self.log,
            format_args!(
                "pool imported generation={generation} slots={SLOTS} bytes={} imports={} pins={} live={}",
                size * SLOTS as u64,
                self.metrics.imports,
                self.metrics.pins,
                self.metrics.live(),
            ),
        );
        Ok(())
    }

    /// The caller has either completed a barrier or disabled the head.
    pub fn retire(&mut self) -> Result<(), Error> {
        if let Some(seat) = self.seat.take() {
            for image in seat.images.into_iter().rev() {
                #[cfg(feature = "desktop-tests")]
                let id = image.id;
                self.release(image)?;
                #[cfg(feature = "desktop-tests")]
                self.io.injection.resource(self.log, id, Fault::Unpin);
            }
            let _ = debug_format(
                self.log,
                format_args!(
                    "pool retired generation={} pins={} live={} direct={} switches={}",
                    seat.state.generation(),
                    self.metrics.pins,
                    self.metrics.live(),
                    self.metrics.direct,
                    self.metrics.switches,
                ),
            );
        }
        Ok(())
    }

    pub fn set_mode(&mut self, m: Mode, vmo: Vmo) -> Result<(), Failure> {
        if self.seat.is_some() {
            return Err(Failure::Refused(BUSY));
        }
        let size = self.test_mode(m)?;
        let id = if self.mode.as_ref().is_some_and(|(_, r)| r.id == FRAME) {
            ALTERNATE
        } else {
            FRAME
        };
        let resource = self.create(id, vmo, size, [m.stride, m.height], m.format)?;
        // A bad request, pin shortage or explicit allocation refusal leaves
        // the prior scanout intact. Do not select uninitialized host pixels.
        self.disable()?;
        self.mode = Some((m, resource));
        let _ = debug_format(
            self.log,
            format_args!(
                "resource {}x{} stride {} bound",
                m.width, m.height, m.stride
            ),
        );
        Ok(())
    }

    pub fn upload(&mut self, vmo: Vmo, x: u32, y: u32, hx: u32, hy: u32) -> Result<(), Failure> {
        self.clear_cursor()?;
        let resource = self.create(POINTER, vmo, 64 * 64 * 4, [64, 64], 1)?;
        self.io
            .submit(TRANSFER, &[0, 0, 64, 64, 0, 0, POINTER, 0])?;
        self.io
            .submit(UPDATE_CURSOR, &[0, x, y, 0, POINTER, hx, hy, 0])?;
        self.cursor = Some((resource, hx, hy));
        Ok(())
    }

    pub fn clear_cursor(&mut self) -> Result<(), Error> {
        if let Some((resource, _, _)) = self.cursor.take() {
            self.io.submit(UPDATE_CURSOR, &[0; 8])?;
            self.release(resource)?;
        }
        Ok(())
    }

    pub fn disable(&mut self) -> Result<(), Error> {
        if self.mode.is_some() {
            // Also covers a selection already issued when a peer vanished.
            self.io.submit(SET_SCANOUT, &[0; 6])?;
        }
        self.selected = None;
        self.clear_cursor()?;
        self.retire()?;
        if let Some((_, resource)) = self.mode.take() {
            self.release(resource)?;
        }
        self.queried = false;
        Ok(())
    }
}
