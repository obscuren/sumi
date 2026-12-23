//! `~/applications`. Copying an app there installs it, so the folder has to be
//! there: without it, `cp -r Edit.app ~/applications` would turn the app itself
//! into the folder. A new home has it from `kurafsd`. An older one gets it when a
//! desktop session starts.
use sumi_proto::{EXISTS, NOT_FOUND, Status, kind};

/// For all of it. `logind` ends a session that does not lock within 3 seconds,
/// and `appd` restores windows after this and before it can answer.
pub const TIME: u64 = 1_000_000_000;
/// Anybody may look inside, but a home itself is closed to others.
pub const MODE: u16 = 0o755;

/// `look` tells what has the name now, and `make` makes the folder. Whatever is
/// there stays as it is. The session does not need the folder, so an error is
/// only a line for the log.
pub fn applications(
    look: impl FnOnce() -> Result<u32, Status>,
    make: impl FnOnce() -> Result<(), Status>,
) -> Result<(), String> {
    match look() {
        Ok(kind::DIR) => Ok(()),
        Ok(_) => Err("~/applications is not a folder, so it is left alone".into()),
        Err(NOT_FOUND) => match make() {
            Ok(()) | Err(EXISTS) => Ok(()),
            Err(why) => Err(format!("~/applications could not be made (status {why})")),
        },
        Err(why) => Err(format!("~/applications could not be read (status {why})")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_proto::{ACCESS_DENIED, NO_SPACE};

    fn untouched() -> Result<(), Status> {
        panic!("must not make anything")
    }
    /// As in a new home, which `kurafsd` makes.
    #[test]
    fn everybody_may_look_inside_but_only_the_owner_changes_it() {
        assert_eq!(MODE, 0o755);
    }
    #[test]
    fn a_missing_folder_is_made_and_one_that_is_there_stays() {
        let mut made = 0;
        let make = || {
            made += 1;
            Ok(())
        };
        assert_eq!(applications(|| Err(NOT_FOUND), make), Ok(()));
        assert_eq!(made, 1);
        assert_eq!(applications(|| Ok(kind::DIR), untouched), Ok(()));
        // Somebody else was faster.
        assert_eq!(applications(|| Err(NOT_FOUND), || Err(EXISTS)), Ok(()));
    }
    #[test]
    fn a_file_or_link_with_the_name_is_left_alone_and_logged() {
        // A link has the kind of a file here.
        for other in [kind::FILE, kind::SERVICE] {
            let line = applications(|| Ok(other), untouched).unwrap_err();
            assert_eq!(line, "~/applications is not a folder, so it is left alone");
        }
    }
    #[test]
    fn a_failure_is_only_a_line_for_the_log() {
        let timed_out = sumi_proto::from_error(sumi_abi::Error::TimedOut);
        // A full disk, a pool that is read-only, no home, a silent service.
        for why in [NO_SPACE, ACCESS_DENIED, NOT_FOUND, timed_out] {
            let line = applications(|| Err(NOT_FOUND), || Err(why)).unwrap_err();
            let expected = format!("~/applications could not be made (status {why})");
            assert_eq!(line, expected);
        }
        for why in [ACCESS_DENIED, timed_out] {
            let line = applications(|| Err(why), untouched).unwrap_err();
            let expected = format!("~/applications could not be read (status {why})");
            assert_eq!(line, expected);
        }
    }
}
