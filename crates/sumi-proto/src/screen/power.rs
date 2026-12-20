//! The power route (phase 9.11 K1c, owner decision 11): how `dispd`'s own Shut down… box on
//! the greeter and the lock screen asks `privd` to power off or restart the machine before
//! anyone is logged in, or for an administrator other than the locked user.
//!
//! - `privd` makes a channel and hands one end to `dispd` with [`Route`] (one handle, no
//!   body) on a prompt connection (`/admin/display/prompt`, which only `privd`'s view keeps,
//!   invariant A7; only `dispd` serves it, N8). `dispd` answers a bare status: [`OK`] when it
//!   keeps the end (a newer route replaces an older one), `UNSUPPORTED` outside the graphical
//!   profile, where there is no greeter. `privd` notes the stamp of that answer: every message
//!   it reads on its own end must carry exactly that stamp and no handles.
//! - On the route `dispd` sends [`Ask`] (`txid` non-zero) once the user answers the box: a
//!   fixed action ([`ACTION_POWER_OFF`] or [`ACTION_REBOOT`]), the administrator's name as
//!   typed and the password. `privd` answers a bare status under the same `txid`: [`OK`] once
//!   `init` took the action, [`DENIED`] (`ACCESS_DENIED`) for every refused check (an unknown
//!   name, a non-administrator and a wrong password alike, after the login failure delay), or
//!   another status if the power request itself failed.
//!
//! No other program holds either end, and nothing in [`Ask`] names a session, a ticket or a
//! program: the name is only the name the administrator typed (invariants A6, O2).

use crate::accounts::{NAME_LEN_MAX, PASSWORD_MAX};
use crate::header::{Body, Header, Reader, Writer, codec};
pub use crate::power::{ACTION_POWER_OFF, ACTION_REBOOT};
use crate::{BAD_MESSAGE, OK, Status};

/// [`Route`] (from `privd` on a prompt connection; past the startup key's 0x870).
pub const ROUTE: u32 = 0x880;
/// [`Ask`] (from `dispd` on the route) and its bare-status answer.
pub const ASK: u32 = 0x881;
/// The one refusal of an [`Ask`] (`ACCESS_DENIED`): an unknown name, a non-administrator and
/// a wrong password alike.
pub const DENIED: Status = crate::from_error(sumi_abi::Error::AccessDenied);
/// The longest [`Ask`]: its header, the action, the name and the password with their lengths.
pub const ASK_MAX: usize = crate::HEADER_LEN + 1 + 1 + NAME_LEN_MAX + 4 + PASSWORD_MAX;

/// Hands `dispd` the route's other end (the message's one handle). No body.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Route;

impl Route {
    /// The handles a route carries: the channel end `dispd` keeps.
    pub const HANDLES: usize = 1;
}

impl<'a> Body<'a> for Route {
    const ORDINAL: u32 = ROUTE;

    fn write(&self, _: &mut Writer<'_>) -> Result<(), Status> {
        Ok(())
    }

    fn read(h: &Header, _: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK {
            return Err(BAD_MESSAGE);
        }
        Ok(Route)
    }
}

codec!(Route);

/// What the Shut down… box was answered with. Its `Debug` shows the password's length only.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Ask<'a> {
    /// [`ACTION_POWER_OFF`] or [`ACTION_REBOOT`]; anything else is [`BAD_MESSAGE`].
    pub action: u8,
    /// The name typed into the box's User field: at most [`NAME_LEN_MAX`] bytes, no control
    /// character.
    pub name: &'a str,
    /// At most [`PASSWORD_MAX`] bytes.
    pub password: &'a [u8],
}

impl core::fmt::Debug for Ask<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Ask")
            .field("action", &self.action)
            .field("name_len", &self.name.len())
            .field("password_len", &self.password.len())
            .finish()
    }
}

impl Ask<'_> {
    fn check(&self) -> Result<(), Status> {
        let action = matches!(self.action, ACTION_POWER_OFF | ACTION_REBOOT);
        let name = self.name.len() <= NAME_LEN_MAX && !self.name.chars().any(char::is_control);
        if action && name && self.password.len() <= PASSWORD_MAX {
            Ok(())
        } else {
            Err(BAD_MESSAGE)
        }
    }
}

impl<'a> Body<'a> for Ask<'a> {
    const ORDINAL: u32 = ASK;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.check()?;
        w.u8(self.action)?;
        w.str8(self.name, NAME_LEN_MAX)?;
        w.blob(self.password, PASSWORD_MAX)
    }

    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK {
            return Err(BAD_MESSAGE);
        }
        let ask = Ask {
            action: r.u8()?,
            name: r.str8(NAME_LEN_MAX)?,
            password: r.blob(PASSWORD_MAX)?,
        };
        ask.check()?;
        Ok(ask)
    }
}

codec!(Ask<'a>);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::header::set_txid;
    use std::format;
    use std::vec;

    #[test]
    fn route_and_ask_round_trip() {
        assert_eq!((ROUTE, ASK), (0x880, 0x881));
        assert_eq!(Route::HANDLES, 1);
        assert_eq!(DENIED, crate::from_error(sumi_abi::Error::AccessDenied));
        let mut b = [0u8; 64];
        let n = Route.encode(&mut b).unwrap();
        assert_eq!(n, crate::HEADER_LEN);
        assert_eq!(Route::decode(&b[..n]), Ok(Route));
        // A route with a body, or with a status, is not a route.
        assert_eq!(
            Route::decode(&[&b[..n], &[0][..]].concat()),
            Err(BAD_MESSAGE)
        );

        let name = "n".repeat(NAME_LEN_MAX);
        let password = vec![0xFFu8; PASSWORD_MAX];
        let mut buf = vec![0u8; ASK_MAX];
        for (action, name, password) in [
            (ACTION_POWER_OFF, "test", &b"secret"[..]),
            (ACTION_REBOOT, name.as_str(), &password[..]),
            (ACTION_POWER_OFF, "", &[][..]),
        ] {
            let ask = Ask {
                action,
                name,
                password,
            };
            let n = ask.encode(&mut buf).unwrap();
            assert!(n <= ASK_MAX);
            set_txid(&mut buf[..n], 9).unwrap();
            assert_eq!(Ask::decode(&buf[..n]), Ok(ask));
            assert_eq!(Header::decode(&buf[..n]).unwrap().txid, 9);
        }
    }

    #[test]
    fn ask_refuses_what_it_cannot_carry() {
        let mut buf = vec![0u8; ASK_MAX + 8];
        let long = "n".repeat(NAME_LEN_MAX + 1);
        let password = vec![0u8; PASSWORD_MAX + 1];
        for ask in [
            Ask {
                action: 0,
                name: "test",
                password: b"",
            },
            Ask {
                action: 3,
                name: "test",
                password: b"",
            },
            Ask {
                action: ACTION_REBOOT,
                name: &long,
                password: b"",
            },
            Ask {
                action: ACTION_REBOOT,
                name: "te\nst",
                password: b"",
            },
            Ask {
                action: ACTION_REBOOT,
                name: "test",
                password: &password,
            },
        ] {
            assert_eq!(ask.encode(&mut buf), Err(BAD_MESSAGE), "{ask:?}");
        }
        // A good message with a bad action byte written over it is refused on reading.
        let n = Ask {
            action: ACTION_REBOOT,
            name: "test",
            password: b"pw",
        }
        .encode(&mut buf)
        .unwrap();
        buf[crate::HEADER_LEN] = 7;
        assert_eq!(Ask::decode(&buf[..n]), Err(BAD_MESSAGE));
        // Its `Debug` never shows the password.
        let shown = format!(
            "{:?}",
            Ask {
                action: ACTION_POWER_OFF,
                name: "test",
                password: b"hunter2",
            }
        );
        assert!(
            !shown.contains("hunter2") && !shown.contains("104"),
            "{shown}"
        );
    }
}
