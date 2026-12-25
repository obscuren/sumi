//! Memory selection for a desktop run. The same selection must drive
//! QEMU, image construction, config auditing and login expectations.
use crate::guest::Guest;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Memory {
    /// 1 GiB, the machine of every boot that selects no size.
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
            Some(v) if v == "1024" => Ok(Self::Low),
            Some(v) if v == "8192" => Ok(Self::EightGiB),
            Some(v) => Err(format!(
                "invalid SUMI_DESKTOP_MEMORY_MIB {v:?}, expected 1024 or 8192"
            )),
        }
    }

    /// The frames the root job has at least, whatever the image: seven eighths
    /// of the machine. The kernel, its heap and the image take the rest.
    pub(crate) fn minimum_frames(self) -> u64 {
        match self {
            Self::Low => 7 * 128 * 256,
            Self::EightGiB => 7 * 1024 * 256,
        }
    }

    pub(crate) fn qemu(self) -> &'static str {
        match self {
            Self::Low => "1G",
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
            assert_eq!(size(guest, "1024").unwrap(), "1G");
            for refused in ["", "512", "1023", "8193"] {
                let error = size(guest, refused).unwrap_err();
                assert!(error.contains("expected 1024 or 8192"), "{error}");
            }
        }
        assert_eq!(size(Guest::X86, "8192").unwrap(), "8G");
        assert_eq!(size(Guest::Arm, "8192").unwrap(), "8G");
        for guest in [Guest::X86, Guest::Arm] {
            assert_eq!(Memory::parse(guest, None).unwrap(), Memory::EightGiB);
        }
        assert_eq!(selected(), Memory::Low);
    }

    /// A command that is not in this list gets 1 GiB, and says nothing of it.
    #[test]
    fn each_check_of_the_desktop_selects_its_memory() {
        let (before, _) = include_str!("main.rs")
            .split_once("desktop_memory::select(guest)?;")
            .unwrap();
        let (_, list) = before.rsplit_once("matches!(").unwrap();
        for name in [
            "applications",
            "editor",
            "elements",
            "kokoro",
            "open",
            "starter",
        ] {
            assert!(list.contains(&format!("\"{name}-check\"")), "{name}");
        }
    }

    /// A floor is of use only if a machine that lacks an eighth of its memory is under it.
    #[test]
    fn the_least_frames_follow_the_machine() {
        for (memory, frames) in [(Memory::Low, 262_144), (Memory::EightGiB, 2_097_152)] {
            assert_eq!(memory.minimum_frames(), frames / 8 * 7);
        }
        // The boots without a desktop have more frames, so their floors are higher.
        let low = Memory::Low.minimum_frames();
        assert!(crate::ROOT_FRAMES_FLOOR > low && crate::DOOM_ROOT_FRAMES_FLOOR > low);
    }
}
