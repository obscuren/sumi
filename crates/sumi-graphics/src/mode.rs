//! One output per connection. The adapter supplies the supported modes
//! and retains real resources in T, including any pins until safe teardown.
use crate::{image::packed_bytes, present::Error};
use core::num::NonZeroU32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    pub refresh_millihz: Option<NonZeroU32>,
}

impl Mode {
    // At least the minimum visible row must be representable. Individual
    // resources can have different, independently checked byte pitches.
    fn valid(self) -> bool {
        packed_bytes(self.width, self.height, self.width).is_ok()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Configuration {
    pub output: u32,
    pub connection: u64,
    pub generation: u64,
    pub mode: Mode,
}

#[derive(PartialEq)]
enum Phase {
    Active,
    Draining,
    Activating,
    Repainting,
    Detached,
}

pub struct Output<T> {
    live: (Configuration, T),
    pending: Option<(Configuration, T)>,
    last: u64,
    phase: Phase,
}

impl<T> Output<T> {
    pub fn new(config: Configuration, pool: T) -> Result<Self, Error> {
        if config.connection == 0 || config.generation == 0 || !config.mode.valid() {
            return Err(Error::Invalid);
        }
        Ok(Self {
            live: (config, pool),
            pending: None,
            last: config.generation,
            phase: Phase::Active,
        })
    }

    pub fn active(&self) -> Option<(Configuration, &T)> {
        let (config, pool) = match self.phase {
            Phase::Detached => return None,
            Phase::Repainting => self.pending.as_ref()?,
            _ => &self.live,
        };
        Some((*config, pool))
    }

    pub fn accepting(&self) -> bool {
        self.phase == Phase::Active
    }

    /// Validate without allocating, reserving a generation or freezing.
    pub fn test(
        &self,
        current: Configuration,
        mode: Mode,
        supported: &[Mode],
    ) -> Result<(), Error> {
        if self.phase == Phase::Detached {
            return Err(Error::Lost);
        }
        if !self.accepting() {
            return Err(Error::Busy);
        }
        if current != self.live.0 || !mode.valid() || !supported.contains(&mode) {
            return Err(Error::Invalid);
        }
        Ok(())
    }

    /// A failed import can leave late events. Spend its ID even on error.
    pub fn prepare(
        &mut self,
        current: Configuration,
        mode: Mode,
        supported: &[Mode],
        allocate: impl FnOnce(Configuration) -> Result<T, Error>,
    ) -> Result<Configuration, Error> {
        self.test(current, mode, supported)?;
        self.last = self.last.checked_add(1).ok_or(Error::Exhausted)?;
        let next = Configuration {
            mode,
            generation: self.last,
            ..current
        };
        self.pending = Some((next, allocate(next)?));
        self.phase = Phase::Draining;
        Ok(next)
    }

    fn check(&self, next: Configuration, expected: &[Phase]) -> Result<(), Error> {
        if self.phase == Phase::Detached {
            return Err(Error::Lost);
        }
        if !expected.contains(&self.phase) || self.pending.as_ref().map(|p| p.0) != Some(next) {
            return Err(Error::Invalid);
        }
        Ok(())
    }

    /// Hand the adapter the candidate pool for activation only after old
    /// operations drained or were safely cancelled.
    pub fn drained(&mut self, next: Configuration) -> Result<&T, Error> {
        self.check(next, &[Phase::Draining])?;
        self.phase = Phase::Activating;
        Ok(&self.pending.as_ref().ok_or(Error::Invalid)?.1)
    }

    /// Device activation acknowledgement. Permit a full repaint only.
    pub fn commit(&mut self, next: Configuration) -> Result<(), Error> {
        self.check(next, &[Phase::Activating])?;
        self.phase = Phase::Repainting;
        Ok(())
    }

    /// Publish for ordinary presents and return the old pool for retirement.
    pub fn repainted(&mut self, next: Configuration) -> Result<T, Error> {
        self.check(next, &[Phase::Repainting])?;
        let pending = self.pending.take().ok_or(Error::Invalid)?;
        self.phase = Phase::Active;
        Ok(core::mem::replace(&mut self.live, pending).1)
    }

    /// Cancel preparation or acknowledge a failed activation after the
    /// original mode is known safe. Uncertain device state requires loss.
    pub fn rollback(&mut self, next: Configuration) -> Result<T, Error> {
        self.check(next, &[Phase::Draining, Phase::Activating])?;
        let pending = self.pending.take().ok_or(Error::Invalid)?;
        self.phase = Phase::Active;
        Ok(pending.1)
    }

    /// Stop admissions immediately. Keep both pools quarantined in this
    /// object until the adapter confirms reset or device retirement.
    pub fn unplug(&mut self, output: u32, connection: u64) -> Result<(), Error> {
        if (output, connection) != (self.live.0.output, self.live.0.connection) {
            return Err(Error::Invalid);
        }
        if self.phase == Phase::Detached {
            return Err(Error::Lost);
        }
        self.phase = Phase::Detached;
        Ok(())
    }
}
