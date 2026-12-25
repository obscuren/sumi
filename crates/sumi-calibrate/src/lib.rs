//! Which rate of the processor's time stamp counter (TSC) to believe.
//!
//! The kernel's clock counts TSC ticks, and on x86 how many of them make a second has to be
//! measured against another counter, once, when the system starts. Something the kernel does not
//! notice can hold the processor up meanwhile: a hypervisor that gives the core to somebody else,
//! or the firmware. A clock measured in such a moment would be wrong until the machine is switched
//! off.
//!
//! So no single reading counts. Each reading of the other counter is a [`Sample`], with the TSC
//! right before and right after it. Two samples give a [`Rate`], which is a range: the true rate
//! lies in it, wherever the processor was held up. A hold-up between two samples does no harm at
//! all, and one within a sample makes the range wide. [`measure`] takes up to [`ROUNDS`] ranges and
//! is content when [`AGREE`] narrow ones have a rate in common; that also catches a TSC that
//! jumps. Everything ends after a bounded number of readings, whatever the counter does.
//!
//! Two counters use this: the PIT, for the TSC, and then the timer of the local APIC, for the tick.
#![no_std]

#[cfg(test)]
mod tests;

/// The most rounds that [`measure`] takes.
pub const ROUNDS: usize = 8;

/// The rounds that must have a rate in common.
pub const AGREE: usize = 3;

/// How many samples begin a round. The tightest counts, so that a hold-up in one does no harm.
const FIRST: usize = 4;

/// The most samples of a round after that. With the PIT, whose samples take about 4 us each, a round
/// is over long before. The timer of a local APIC answers much faster: there this ends the round, on
/// a fast processor after less than a millisecond.
const SAMPLES: usize = 1 << 14;

/// A counter that shows the same for so many samples stands still.
const STILL: usize = 1000;

/// A range is narrow if it is no wider than this part of its rate: half a percent.
const NARROW: u64 = 200;

/// The bits of a [`Rate`] after the point.
const FRACTION: u32 = 20;

/// What the clock assumes if nothing can be measured and nobody says anything. Processors have a TSC
/// between about 1 and 5 GHz.
pub const GUESS_HZ: u64 = 2_000_000_000;

/// The rates in Hz that a TSC can have, with room to spare. A rate that nothing vouches for must be
/// one of them.
const LIKELY: core::ops::RangeInclusive<u64> = 100_000_000..=20_000_000_000;

/// The least rate in Hz that the kernel can count with: it divides a second into 250 ticks.
const LEAST_HZ: u64 = 1_000;

/// A counter with a steady rate, to hold the TSC against.
pub trait Counter {
    /// Whether it can tell that it has run out. If not, it could begin again while the processor is
    /// held up, and all rounds could agree on a wrong rate. Asked once, before the first round.
    fn tells_its_end(&mut self) -> bool {
        true
    }

    /// Starts it afresh, at 0.
    fn restart(&mut self);

    /// Reads it, or `None` if it has run out since the start, so that its count says nothing.
    fn sample(&mut self) -> Option<Sample>;

    /// Whether a round may end after so many ticks of the TSC and of this counter.
    fn enough(&self, tsc: u64, count: u64) -> bool;
}

/// One reading of a counter: its ticks since the start, and the TSC right before and right after.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub before: u64,
    pub after: u64,
    pub count: u64,
}

/// Ticks of the TSC for each tick of a counter, with [`FRACTION`] bits after the point: the true
/// rate is between the two.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rate {
    low: u64,
    high: u64,
}

/// What [`measure`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Measured {
    /// Enough rounds agree.
    Agreed(Rate),
    /// They do not. This is the rate that most of them allow.
    Unsure(Rate),
    /// The counter is missing, stands still, cannot tell its end or always ran out.
    Nothing,
}

/// Where the clock's rate comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Basis {
    /// The bootloader, and a measurement confirms it.
    Bootloader,
    /// The bootloader. No rounds agree on it, but none of what was measured speaks against it.
    BootloaderAlone,
    /// A measurement whose rounds agree.
    Measured,
    /// The same, although the bootloader said something else.
    Overruled { told: u64 },
    /// A measurement whose rounds do not agree. If the bootloader said something, they do not allow
    /// it.
    Unsure { told: Option<u64> },
    /// Nothing: [`GUESS_HZ`].
    Guess,
}

impl Rate {
    /// `tsc` ticks for `count` ticks, or `None` if that says nothing or is far out of reach.
    fn between_ticks(tsc: u64, count: u64) -> Option<u64> {
        tsc.checked_mul(1 << FRACTION)?.checked_div(count)
    }

    /// What two samples say. A sample is a whole number of ticks, so the count between them can be
    /// one more or one less.
    fn between(first: &Sample, last: &Sample) -> Option<Rate> {
        let count = last.count.checked_sub(first.count)?;
        // A TSC that goes back gives no range at all.
        first.after.checked_sub(first.before)?;
        last.after.checked_sub(last.before)?;
        let shortest = last.before.checked_sub(first.after)?;
        let longest = last.after.checked_sub(first.before)?;
        Some(Rate {
            low: Rate::between_ticks(shortest, count + 1)?,
            high: Rate::between_ticks(longest, count.checked_sub(1)?)?,
        })
    }

    fn width(&self) -> u64 {
        self.high.saturating_sub(self.low)
    }

    fn is_narrow(&self) -> bool {
        self.low > 0 && self.width() <= self.low / NARROW
    }

    /// The middle of the range, never 0.
    fn middle(&self) -> u64 {
        (self.low + self.width() / 2).max(1)
    }

    /// The rate of the TSC in Hz, if the counter runs at `counter_hz`.
    pub fn tsc_hz(&self, counter_hz: u64) -> u64 {
        saturating((u128::from(self.middle()) * u128::from(counter_hz)) >> FRACTION)
    }

    /// Whether the TSC can run at `hz`, if the counter runs at `counter_hz`.
    fn allows(&self, hz: u64, counter_hz: u64) -> bool {
        Rate::between_ticks(hz, counter_hz).is_some_and(|r| self.low <= r && r <= self.high)
    }

    /// The ticks of the counter in `tsc` ticks of the TSC.
    pub fn counter_ticks(&self, tsc: u64) -> u64 {
        saturating((u128::from(tsc) << FRACTION) / u128::from(self.middle()))
    }
}

fn saturating(value: u128) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

/// The rate that the most of `rounds` allow, and how many do. If two are allowed by as many, the
/// narrower one counts, then the lower: the order of the rounds makes no difference.
fn overlap<'a>(rounds: impl Iterator<Item = &'a Rate> + Clone) -> Option<(usize, Rate)> {
    // The most ranges have a point in common where one of them begins.
    rounds
        .clone()
        .map(|begin| {
            let low = begin.low;
            let holding = rounds.clone().filter(|r| r.low <= low && low <= r.high);
            let high = holding.clone().map(|r| r.high).min().unwrap_or(low);
            (holding.count(), Rate { low, high })
        })
        .max_by_key(|(votes, r)| (*votes, core::cmp::Reverse((r.width(), r.low))))
}

/// The rate that enough of `rounds` have in common. Only the narrow ones count: a wide one agrees
/// with everything, also with one that is wrong.
fn agreed(rounds: &[Rate]) -> Option<Rate> {
    overlap(rounds.iter().filter(|r| r.is_narrow()))
        .filter(|(votes, _)| *votes >= AGREE)
        .map(|(_, rate)| rate)
}

/// One round: the tightest range that its samples give. It ends once it is long enough and the range
/// narrow, or when the counter runs out; what was read before that still counts.
fn round(counter: &mut impl Counter) -> Option<Rate> {
    counter.restart();
    let mut first = counter.sample()?;
    for _ in 1..FIRST {
        let next = counter.sample()?;
        if next.after.wrapping_sub(next.before) < first.after.wrapping_sub(first.before) {
            first = next;
        }
    }
    let mut best: Option<Rate> = None;
    let (mut last, mut same) = (first.count, 0);
    for _ in 0..SAMPLES {
        let Some(sample) = counter.sample() else {
            break;
        };
        same = if sample.count == last { same + 1 } else { 0 };
        last = sample.count;
        if same == STILL {
            break;
        }
        let Some(rate) = Rate::between(&first, &sample) else {
            continue;
        };
        let best = best.get_or_insert(rate);
        if rate.width() < best.width() {
            *best = rate;
        }
        let tsc = sample.before.saturating_sub(first.after);
        if best.is_narrow() && counter.enough(tsc, sample.count.saturating_sub(first.count)) {
            break;
        }
    }
    best
}

/// Holds the TSC against `counter`, in at most [`ROUNDS`] rounds.
pub fn measure(counter: &mut impl Counter) -> Measured {
    if !counter.tells_its_end() {
        return Measured::Nothing;
    }
    let mut rounds = [Rate { low: 0, high: 0 }; ROUNDS];
    let mut taken = 0;
    for _ in 0..ROUNDS {
        let Some(rate) = round(counter) else {
            continue;
        };
        rounds[taken] = rate;
        taken += 1;
        if let Some(rate) = agreed(&rounds[..taken]) {
            return Measured::Agreed(rate);
        }
    }
    match overlap(rounds[..taken].iter()) {
        Some((_, rate)) => Measured::Unsure(rate),
        None => Measured::Nothing,
    }
}

/// The rate of the TSC in Hz, from what the bootloader said (if anything) and what was measured
/// against a counter of `counter_hz`. Rounds that agree are believed. Without them the bootloader is,
/// unless what was measured speaks against it.
pub fn choose(told: Option<u64>, measured: Measured, counter_hz: u64) -> (u64, Basis) {
    let told = told.filter(|&hz| hz > 0);
    let likely = told.filter(|hz| LIKELY.contains(hz));
    match measured {
        Measured::Agreed(rate) if rate.tsc_hz(counter_hz) >= LEAST_HZ => {
            let hz = rate.tsc_hz(counter_hz);
            match told {
                // Within half a percent it is the better one: it may come from the processor itself.
                Some(told) if told.abs_diff(hz) <= hz / 200 => (told, Basis::Bootloader),
                Some(told) => (hz, Basis::Overruled { told }),
                None => (hz, Basis::Measured),
            }
        }
        Measured::Unsure(rate)
            if LIKELY.contains(&rate.tsc_hz(counter_hz))
                && !likely.is_some_and(|told| rate.allows(told, counter_hz)) =>
        {
            (rate.tsc_hz(counter_hz), Basis::Unsure { told })
        }
        _ => match likely {
            Some(told) => (told, Basis::BootloaderAlone),
            None => (GUESS_HZ, Basis::Guess),
        },
    }
}
