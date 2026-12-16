//! Fixed-size, generation-scoped timeline. Completion of a point can be
//! observed out of order. A dependent operation waiting on the prefix must
//! wait for every older point, even when a later interrupt arrives first.
use crate::present::Error;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Point {
    pub generation: u64,
    pub value: u64,
}

pub struct Timeline {
    generation: u64,
    issued: u64,
    prefix: u64,
    done: u64,
}

impl Timeline {
    pub fn new(generation: u64) -> Result<Self, Error> {
        if generation == 0 {
            return Err(Error::Invalid);
        }
        Ok(Self {
            generation,
            issued: 0,
            prefix: 0,
            done: 0,
        })
    }

    pub fn issue(&mut self) -> Result<Point, Error> {
        if self.issued - self.prefix == u64::BITS as u64 {
            return Err(Error::Busy);
        }
        self.issued = self.issued.checked_add(1).ok_or(Error::Exhausted)?;
        Ok(Point {
            generation: self.generation,
            value: self.issued,
        })
    }

    pub fn reached(&self, point: Point) -> Result<bool, Error> {
        if point.generation != self.generation || point.value == 0 || point.value > self.issued {
            return Err(Error::Invalid);
        }
        Ok(point.value <= self.prefix)
    }

    pub fn complete(&mut self, point: Point) -> Result<(), Error> {
        if self.reached(point)? {
            return Err(Error::Invalid);
        }
        let bit = 1u64 << (point.value - self.prefix - 1);
        if self.done & bit != 0 {
            return Err(Error::Invalid);
        }
        self.done |= bit;
        while self.done & 1 != 0 {
            self.done >>= 1;
            self.prefix += 1;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_first_interrupt_bounds_the_window() {
        let mut t = Timeline::new(4).unwrap();
        let first = t.issue().unwrap();
        let mut last = first;
        for _ in 1..64 {
            last = t.issue().unwrap();
            t.complete(last).unwrap();
            assert!(!t.reached(last).unwrap());
            assert_eq!(t.complete(last), Err(Error::Invalid));
        }
        assert_eq!(t.issue(), Err(Error::Busy));
        assert_eq!(
            t.complete(Point {
                generation: 3,
                ..first
            }),
            Err(Error::Invalid)
        );
        assert_eq!(
            t.complete(Point { value: 65, ..first }),
            Err(Error::Invalid)
        );
        t.complete(first).unwrap();
        assert!(t.reached(last).unwrap());
        assert_eq!(t.complete(first), Err(Error::Invalid));
        assert_eq!(t.issue().unwrap().value, 65);
        t.issued = u64::MAX;
        t.prefix = u64::MAX;
        assert_eq!(t.issue(), Err(Error::Exhausted));
    }
}
