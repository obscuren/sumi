//! Fenced setup for a pinned, unselected 2D resource. A failed operation
//! deliberately leaves any uncertain pin owned by the DMA object. Only
//! reset/quarantine can retire it. A fenced allocation refusal is distinct
//! from a failed operation and permits rollback without losing the device.
use super::{ATTACH, CREATE_2D, DETACH, OUT_OF_MEMORY, UNREF};

pub struct Resource<T> {
    pub id: u32,
    pub vmo: T,
}

pub trait Device {
    type Error;
    type Vmo;

    /// Return a validated, matching fenced response.
    fn submit(&mut self, op: u32, body: &[u32]) -> Result<[u32; 12], Self::Error>;
    fn unpin(&mut self, vmo: Self::Vmo) -> Result<(), Self::Error>;

    /// Ok(None) means an explicit allocation refusal with no remaining pin.
    fn attach(
        &mut self,
        image: Resource<Self::Vmo>,
        format: u32,
        [width, height]: [u32; 2],
        entries: &[u32],
    ) -> Result<Option<Resource<Self::Vmo>>, Self::Error> {
        let id = image.id;
        if self.submit(CREATE_2D, &[id, format, width, height])?[0] == OUT_OF_MEMORY {
            self.unpin(image.vmo)?;
            return Ok(None);
        }
        if self.submit(ATTACH, entries)?[0] == OUT_OF_MEMORY {
            self.submit(UNREF, &[id, 0])?;
            self.unpin(image.vmo)?;
            return Ok(None);
        }
        Ok(Some(image))
    }

    /// Requires a deselected image and no outstanding readers.
    fn release(&mut self, image: Resource<Self::Vmo>) -> Result<(), Self::Error> {
        self.submit(DETACH, &[image.id, 0])?;
        self.submit(UNREF, &[image.id, 0])?;
        self.unpin(image.vmo)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    const VMO: u32 = 47;
    const ID: u32 = 3;
    const ENTRIES: [u32; 6] = [ID, 1, 0x1000, 0x10, 4096, 0];

    #[derive(Default)]
    struct Fake {
        refused: Option<u32>,
        lost: Option<u32>,
        issued: Vec<u32>,
        unpinned: bool,
    }

    impl Device for Fake {
        type Error = ();
        type Vmo = u32;

        fn submit(&mut self, op: u32, body: &[u32]) -> Result<[u32; 12], ()> {
            assert!(!self.unpinned);
            self.issued.push(op);
            match op {
                CREATE_2D => assert_eq!(body, &[ID, 2, 32, 32]),
                ATTACH => assert_eq!(body, ENTRIES),
                DETACH | UNREF => assert_eq!(body, &[ID, 0]),
                _ => panic!(),
            }
            if self.lost == Some(op) {
                return Err(());
            }
            let mut response = [0; 12];
            response[0] = if self.refused == Some(op) {
                OUT_OF_MEMORY
            } else {
                0x1100
            };
            Ok(response)
        }

        fn unpin(&mut self, vmo: u32) -> Result<(), ()> {
            assert_eq!(vmo, VMO);
            assert!(!self.unpinned);
            self.unpinned = true;
            Ok(())
        }
    }

    fn lifecycle(device: &mut Fake) -> Result<bool, ()> {
        let image = Resource { id: ID, vmo: VMO };
        let Some(image) = device.attach(image, 2, [32, 32], &ENTRIES)? else {
            return Ok(false);
        };
        assert!(!device.unpinned);
        device.release(image)?;
        Ok(true)
    }

    #[test]
    fn lost_device_at_each_step_leaves_the_pin_for_quarantine() {
        for (refused, expected) in [
            (None, &[CREATE_2D, ATTACH, DETACH, UNREF][..]),
            (Some(CREATE_2D), &[CREATE_2D][..]),
            (Some(ATTACH), &[CREATE_2D, ATTACH, UNREF][..]),
        ] {
            let mut d = Fake {
                refused,
                ..Fake::default()
            };
            assert_eq!(lifecycle(&mut d), Ok(refused.is_none()));
            assert_eq!(d.issued, expected);
            assert!(d.unpinned);
            for (i, &op) in expected.iter().enumerate() {
                let mut d = Fake {
                    lost: Some(op),
                    refused,
                    ..Fake::default()
                };
                assert_eq!(lifecycle(&mut d), Err(()));
                assert_eq!(d.issued, &expected[..=i]);
                assert!(!d.unpinned);
            }
        }
    }
}
