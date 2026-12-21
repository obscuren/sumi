//! `ifconfig`: the network interfaces, in BSD's shape (phase 11 spec §5.6; milestone 4 Task 8).
//! A documented subset of BSD's: `net` shows and changes more.
//!
//! - `ifconfig`, `ifconfig -a` and `ifconfig IFACE` show the interfaces, as anyone may.
//! - `ifconfig IFACE inet ADDR/N` (or `inet ADDR netmask MASK`) sets a fixed address and keeps
//!   the gateway and the DNS servers; `up`, `down` and `dhcp` are `net`'s. A change is made and
//!   shown as `net` does it ([`tools::net`]): `privd`'s grant, the request on it, then the
//!   interface's line and the `settings:` line. It lasts until reboot; `net save` keeps it.
//!
//! Exit codes: 0 done; 1 refused, cancelled or failed; 2 a bad command line, addresses
//! included; 3 on the Mac, which has no `netd`, always.

use std::process::ExitCode;

use tools::net::parse_ifconfig;
use tools::specs;

fn main() -> ExitCode {
    match parse_ifconfig(&specs::IFCONFIG.args()) {
        Ok(asked) => sumi::run(&asked),
        Err(why) => specs::IFCONFIG.usage_error(&why),
    }
}

/// The Mac has no `netd` to ask.
#[cfg(not(target_os = "sumi"))]
mod sumi {
    pub fn run(_: &tools::net::Ifconfig) -> std::process::ExitCode {
        tools::only_on_sumi("ifconfig")
    }
}

/// The network, through `netd` and `privd`.
#[cfg(target_os = "sumi")]
mod sumi {
    use std::process::ExitCode;

    use tools::Out;
    use tools::net::{Client, Ifconfig, finish, run_ifconfig};

    /// Does what `asked` says.
    pub fn run(asked: &Ifconfig) -> ExitCode {
        let shown = Client::new().and_then(|mut client| run_ifconfig(asked, &mut client));
        // Buffered, so that `Out` alone decides what a closed standard output means.
        let mut text = Vec::new();
        let code = finish("ifconfig", shown, &mut text);
        Out::new("ifconfig").put(&text);
        ExitCode::from(u8::from(code != 0))
    }
}
