//! How fast the guest's clock runs, held against this computer's. A guest measures its clock once
//! as it starts (docs/invariants.md, X12). If that goes wrong, every wait in it takes too long or
//! too short, and the log looks as if the guest stood still.

use std::time::{Duration, Instant};

use crate::qemu::split_line;

/// Less than this between the first line and the last says nothing: a line can come late.
const ENOUGH: Duration = Duration::from_secs(5);

/// How far from this computer's a guest's clock may run without a warning. Its own measurement is
/// good to half a percent; the rest is for lines that come late from a busy computer.
const FAR: f64 = 0.1;

/// What the lines of a boot say about its clock.
#[derive(Default)]
pub struct Pace {
    /// The rate, in the words of the kernel.
    rate: Option<String>,
    /// The first and the last line with a time: the guest's seconds, and when the line came.
    first: Option<(f64, Instant)>,
    last: Option<(f64, Instant)>,
}

impl Pace {
    /// Takes a line (ANSI codes stripped) that came at `at`.
    pub fn hear(&mut self, line: &str, at: Instant) {
        if let Some(hz) = line.strip_prefix("Sumi aarch64 EL1 counter=") {
            *self = Pace {
                rate: hz
                    .parse()
                    .ok()
                    .map(|hz: u64| format!("counter {} MHz", hz / 1_000_000)),
                ..Pace::default()
            };
            return;
        }
        let Some((tag, message)) = split_line(line) else {
            return;
        };
        let Some(seconds) = line.split_whitespace().next().and_then(|s| s.parse().ok()) else {
            return;
        };
        // The machine started again.
        if self.last.is_some_and(|(last, _)| seconds + 1.0 < last) {
            *self = Pace::default();
        }
        if tag == "time" && message.starts_with("TSC ") {
            let end = message.find(')').map_or(message.len(), |at| at + 1);
            self.rate = Some(message[..end].to_owned());
        }
        // Before the clock has its rate every line says 0.
        if seconds > 0.0 {
            self.first.get_or_insert((seconds, at));
            self.last = Some((seconds, at));
        }
    }

    /// The seconds that passed in the guest and here between its first line and its last.
    fn passed(&self) -> Option<(f64, f64)> {
        let ((from, first), (to, last)) = (self.first?, self.last?);
        let here = last.saturating_duration_since(first);
        (here >= ENOUGH).then_some((to - from, here.as_secs_f64()))
    }

    /// The rate that the guest measured and how fast its clock ran, as far as the lines say it.
    pub fn told(&self) -> Option<String> {
        let ran = self.passed().map(|(guest, here)| {
            let ratio = guest / here;
            format!("ran {ratio:.2} s for each second here ({guest:.1} s in {here:.1} s)")
        });
        let told: Vec<String> = self.rate.iter().cloned().chain(ran).collect();
        (!told.is_empty()).then(|| format!("the guest's clock: {}", told.join(", ")))
    }

    /// Why the times of this boot are not to be trusted, if its clock ran far too slow or too fast.
    pub fn warning(&self) -> Option<String> {
        let (guest, here) = self.passed()?;
        ((guest / here - 1.0).abs() > FAR)
            .then(|| self.told())
            .flatten()
            .map(|told| format!("{told}: its waits and limits are wrong by as much"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pace after lines that came so many milliseconds after the first.
    fn heard(lines: &[(u64, &str)]) -> Pace {
        let start = Instant::now();
        let mut pace = Pace::default();
        for (ms, line) in lines {
            pace.hear(line, start + Duration::from_millis(*ms));
        }
        pace
    }

    const TSC: &str = "  0.010  time     TSC 8631 MHz (PIT calibration)                      ok";

    /// The boot of 25 December 2026 that seemed to stand still.
    #[test]
    fn a_slow_clock_is_told_and_warned_of() {
        let pace = heard(&[
            (0, "  0.000  boot     Limine 11"),
            (900, TSC),
            (950, "PANIC is no line with a time"),
            (57_270, "  6.563  windowte worker complete"),
        ]);
        let told = "the guest's clock: TSC 8631 MHz (PIT calibration), \
                    ran 0.12 s for each second here (6.6 s in 56.4 s)";
        assert_eq!(pace.told().unwrap(), told);
        let warning = pace.warning().unwrap();
        assert!(warning.starts_with(told), "{warning}");
        // Too fast is as bad.
        let pace = heard(&[
            (0, "  1.000  init     up"),
            (10_000, " 21.000  init     up"),
        ]);
        assert!(pace.warning().unwrap().contains("ran 2.00 s for each"));
    }

    #[test]
    fn a_good_clock_gives_no_warning() {
        for (end, far) in [(10.95, false), (9.05, false), (11.2, true), (8.8, true)] {
            let last = format!(" {end:.3}  init     up");
            let pace = heard(&[(0, "  0.001  boot     x"), (10_000, &last)]);
            assert_eq!(pace.warning().is_some(), far, "{end}");
            assert!(pace.told().is_some());
        }
    }

    /// One late line in a short boot would look like a wrong clock.
    #[test]
    fn a_short_boot_tells_the_measured_rate_only() {
        let pace = heard(&[(0, TSC), (4_900, "  0.500  init     up")]);
        assert_eq!(
            pace.told().unwrap(),
            "the guest's clock: TSC 8631 MHz (PIT calibration)"
        );
        assert_eq!(pace.warning(), None);
        assert_eq!(heard(&[(0, "no line of the log")]).told(), None);
    }

    #[test]
    fn a_machine_that_starts_again_is_counted_anew() {
        let pace = heard(&[
            (0, "  0.010  time     TSC 1000 MHz (PIT calibration)   ok"),
            (30_000, " 30.010  init     restart"),
            (
                33_000,
                "  0.020  time     TSC 1002 MHz (bootloader)       ok",
            ),
            (43_000, " 10.020  init     up"),
        ]);
        assert_eq!(
            pace.told().unwrap(),
            "the guest's clock: TSC 1002 MHz (bootloader), \
             ran 1.00 s for each second here (10.0 s in 10.0 s)"
        );
        // Two cores can write their lines in the other order.
        let pace = heard(&[
            (0, "  1.000  init     up"),
            (10_000, " 11.000  init     up"),
            (10_000, " 10.998  nsd      up"),
        ]);
        assert!(pace.told().unwrap().ends_with("(10.0 s in 10.0 s)"));
    }

    #[test]
    fn the_counter_of_an_arm_machine_is_told() {
        let pace = heard(&[
            (0, "Sumi aarch64 EL1 counter=1000000000"),
            (10, "  0.012  fb       1280x800"),
            (10_010, " 10.012  init     up"),
        ]);
        assert_eq!(
            pace.told().unwrap(),
            "the guest's clock: counter 1000 MHz, ran 1.00 s for each second here (10.0 s in 10.0 s)"
        );
    }

    /// Only the kernel's own line says the rate, not a program that writes the same words.
    #[test]
    fn a_program_cannot_tell_the_rate() {
        let pace = heard(&[(0, TSC), (10, "  0.100  init     TSC 5 MHz (a program)")]);
        assert!(pace.told().unwrap().contains("8631"));
    }
}
