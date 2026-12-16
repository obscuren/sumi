/// A set of core indices, displayed as `1 2 3`.
#[derive(Clone, Copy)]
struct CoreSet(u64);

impl fmt::Display for CoreSet {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let mut sep = "";
        for index in (0..MAX_CPUS).filter(|&i| self.0 & (1 << i) != 0) {
            write!(f, "{sep}{index}")?;
            sep = " ";
        }
        Ok(())
    }
}

/// Displays a set of core indices (a mask), as `1 2 3`.
pub fn display_cores(mask: u64) -> impl fmt::Display {
    CoreSet(mask)
}
