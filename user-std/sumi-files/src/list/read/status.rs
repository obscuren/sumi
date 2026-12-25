//! What the answer of a file service means.
use super::Trouble;
use sumi_proto::{
    ACCESS_DENIED, BAD_PATH, CANCELLED, CROSS_DEVICE, EXISTS, IO, NO_SPACE, NOT_DIR, NOT_EMPTY,
    NOT_FOUND, Status, UNSUPPORTED,
};

pub fn trouble(status: Status) -> Trouble {
    match status {
        EXISTS | NOT_EMPTY => Trouble::Exists,
        NO_SPACE => Trouble::Full,
        CROSS_DEVICE => Trouble::OtherVolume,
        UNSUPPORTED | BAD_PATH => Trouble::NotPossible,
        CANCELLED => Trouble::Cancelled,
        ACCESS_DENIED => Trouble::NotAllowed,
        NOT_FOUND | NOT_DIR => Trouble::Gone,
        IO => Trouble::Damaged,
        _ => Trouble::NotAnswered,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_proto::{BAD_MESSAGE, BUSY, UNAVAILABLE};

    #[test]
    fn an_error_of_the_disk_is_not_a_service_that_is_silent() {
        assert_eq!(trouble(IO), Trouble::Damaged);
        for status in [UNAVAILABLE, BUSY, BAD_MESSAGE] {
            assert_eq!(trouble(status), Trouble::NotAnswered);
        }
        assert_eq!(trouble(NOT_FOUND), Trouble::Gone);
        assert_eq!(trouble(NOT_EMPTY), Trouble::Exists);
    }
}
