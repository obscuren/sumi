//! Memory selection for a desktop run. The same selection must drive
//! QEMU, image construction, config auditing and login expectations.
use crate::guest::Guest;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Memory {
    #[default]
    Low,
    EightGiB,
}

static SELECTED: OnceLock<Memory> = OnceLock::new();

pub(crate) fn selected() -> Memory {
    SELECTED.get().copied().unwrap_or_default()
}

pub(crate) fn select(guest: Guest) -> Result<(), String> {
    let choice = std::env::var_os("SUMI_DESKTOP_MEMORY_MIB");
    let memory = Memory::parse(guest, choice.as_deref())?;
    SELECTED
        .set(memory)
        .map_err(|_| "desktop memory already selected".to_string())
}

impl Memory {
    fn parse(_guest: Guest, choice: Option<&std::ffi::OsStr>) -> Result<Self, String> {
        match choice {
            None => Ok(Self::EightGiB),
            Some(v) if v == "512" => Ok(Self::Low),
            Some(v) if v == "8192" => Ok(Self::EightGiB),
            Some(v) => Err(format!(
                "invalid SUMI_DESKTOP_MEMORY_MIB {v:?}, expected 512 or 8192"
            )),
        }
    }

    pub(crate) fn minimum_frames(self) -> u64 {
        match self {
            Self::Low => 91_008,
            Self::EightGiB => 7 * 1024 * 256,
        }
    }

    pub(crate) fn qemu(self) -> &'static str {
        match self {
            Self::Low => "512M",
            Self::EightGiB => "8G",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_request_matches_machine_size() {
        let size =
            |guest, value: &str| Memory::parse(guest, Some(value.as_ref())).map(Memory::qemu);
        for guest in [Guest::X86, Guest::Arm] {
            assert_eq!(size(guest, "512").unwrap(), "512M");
            assert!(size(guest, "").is_err());
            assert!(size(guest, "8193").is_err());
        }
        assert_eq!(size(Guest::X86, "8192").unwrap(), "8G");
        assert_eq!(size(Guest::Arm, "8192").unwrap(), "8G");
        for guest in [Guest::X86, Guest::Arm] {
            assert_eq!(Memory::parse(guest, None).unwrap(), Memory::EightGiB);
        }
        assert_eq!(selected(), Memory::Low);
    }
}
