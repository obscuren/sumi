//! Deterministic mixed workload for the disposable desktop. One shared
//! source supplies every case. The steady-state loop never creates a VMO.
use sumi_font::{CELL_H, CELL_W, glyph};

pub const SAMPLES: usize = 1_000;
pub const SOURCE: (u32, u32) = (800, 600);

/// One synthetic input can submit a cursor, a frame, or both. Its
/// completion time is the later backend timestamp, in either reply order.
#[derive(Default)]
pub struct Pending {
    frame: Option<u64>,
    pointer: Option<u64>,
    ready: u64,
    backend: Option<u64>,
}

pub enum Command {
    Frame(u64),
    Pointer(u64),
}

impl Pending {
    pub fn sent(&mut self, command: Command) {
        match command {
            Command::Frame(id) => self.frame = Some(id),
            Command::Pointer(id) => self.pointer = Some(id),
        }
    }

    pub fn done(
        &mut self,
        command: Command,
        ready: u64,
        backend: Option<u64>,
    ) -> Option<(u64, Option<u64>)> {
        match command {
            Command::Frame(id) if self.frame == Some(id) => self.frame = None,
            Command::Pointer(id) if self.pointer == Some(id) => self.pointer = None,
            _ => return None,
        }
        self.ready = self.ready.max(ready);
        self.backend = self.backend.max(backend);
        if self.frame.is_some() || self.pointer.is_some() {
            return None;
        }
        let finished = std::mem::take(self);
        Some((finished.ready, finished.backend))
    }
}

#[derive(Default)]
pub struct Update {
    pub size: (u32, u32),
    pub offset: u64,
    pub video: bool,
    pub full: bool,
}

pub fn update(frame: usize) -> Update {
    let i = frame % 100;
    let size = match i {
        0..=29 => (0, 0),
        30..=59 => (93, 61),
        60..=69 => (480, 300),
        70..=73 => SOURCE,
        74..=83 => (800, CELL_H as u32),
        84..=93 => (800, 180),
        94..=98 => (480, 300),
        _ => (0, 0),
    };
    let row = match i {
        74..=83 => (i - 74) * CELL_H,
        84..=93 => (i - 84) * 5,
        _ => 0,
    };
    Update {
        size,
        offset: row as u64 * 800 * 4,
        video: (94..=98).contains(&i),
        full: i == 99,
    }
}

/// Prepare fixed-width lines once. Text updates pick a different line
/// and scrolls shift by five scanlines within the same charged source.
pub fn text_row(y: usize, pixels: &mut [u8]) {
    for (x, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let c = b'A' + ((x / CELL_W + y / CELL_H) % 26) as u8;
        let ink = glyph(c as char)[(y % CELL_H) * CELL_W + (x % CELL_W)];
        let v = 255 - ink;
        pixel.copy_from_slice(&[v, v, v, 0]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn update_uses_the_last_real_completion_and_isolates_both_namespaces() {
        use Command::{Frame, Pointer};
        let mut p = Pending::default();
        p.sent(Pointer(1));
        assert_eq!(p.done(Frame(1), 2, Some(4)), None);
        assert_eq!(p.done(Pointer(1), 3, Some(8)), Some((3, Some(8))));
        for pointer_first in [true, false] {
            p.sent(Frame(2));
            p.sent(Pointer(2));
            let first = || if pointer_first { Pointer(2) } else { Frame(2) };
            let last = if pointer_first { Frame(2) } else { Pointer(2) };
            assert_eq!(p.done(Pointer(1), 22, Some(34)), None);
            assert_eq!(p.done(first(), 4, Some(9)), None);
            assert_eq!(p.done(first(), 55, Some(66)), None);
            assert_eq!(p.done(last, 5, Some(6)), Some((5, Some(9))));
        }
        p.sent(Frame(3));
        assert_eq!(p.done(Frame(3), 7, None), Some((7, None)));
    }

    #[test]
    fn every_mixed_update_fits_the_single_warm_source() {
        let mut bytes = 0;
        let mut full = 0;
        for i in 0..SAMPLES {
            let u = update(i);
            let n = u64::from(u.size.0 * u.size.1) * 4;
            assert!(u.offset + n <= u64::from(SOURCE.0 * SOURCE.1) * 4);
            bytes += n;
            full += usize::from(u.full);
        }
        assert!(bytes > 0);
        assert_eq!(full, 10);
        let mut rows = vec![0; CELL_H * 800 * 4];
        for (i, row) in rows.as_chunks_mut::<{ 800 * 4 }>().0.iter_mut().enumerate() {
            text_row(i, row);
        }
        assert!(rows.as_chunks::<4>().0.iter().any(|p| p[0] < 128));
        assert!(rows.as_chunks::<4>().0.iter().any(|p| p[0] == 255));
    }
}
