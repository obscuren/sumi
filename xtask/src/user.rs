//! Builds the userspace programs: those the kernel embeds in ktest builds (test fixtures)
//! and those packed into the ramdisk. `no_std` programs live in `user/` and build with the
//! stable toolchain, as position-independent files (static-pie, `ET_DYN` with no
//! interpreter: the kernel places each at a random address and its own start code relocates
//! it; one test program is also built as a fixed-address file); `std` programs live in
//! `user-std/` and build with the pinned nightly and Sumi's overlay
//! ([`crate::std_toolchain`]).

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::image::Ramdisk;

/// Which ramdisks ([`Ramdisk`]) hold a program (plan 7c ruling H21).
#[derive(Clone, Copy, PartialEq, Eq)]
enum In {
    /// Every ramdisk.
    All,
    /// Only the services boot's (its test services).
    Services,
    /// Only the consoles boot's (its test programs).
    Consoles,
    /// Only the login boot's (its test programs; plan 7d, ruling K8), and the Doom boot's,
    /// which is the login boot's with Doom added (plan 7.5 ruling 75-L11).
    Login,
    /// Isolated desktop image only.
    Desktop,
    Graphical,
    Borrower,
    Terminal,
    Shell,
    /// Only the graphical one's: the assistant.
    Assistant,
    /// The ramdisks people log in to: the shipped one, the login boot's and the Doom boot's
    /// (plan 7e: Fude).
    Sessions,
    /// Only the Kura boot's (its test program; phase 10 stage 2, Task C1).
    Kura,
    /// The ramdisks whose boots serve a Kura pool (`kurafsd`, phase 10 stage 3): the shipped
    /// one, the login boot's, the Doom boot's and the Kura boot's.
    Pools,
    /// Both interactive profiles carry the rescue stage (`etc/rescue.conf`).
    /// Its programs ([`RESCUE_SET`], 6J-6) run with no
    /// installed system, so they lie in the boot module beside the early set.
    Rescue,
}

/// The programs the shipped boot module holds for the rescue stage (KuraFS 6J-6; recovery
/// contract "Entry and trust": "Use the early boot module for … one local console, storage
/// tools, recovery UI, Fude and the boot-resident `kura` command"; owner ruling Q7): Fude, the
/// `kura` tool, the public browsing commands `ls` and `cat`, the menu
/// (`rescue`, 6J-7), the console's login piece (`rescued`) and `ramfsd`
/// for the volatile `/tmp`. The normal system keeps its own copies of
/// the shell, commands and `ramfsd` in `sys`.
// Only the tests read it (they check `PROGRAMS` against it); it names the set for the docs.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) const RESCUE_SET: [&str; 8] = [
    "account-check",
    "cat",
    "fude",
    "kura",
    "ls",
    "ramfsd",
    "rescue",
    "rescued",
];

impl In {
    /// Whether `ramdisk` holds a program that is `self`.
    fn holds(self, ramdisk: Ramdisk) -> bool {
        match self {
            In::All => true,
            In::Borrower => matches!(ramdisk, Ramdisk::Consoles | Ramdisk::Terminal),
            In::Graphical => matches!(ramdisk, Ramdisk::Desktop | Ramdisk::Graphical | Ramdisk::Terminal),
            In::Terminal => ramdisk == Ramdisk::Terminal,
            In::Shell => matches!(ramdisk, Ramdisk::Terminal | Ramdisk::Graphical),
            In::Assistant => ramdisk == Ramdisk::Graphical,
            In::Desktop => ramdisk == Ramdisk::Desktop,
            In::Services => ramdisk == Ramdisk::Services,
            In::Consoles => ramdisk == Ramdisk::Consoles,
            In::Login => matches!(ramdisk, Ramdisk::Login | Ramdisk::Doom),
            In::Sessions => matches!(
                ramdisk,
                Ramdisk::Normal
                    | Ramdisk::Login
                    | Ramdisk::Doom
                    | Ramdisk::Desktop
                    | Ramdisk::Terminal
                    | Ramdisk::Graphical
                    | Ramdisk::DesktopControl
            ),
            In::Kura => ramdisk == Ramdisk::Kura,
            In::Rescue => ramdisk.has_rescue(),
            In::Pools => matches!(
                ramdisk,
                Ramdisk::Normal
                    | Ramdisk::Login
                    | Ramdisk::Doom
                    | Ramdisk::Desktop
                    | Ramdisk::Terminal
                    | Ramdisk::Graphical
                    | Ramdisk::DesktopControl
                    | Ramdisk::Kura
            ),
        }
    }
}

/// Which toolchain builds a program.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Toolchain {
    /// 1.98 stable, `x86_64-unknown-none`, `no_std` (a program in `user/`), position
    /// independent.
    Stable,
    /// As `Stable`, but built as a fixed-address file (`ET_EXEC`, into `target/user-exec`):
    /// only the test program the kernel's tests check such files with ([`Link::Fixed`]).
    StableFixed,
    /// The pinned nightly with Sumi's overlay, `x86_64-unknown-sumi`, `std` (a program in
    /// `user-std/`).
    Std,
    /// As `Std`, for Fude, its own workspace (`fude/`, plan 7e Task 2).
    Fude,
    /// As `Fude`, for kibi, the text editor (`third_party/kibi`, phase 7.6).
    Kibi,
    /// A C program on musl and `sumi-posix` (plan 7.5 Task 2, [`crate::c`]): `package` is
    /// the folder of its `.c` files. Linked against `libc.so` or static (phase 7.7 Task 6):
    /// dynamic unless it says [`Link::Static`] (`chello-static` and Doom; Task 9).
    C(crate::c::Link),
}

/// Where a program's file goes (phase 7.7 Task 4).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Where {
    /// The boot ramdisk (`/boot`): the early services, the drivers, `init`, and every program
    /// a `.conf` names under `/boot/bin` or a service starts by path.
    Boot,
    /// The system image (`/sys`, seen as `/bin` for `bin/`): Fude, the tools and the session
    /// test programs; and in `services/` the second stage's services (phase 10 stage 4, Task
    /// 9), which a `.conf` names as `/sys/services/NAME`.
    Sys,
}

/// A userspace program and where its ELF goes (pre-flight ruling F27).
struct Program {
    package: &'static str,
    bin: &'static str,
    toolchain: Toolchain,
    /// The environment variable through which a ktest kernel build embeds the ELF
    /// (`include_bytes!(env!(..))`); non-test kernels embed no program.
    embed: Option<&'static str>,
    /// Where its file goes (the ramdisk or the system image), its path there, and which
    /// ramdisks' builds hold it.
    place: Option<(Where, &'static str, In)>,
}

impl Program {
    fn embedded(&self, ktest: bool) -> Option<&'static str> {
        self.embed.filter(|_| ktest)
    }

    /// Its path in the ramdisk of `ramdisk`'s build, if that holds it there.
    fn in_ramdisk(&self, ramdisk: Ramdisk) -> Option<&'static str> {
        self.placed(Where::Boot, ramdisk)
    }

    /// Its path in the system image of `ramdisk`'s build, if that holds it there.
    fn in_image(&self, ramdisk: Ramdisk) -> Option<&'static str> {
        self.placed(Where::Sys, ramdisk)
    }

    fn placed(&self, at: Where, ramdisk: Ramdisk) -> Option<&'static str> {
        self.place
            .filter(|&(place, _, holds)| place == at && holds.holds(ramdisk))
            .map(|(_, path, _)| path)
    }
}

const PROGRAMS: &[Program] = &[
    Program {
        package: "init",
        bin: "init",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/init", In::All)),
    },
    // The services boot's echo service (`echo`, `echo2`): since the shipped image carries no
    // demo programs, in its ramdisk alone, with the two demos below.
    Program {
        package: "echo",
        bin: "echo",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/echo", In::Services)),
    },
    // The phase 5 demo: the services boot runs it (no longer the shipped image).
    Program {
        package: "cores",
        bin: "cores",
        toolchain: Toolchain::Stable,
        // `cores_demo_counts_exact` runs the embedded copy.
        embed: Some("SUMI_CORES_ELF"),
        place: Some((Where::Boot, "bin/cores", In::Services)),
    },
    Program {
        package: "nsd",
        bin: "nsd",
        toolchain: Toolchain::Stable,
        // `ns_end_to_end` runs the embedded copy; `init` starts it from the ramdisk.
        embed: Some("SUMI_NSD_ELF"),
        place: Some((Where::Boot, "bin/nsd", In::All)),
    },
    Program {
        package: "supervisor",
        bin: "supervisor",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/supervisor", In::All)),
    },
    Program {
        package: "devd",
        bin: "devd",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/devd", In::All)),
    },
    Program {
        package: "i8042",
        bin: "i8042",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/i8042", In::All)),
    },
    Program {
        package: "rtc",
        bin: "rtc",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/rtc", In::All)),
    },
    // The clock service (phase 12 part A): every first stage starts it, and rescue keeps it.
    Program {
        package: "clockd",
        bin: "clockd",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/clockd", In::All)),
    },
    Program {
        package: "virtio-blk",
        bin: "virtio-blk",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/virtio-blk", In::All)),
    },
    // The network card's driver (phase 11), started by `devd`.
    Program {
        package: "virtio-net",
        bin: "virtio-net",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/virtio-net", In::All)),
    },
    // The phase 6 demo: the services boot runs it (no longer the shipped image).
    Program {
        package: "devdemo",
        bin: "devdemo",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/devdemo", In::Services)),
    },
    Program {
        package: "dispd",
        bin: "dispd",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/dispd", In::All)),
    },
    Program {
        package: "windowd",
        bin: "windowd",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/windowd", In::Graphical)),
    },
    Program {
        package: "appd",
        bin: "appd",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/appd", In::Graphical)),
    },
    Program {
        package: "sumi-shell",
        bin: "sumi-shell",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/sumi-shell", In::Shell)),
    },
    Program {
        package: "borrowtest",
        bin: "windowhello",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/windowhello", In::Terminal)),
    },
    Program {
        package: "suzuri",
        bin: "suzuri",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/suzuri", In::Shell)),
    },
    // Sealed in the boot module as `applications/Kokoro.app`, as Suzuri is: it may read windows.
    Program {
        package: "kokoro",
        bin: "kokoro",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/kokoro", In::Assistant)),
    },
    Program {
        package: "windowtest",
        bin: "windowtest",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/windowtest", In::Desktop)),
    },
    Program {
        package: "windowtest",
        bin: "windowprobe",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/windowprobe", In::Desktop)),
    },
    Program {
        package: "windowtest",
        bin: "gallery",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/gallery", In::Desktop)),
    },
    // The terminal, one per console (plan 7c Task 5).
    Program {
        package: "consoled",
        bin: "consoled",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/consoled", In::All)),
    },
    // The accounts service (plan 7d Task 2). It and `ramfsd`, `logind` and `privd` are the
    // second stage's (phase 10 stage 4, Task 9, R94): `/sys/services/NAME`, started once
    // `kurafsd` serves `/sys`, in the images people log in to.
    Program {
        package: "accountd",
        bin: "accountd",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "services/accountd", In::Sessions)),
    },
    // The network service (phase 11 milestone 2, Task 6): smoltcp over /dev/net0, DHCP, and
    // /svc/net and /admin/net; second stage, after `accountd` and before `privd`.
    Program {
        package: "netd",
        bin: "netd",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "services/netd", In::Sessions)),
    },
    // The name service (phase 11 milestone 3, Task 4): /svc/dns, an ordinary `netd` client;
    // second stage, after `netd`.
    Program {
        package: "dnsd",
        bin: "dnsd",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "services/dnsd", In::Sessions)),
    },
    // The model service (assistant design §4.1): /svc/llm, an ordinary client of `netd` and
    // `dnsd`; second stage, after `dnsd`.
    Program {
        package: "llmd",
        bin: "llmd",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "services/llmd", In::Sessions)),
    },
    // Files in RAM: /tmp and /home (plan 7d Task 3).
    Program {
        package: "ramfsd",
        bin: "ramfsd",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "services/ramfsd", In::Sessions)),
    },
    // The Kura Filesystem service: /home, /etc and /var from the disk's pool (phase 10
    // stage 3).
    Program {
        package: "kurafsd",
        bin: "kurafsd",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/kurafsd", In::Pools)),
    },
    // The rescue stage's programs (KuraFS 6J-6, [`RESCUE_SET`]): the console's login piece, the
    // menu (6J-7), and second copies of `ramfsd`, the commands and Fude
    // (below), in the console and graphical boot modules.
    Program {
        package: "accountd",
        bin: "account-check",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/account-check", In::Rescue)),
    },
    Program {
        package: "rescued",
        bin: "rescued",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/rescued", In::Rescue)),
    },
    Program {
        package: "rescue",
        bin: "rescue",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/rescue", In::Rescue)),
    },
    Program {
        package: "ramfsd",
        bin: "ramfsd",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/ramfsd", In::Rescue)),
    },
    Program {
        package: "tools",
        bin: "kura",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/kura", In::Rescue)),
    },
    // Browse hands the console to Fude. Its PATH contains only /boot/bin.
    // The same server-side public walk applies to both commands (K-R4).
    Program {
        package: "tools",
        bin: "ls",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/ls", In::Rescue)),
    },
    Program {
        package: "tools",
        bin: "cat",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/cat", In::Rescue)),
    },
    // The login service (plan 7d Task 4).
    Program {
        package: "logind",
        bin: "logind",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "services/logind", In::Sessions)),
    },
    // The privilege service (plan 7d Task 5; its commands `devctl`, `passwd` and `sudo` are
    // tools since plan 7e Task 6).
    Program {
        package: "privd",
        bin: "privd",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "services/privd", In::Sessions)),
    },
    // The file and text tools (plan 7e Task 5): one binary of the `tools` package each, in
    // every ramdisk (ruling L16).
    Program {
        package: "tools",
        bin: "ls",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/ls", In::All)),
    },
    Program {
        package: "tools",
        bin: "cat",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/cat", In::All)),
    },
    Program {
        package: "tools",
        bin: "head",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/head", In::All)),
    },
    Program {
        package: "tools",
        bin: "tail",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/tail", In::All)),
    },
    Program {
        package: "tools",
        bin: "wc",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/wc", In::All)),
    },
    Program {
        package: "tools",
        bin: "grep",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/grep", In::All)),
    },
    Program {
        package: "tools",
        bin: "sort",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/sort", In::All)),
    },
    Program {
        package: "tools",
        bin: "uniq",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/uniq", In::All)),
    },
    Program {
        package: "tools",
        bin: "cut",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/cut", In::All)),
    },
    Program {
        package: "tools",
        bin: "tr",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/tr", In::All)),
    },
    Program {
        package: "tools",
        bin: "tee",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/tee", In::All)),
    },
    Program {
        package: "tools",
        bin: "mkdir",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/mkdir", In::All)),
    },
    Program {
        package: "tools",
        bin: "rm",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/rm", In::All)),
    },
    Program {
        package: "tools",
        bin: "cp",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/cp", In::All)),
    },
    Program {
        package: "tools",
        bin: "mv",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/mv", In::All)),
    },
    Program {
        package: "tools",
        bin: "touch",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/touch", In::All)),
    },
    // Phase 7.8 Task 5: a file's mode, so that a file of `/tmp` or a home can be given its
    // execute bit (and have it taken away). Wherever the tools go (the plan's note 8).
    Program {
        package: "tools",
        bin: "chmod",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/chmod", In::All)),
    },
    // The system tools (plan 7e Task 6), with 7d's `devctl`, `passwd` and `sudo` moved in, and
    // phase 7.6's account tools `useradd`, `userdel` and `usermod` (Task 2c).
    Program {
        package: "tools",
        bin: "env",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/env", In::All)),
    },
    Program {
        package: "tools",
        bin: "sleep",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/sleep", In::All)),
    },
    Program {
        package: "tools",
        bin: "id",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/id", In::All)),
    },
    Program {
        package: "tools",
        bin: "whoami",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/whoami", In::All)),
    },
    Program {
        package: "tools",
        bin: "uptime",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/uptime", In::All)),
    },
    Program {
        package: "tools",
        bin: "date",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/date", In::All)),
    },
    Program {
        package: "tools",
        bin: "clear",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/clear", In::All)),
    },
    Program {
        package: "tools",
        bin: "reset",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/reset", In::All)),
    },
    Program {
        package: "tools",
        bin: "bootlog",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/bootlog", In::All)),
    },
    Program {
        package: "tools",
        bin: "devctl",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/devctl", In::All)),
    },
    Program {
        package: "tools",
        bin: "passwd",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/passwd", In::All)),
    },
    Program {
        package: "tools",
        bin: "kura",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/kura", In::All)),
    },
    Program {
        package: "tools",
        bin: "shutdown",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/shutdown", In::All)),
    },
    Program {
        package: "tools",
        bin: "poweroff",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/poweroff", In::All)),
    },
    Program {
        package: "tools",
        bin: "reboot",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/reboot", In::All)),
    },
    Program {
        package: "tools",
        bin: "sudo",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/sudo", In::All)),
    },
    Program {
        package: "tools",
        bin: "useradd",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/useradd", In::All)),
    },
    Program {
        package: "tools",
        bin: "userdel",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/userdel", In::All)),
    },
    Program {
        package: "tools",
        bin: "usermod",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/usermod", In::All)),
    },
    Program {
        package: "tools",
        bin: "ps",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/ps", In::All)),
    },
    // The network tools (phase 11 milestone 4).
    Program {
        package: "tools",
        bin: "net",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/net", In::All)),
    },
    Program {
        package: "tools",
        bin: "ifconfig",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/ifconfig", In::All)),
    },
    Program {
        package: "tools",
        bin: "ping",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/ping", In::All)),
    },
    Program {
        package: "tools",
        bin: "host",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/host", In::All)),
    },
    Program {
        package: "tools",
        bin: "nc",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/nc", In::All)),
    },
    Program {
        package: "tools",
        bin: "fetch",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/fetch", In::All)),
    },
    // A question to a language model, asked of `llmd` (assistant round 1).
    Program {
        package: "tools",
        bin: "ask",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/ask", In::All)),
    },
    // The desktop's `open`, `tell` and `security`. `appd` trusts their code, so they must stay
    // static (`pie::TRUSTED`).
    Program {
        package: "tools",
        bin: "open",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/open", In::All)),
    },
    Program {
        package: "tools",
        bin: "tell",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/tell", In::All)),
    },
    Program {
        package: "tools",
        bin: "security",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/security", In::All)),
    },
    Program {
        package: "testprogs",
        bin: "fault_null",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_FAULT_NULL_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "bad_ptr",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_BAD_PTR_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "handle_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_HANDLE_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "exit_zero",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_EXIT_ZERO_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        // `exit_zero` again, as a fixed-address file: `exec_still_runs` loads and runs it.
        bin: "exit_zero",
        toolchain: Toolchain::StableFixed,
        embed: Some("SUMI_TEST_EXIT_ZERO_EXEC_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        // A stand-in for a run-time linker: the kernel's tests load it as the second
        // object of a program patched to name one.
        bin: "interp_stub",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_INTERP_STUB_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "deep_main",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_DEEP_MAIN_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "stack_big",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_STACK_BIG_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "stack_small",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_STACK_SMALL_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "chan_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_CHAN_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "wait_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_WAIT_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "vmo_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_VMO_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "touch_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_TOUCH_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "slice_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_SLICE_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "frozen_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_FROZEN_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "freeze_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_FREEZE_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "freeze_race",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_FREEZE_RACE_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "range_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_RANGE_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "range_race",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_RANGE_RACE_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "relro_write",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_RELRO_WRITE_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "touch_hog",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_TOUCH_HOG_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "touch_race",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_TOUCH_RACE_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "touch_giveback",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_TOUCH_GIVEBACK_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "spawner",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_SPAWNER_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "spawn_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_SPAWN_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "spin",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_SPIN_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "blocker",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_BLOCKER_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "hoarder",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_HOARDER_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "authority_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_AUTHORITY_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "spawn_as",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_SPAWN_AS_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "pingpong",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_PINGPONG_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "chan_storm",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_CHAN_STORM_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "copy_fault",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_COPY_FAULT_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "read_fault",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_READ_FAULT_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "spawn_fault",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_SPAWN_FAULT_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "fpu_tls",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_FPU_TLS_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "simd_fault",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_SIMD_FAULT_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "thread_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_THREAD_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "thread_race",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_THREAD_RACE_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "prio_spin",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_PRIO_SPIN_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "futex_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_FUTEX_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "thread_storm",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_THREAD_STORM_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "port_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_PORT_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "timer_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_TIMER_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "quota_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_QUOTA_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "job_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_JOB_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "procinfo_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_PROCINFO_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "serve_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_SERVE_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "wx_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_WX_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "irq_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_IRQ_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "hw_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_HW_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "heap_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_HEAP_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "call_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_CALL_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "blit_cost",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_BLIT_COST_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "log_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_LOG_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "fb_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_FB_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "stream_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_STREAM_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "streamwriter",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_STREAMWRITER_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "suspend_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_SUSPEND_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "counter",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_COUNTER_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "suspender",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_SUSPENDER_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "ns_rules",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_NS_RULES_ELF"),
        place: None,
    },
    Program {
        package: "testprogs",
        bin: "ns_bootstub",
        toolchain: Toolchain::Stable,
        embed: Some("SUMI_TEST_NS_BOOTSTUB_ELF"),
        place: None,
    },
    // The services boot's test services (`user/testconf/services.conf`).
    Program {
        package: "testprogs",
        bin: "selftest",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/selftest", In::Services)),
    },
    // The network card driver's guest check (phase 11): the services boot only.
    Program {
        package: "testprogs",
        bin: "netraw",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/netraw", In::Services)),
    },
    Program {
        package: "testprogs",
        bin: "nschild",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/nschild", In::Services)),
    },
    Program {
        package: "testprogs",
        bin: "startup_child",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/startup_child", In::Services)),
    },
    Program {
        package: "testprogs",
        bin: "opener",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/opener", In::Services)),
    },
    Program {
        package: "testprogs",
        bin: "crashy",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/crashy", In::Services)),
    },
    Program {
        package: "testprogs",
        bin: "alwayscrash",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/alwayscrash", In::Services)),
    },
    // The polite stop (shutdown Task 5): the services boot's `stoptest` and `stopgone`.
    Program {
        package: "testprogs",
        bin: "stopper",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/stopper", In::Services)),
    },
    Program {
        package: "testprogs",
        bin: "hog",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/hog", In::Services)),
    },
    Program {
        package: "testprogs",
        bin: "keeper",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/keeper", In::Services)),
    },
    // The Kura boot's test client (`user/testconf/kura.conf`; phase 10 stage 3, Task 8): `std`
    // files on `kurafsd` over two boots on one disk.
    Program {
        package: "kurafstest",
        bin: "kurafstest",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/kurafstest", In::Kura)),
    },
    // `std` programs (plan 7b).
    Program {
        package: "hello-std",
        bin: "hello-std",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/hello-std", In::Services)),
    },
    Program {
        package: "std-rules",
        bin: "std-rules",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/std-rules", In::Services)),
    },
    Program {
        package: "std-child",
        bin: "std-child",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/std-child", In::Services)),
    },
    // The consoles boot's mark check, `markcheck` (`user/testconf/consoles.conf`).
    Program {
        package: "screentest",
        bin: "screentest",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/screentest", In::Consoles)),
    },
    // The consoles boot's login stand-in and its raw-mode program (plan 7c Task 5).
    Program {
        package: "termtest",
        bin: "termtest",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/termtest", In::Consoles)),
    },
    Program {
        package: "rawcrash",
        bin: "rawcrash",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/rawcrash", In::Consoles)),
    },
    // The consoles boot's borrower of the whole screen (plan 7c Task 7).
    Program {
        package: "borrowtest",
        bin: "borrowtest",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/borrowtest", In::Borrower)),
    },
    // The log screen's test input (plan 7c Task 6): a warning, and a flood of info lines.
    Program {
        package: "testprogs",
        bin: "warner",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/warner", In::Consoles)),
    },
    // The login boot's check of the verify connection (plan 7d Task 2, ruling K8).
    Program {
        package: "verifytest",
        bin: "verifytest",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/verifytest", In::Login)),
    },
    // `netd`'s guest check (phase 11 milestone 2, Task 10): the login boot only, which has
    // `netd` (NET1 keeps the raw device from every other view there).
    Program {
        package: "testprogs",
        bin: "netcheck",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/netcheck", In::Login)),
    },
    // `dnsd`'s guest check and its fake DNS server on 127.0.0.1:53 (phase 11 milestone 3,
    // Task 9): the login boot only, whose disks' `/etc/net.conf` names that server.
    Program {
        package: "testprogs",
        bin: "dnsfake",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/dnsfake", In::Login)),
    },
    Program {
        package: "testprogs",
        bin: "dnscheck",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/dnscheck", In::Login)),
    },
    // The other sides of the network tools' guest checks (phase 11 milestone 4, Task 12): the
    // web server `fetch` asks and the peers of `nc`, both on loopback; the login image only,
    // for the login boot and `fude-net`.
    Program {
        package: "testprogs",
        bin: "httpfake",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/httpfake", In::Login)),
    },
    Program {
        package: "testprogs",
        bin: "ncpeer",
        toolchain: Toolchain::Stable,
        embed: None,
        place: Some((Where::Boot, "bin/ncpeer", In::Login)),
    },
    // The guest check of `std::net` (phase 11 milestone 5, Task 4), run twice by the login
    // boot: with the network in its view and without.
    Program {
        package: "stdnet",
        bin: "stdnet",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/stdnet", In::Login)),
    },
    // The `https` server of `fetch`'s guest checks (phase 12 part B, Task 6), on loopback, with
    // test certificates in it. In the login image's `/sys`: the ramdisk's pages are the machine's
    // for good, and it is over a megabyte.
    Program {
        package: "tlsfake",
        bin: "tlsfake",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "services/tlsfake", In::Login)),
    },
    // The language model of the guest checks of `llmd` and `ask` (assistant design §4.1), on
    // loopback. In `/sys` as `tlsfake`, for the same reason.
    Program {
        package: "llmfake",
        bin: "llmfake",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "services/llmfake", In::Login)),
    },
    // Asks `llmfake` through `llmd` what `ask` cannot (`fude-net`'s last steps).
    Program {
        package: "llmfake",
        bin: "asktest",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/asktest", In::Login)),
    },
    // `std`'s file cases as `test`, and the per-user limit as `guest`, both run in the login
    // boot's sessions (plan 7d Task 3, ruling K14; Task 4).
    Program {
        package: "stdfs",
        bin: "stdfs",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/stdfs", In::Login)),
    },
    Program {
        package: "filler",
        bin: "filler",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/filler", In::Login)),
    },
    // The test users' shell, a fake login prompt, and what logs the sessions' answers (plan 7d
    // Task 4).
    Program {
        package: "sessiontest",
        bin: "sessiontest",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/sessiontest", In::Login)),
    },
    Program {
        package: "fakelogin",
        bin: "fakelogin",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/fakelogin", In::Login)),
    },
    Program {
        package: "checker",
        bin: "checker",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Boot, "bin/checker", In::Login)),
    },
    // The fude-start boot's stack checks (phase 7.5b Task 3): recursion on the main stack and
    // a thread's, the charge for what was touched, and a file asking too large a stack.
    Program {
        package: "stacktest",
        bin: "stacktest",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/stacktest", In::Login)),
    },
    Program {
        package: "stacktest",
        bin: "bigstack",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/bigstack", In::Login)),
    },
    // The fude-term boot's terminal checks (phase 7.5b Task 6): what `std` sees of the
    // console, the modes a crash leaves, a child past the console's connections, an orphan.
    Program {
        package: "ttytest",
        bin: "ttytest",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/ttytest", In::Login)),
    },
    // The first C program (plan 7.5 Task 2): musl over `sumi-posix`; the fude boots run it.
    // The first dynamic program since phase 7.7 Task 6: it holds neither, and runs on
    // `libc.so`. Phase 7.7's final fix wave (ruling 77-final-I1) put it in the shipped image
    // too; it left again when the shipped image stopped carrying example programs, so it is
    // in the login image only, as the other C programs are. The shipped image still carries
    // `libc.so` (and the compiler, whose programs run on it).
    Program {
        package: "user/c/hello",
        bin: "chello",
        toolchain: Toolchain::C(crate::c::Link::Dynamic),
        embed: None,
        place: Some((Where::Sys, "bin/chello", In::Login)),
    },
    // The same source linked static, as `chello` was (phase 7.7 Task 6): the fude-libs boot
    // runs the two side by side.
    Program {
        package: "user/c/hello",
        bin: "chello-static",
        toolchain: Toolchain::C(crate::c::Link::Static),
        embed: None,
        place: Some((Where::Sys, "bin/chello-static", In::Login)),
    },
    // A C program that recurses through N MiB of its main stack (phase 7.5b Task 4): the
    // fude-start boot runs it (the login image only).
    Program {
        package: "user/c/cstack",
        bin: "cstack",
        toolchain: Toolchain::C(crate::c::Link::Dynamic),
        embed: None,
        place: Some((Where::Sys, "bin/cstack", In::Login)),
    },
    // A C program that sees the terminal (phase 7.5b Task 6): `isatty`, termios, the window
    // size and Ctrl+C through `sumi_interrupt_fd`; the fude-term boot runs it.
    Program {
        package: "user/c/cterm",
        bin: "cterm",
        toolchain: Toolchain::C(crate::c::Link::Dynamic),
        embed: None,
        place: Some((Where::Sys, "bin/cterm", In::Login)),
    },
    // A C program with a library of its own (phase 7.7 Task 7): linked against
    // `libgreet.so` ([`LIBRARIES`], [`NEEDS`]), which musl's run-time linker loads for it;
    // the fude-libs boot runs it.
    Program {
        package: "user/c/cgreet",
        bin: "cgreet",
        toolchain: Toolchain::C(crate::c::Link::Dynamic),
        embed: None,
        place: Some((Where::Sys, "bin/cgreet", In::Login)),
    },
    // A C program that prints, waits for `/tmp/go` and prints again (phase 7.8 Task 5;
    // ruling 78-B9, pre-flight A3): the fude-code boot overwrites its copy in `/tmp` while
    // it runs from a snapshot (the login image only).
    Program {
        package: "user/c/cwait",
        bin: "cwait",
        toolchain: Toolchain::C(crate::c::Link::Dynamic),
        embed: None,
        place: Some((Where::Sys, "bin/cwait", In::Login)),
    },
    // A C program that is not what its copy's name says (phase 7.6 Task 1): it prints
    // `fake: <its name>`. The fude-libs boot copies it to `/tmp/p/id` and shows that no road
    // the asker chooses (a made view, `PATH`) gets it run as root in place of the image's `id`.
    Program {
        package: "user/c/cfake",
        bin: "cfake",
        toolchain: Toolchain::C(crate::c::Link::Dynamic),
        embed: None,
        place: Some((Where::Sys, "bin/cfake", In::Login)),
    },
    // A C program that names a run-time linker Sumi does not have (phase 7.7 Task 9): the
    // fude-libs boot starts it and sees Fude's error. Outside `bin/`, so the image's checks
    // of `bin/` ([`crate::pie::IMAGE_CHECKS`]), which refuse such a file, do not meet it.
    Program {
        package: "user/c/cother",
        bin: "cother",
        toolchain: Toolchain::C(crate::c::Link::Dynamic),
        embed: None,
        place: Some((Where::Sys, "share/test/cother", In::Login)),
    },
    // A C program that copies its stdin to descriptor 3 (phase 7.6 Task 5b, spec §5.5.4):
    // the fude-jobs boot runs `exec 3>j4.out; echo three | ccat3` to see Fude hand fd 3 on
    // (the login image only).
    Program {
        package: "user/c/ccat3",
        bin: "ccat3",
        toolchain: Toolchain::C(crate::c::Link::Dynamic),
        embed: None,
        place: Some((Where::Sys, "bin/ccat3", In::Login)),
    },
    // Fude, Sumi's shell (plan 7e Task 2): the shell of the accounts whose passwd line names
    // it (the owner's, and the login image's `shelltest`).
    Program {
        package: "fude",
        bin: "fude",
        toolchain: Toolchain::Fude,
        embed: None,
        place: Some((Where::Sys, "bin/fude", In::Sessions)),
    },
    // Fude again, in the shipped boot module: the recovery shell (KuraFS 6J-6, owner ruling Q7;
    // [`RESCUE_SET`]), which runs with no installed system.
    Program {
        package: "fude",
        bin: "fude",
        toolchain: Toolchain::Fude,
        embed: None,
        place: Some((Where::Boot, "bin/fude", In::Rescue)),
    },
    // kibi, the default text editor (phase 7.6; `third_party/kibi/SUMI.md`): wherever Fude is.
    Program {
        package: "kibi",
        bin: "kibi",
        toolchain: Toolchain::Kibi,
        embed: None,
        place: Some((Where::Sys, "bin/kibi", In::Sessions)),
    },
    // The original awk (`third_party/awk/SUMI.md`), a dynamic C program: wherever Fude is.
    Program {
        package: crate::awk::SOURCE,
        bin: "awk",
        toolchain: Toolchain::C(crate::c::Link::Dynamic),
        embed: None,
        place: Some((Where::Sys, "bin/awk", In::Sessions)),
    },
    // Phase 7.8 Task 8: the build's layout rules (`sumi_elf::layout`) run on Sumi, to check what
    // TCC writes. A login-image program for now: later tasks run it.
    Program {
        package: "elfcheck",
        bin: "elfcheck",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/elfcheck", In::Login)),
    },
    // A borrower that paints a box like `dispd`'s admin box (plan 7d Task 5).
    Program {
        package: "fakebox",
        bin: "fakebox",
        toolchain: Toolchain::Std,
        embed: None,
        place: Some((Where::Sys, "bin/fakebox", In::Login)),
    },
];

/// Whether the build of `ramdisk` gets Doom (`/sys/bin/doom`, built from the fetched source,
/// and the owner's WAD under `/sys/share/doom/`, in the system image; plan 7.5 Task 3, phase
/// 7.7 Task 4) when Doom is configured:
/// the Doom boot always, the console and graphical images only when built `local`ly (`cargo xtask build`,
/// `run`, `screenshot`; ruling 75-L11), never a test image of another boot, whose room it
/// would take (invariant T6: an image with Doom in it is a local build only). Doom is not in
/// [`PROGRAMS`] (nothing of it is in the repository but `doom-sumi`) and not in
/// [`bin_names`].
pub fn doom_in(ramdisk: Ramdisk, local: bool) -> bool {
    match ramdisk {
        Ramdisk::Doom => true,
        Ramdisk::Normal | Ramdisk::Graphical => local,
        Ramdisk::Services
        | Ramdisk::Consoles
        | Ramdisk::Login
        | Ramdisk::Desktop
        | Ramdisk::Terminal
        | Ramdisk::DesktopControl
        | Ramdisk::Kura => false,
    }
}

/// The names of the programs the system image of `ramdisk`'s build holds in its `bin/` folder
/// (`/sys/bin` on Sumi, seen as `/bin`), sorted: what `ls /bin` lists (plan 7e Task 5's
/// pipeline count, ruling L16; phase 7.7 Task 4). Doom's is not among them. The compiler's
/// two names (`cc` and `tcc`, phase 7.8 Task 10) are, in an image that holds the C library:
/// the image puts them there with the library ([`crate::image::COMPILER`]), not from
/// [`PROGRAMS`].
pub fn bin_names(ramdisk: Ramdisk) -> Vec<&'static str> {
    let compiler = if crate::image::holds_c_library(ramdisk, false) {
        &crate::image::COMPILER[..]
    } else {
        &[]
    };
    names_in_bin(
        PROGRAMS
            .iter()
            .filter_map(|p| p.in_image(ramdisk))
            .chain(compiler.iter().copied()),
    )
}

/// The folder of the C test sources the fude-tcc boots compile on Sumi (phase 7.8 Task 10),
/// from the repository's root; xtask's own check of TCC compiles some of them on the Mac
/// ([`crate::tcc::check`]).
pub const TEST_SOURCES: &str = "user/c/tcctest";

/// The files that go into the system image as they are, for the tests of the login image: a
/// folder or a file from the repository's root, and its place in the image (`/sys/share/test/…`
/// on Sumi). The C sources the fude-tcc boots compile, the scripts the fude-net boot runs (phase
/// 11 milestone 4, Task 12), the authority of `tlsfake`'s certificates (phase 12 part B,
/// Task 6), and the scripts with which the fude-ps boot checks `mv`, `cp` and `awk`.
const TEST_FILES: [(&str, &str); 4] = [
    ("user/testprogs/scripts", "share/test/net"),
    (
        "user-std/sumi-tls/tests/certs/root-a.pem",
        "share/test/tls/ca.pem",
    ),
    (TEST_SOURCES, "share/test/tcc"),
    ("user/testprogs/files", "share/test/files"),
];

/// The test files the system image of `ramdisk`'s build holds, as `(image path, bytes)`: those
/// of [`TEST_FILES`], every file of a folder, in the login image only (and so the Doom boot's), as the
/// session test programs are; none elsewhere. Read as data (mode `0o644` in the image), not
/// built.
pub fn test_sources(root: &Path, ramdisk: Ramdisk) -> Result<Vec<(String, Vec<u8>)>, String> {
    if !In::Login.holds(ramdisk) {
        return Ok(Vec::new());
    }
    let read = |path: &Path| {
        std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
    };
    let mut files = Vec::new();
    for (from, place) in TEST_FILES {
        let dir = root.join(from);
        if dir.is_file() {
            files.push((place.into(), read(&dir)?));
            continue;
        }
        for entry in std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let path = entry.map_err(|e| format!("{}: {e}", dir.display()))?.path();
            if path.is_file() {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                files.push((format!("{place}/{name}"), read(&path)?));
            }
        }
    }
    files.sort();
    Ok(files)
}

/// The names of the programs `ramdisk` holds in its own `bin/` folder (`/boot/bin` on Sumi),
/// sorted: the services and their helpers.
#[cfg(test)]
fn boot_bin_names(ramdisk: Ramdisk) -> Vec<&'static str> {
    names_in_bin(PROGRAMS.iter().filter_map(|p| p.in_ramdisk(ramdisk)))
}

/// The paths of the programs a `guest` build of `ramdisk` packs into its ramdisk, for the image
/// build's tests (KuraFS 6M-1b: the boot module with its installation pin).
#[cfg(test)]
pub(crate) fn ramdisk_paths(guest: crate::guest::Guest, ramdisk: Ramdisk) -> Vec<&'static str> {
    programs_for(guest)
        .filter_map(|p| p.in_ramdisk(ramdisk))
        .collect()
}

fn names_in_bin(paths: impl Iterator<Item = &'static str>) -> Vec<&'static str> {
    let mut names: Vec<&'static str> = paths
        .filter_map(|path| path.strip_prefix("bin/"))
        .filter(|name| !name.contains('/'))
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// A shared library of the system image, built from C ([`crate::c::build_so`]; phase 7.7
/// Task 7).
struct Library {
    /// The folder of its `.c` files.
    package: &'static str,
    /// Its path in the system image (`lib/…`); its file name is the name programs ask
    /// musl's linker for.
    place: &'static str,
    /// What its sources are compiled with besides the usual.
    flags: &'static [&'static str],
    /// Which ramdisks' builds hold it.
    holds: In,
}

/// The libraries (phase 7.7 Task 7): the test libraries of the fude-libs boot, in the login
/// image only, as its test programs are. (The C library is not one of them: [`crate::musl`]
/// builds it, and every image that holds a C program holds it.)
///
/// - `lib/libgreet.so`, which `cgreet` is linked against: `/sys/lib` is where musl's
///   linker looks (`/sys/etc/ld-musl-x86_64.path`).
/// - `lib/second/libgreet.so`: the same source built to say `second`, in a folder the
///   linker looks in only when `LD_LIBRARY_PATH` names it.
/// - `lib/libshout.so`: its own `greet_name`, for `LD_PRELOAD`.
const LIBRARIES: &[Library] = &[
    Library {
        package: "user/c/greet",
        place: "lib/libgreet.so",
        flags: &[],
        holds: In::Login,
    },
    Library {
        package: "user/c/greet",
        place: "lib/second/libgreet.so",
        flags: &["-DGREET_SECOND"],
        holds: In::Login,
    },
    Library {
        package: "user/c/shout",
        place: "lib/libshout.so",
        flags: &[],
        holds: In::Login,
    },
];

/// The libraries ([`LIBRARIES`], by their paths in the image) each dynamic C program is
/// linked against besides the C library: `(the program, its libraries)`. A program not
/// listed needs none.
const NEEDS: &[(&str, &[&str])] = &[("cgreet", &["lib/libgreet.so"])];

/// Built programs: `(name, ELF path)` pairs.
pub type Elfs = Vec<(&'static str, PathBuf)>;

/// The built programs: what the kernel build embeds, and what goes into the ramdisk and the
/// system image.
pub struct Built {
    /// `(environment variable, ELF path)` for each embedded program.
    pub embedded: Elfs,
    /// `(ramdisk path, ELF path)` for each ramdisk program.
    pub ramdisk: Elfs,
    /// `(system image path, ELF path)` for each program of the system image (phase 7.7).
    pub sys: Elfs,
}

/// Builds the programs of a kernel build (`ktest` or not): the ones it embeds (ktest builds
/// only) and the ones its ramdisk, `ramdisk`, holds. `no_std`
/// programs go to `target/user` (the one fixed-address test program to `target/user-exec`),
/// `std` programs to `target/user-std`, Fude to
/// `target/fude-sumi` and kibi to `target/kibi` (made with the second toolchain, which only a build that needs a `std`
/// program makes).
pub fn build(root: &Path, ktest: bool, ramdisk: Ramdisk) -> Result<Built, String> {
    build_for(root, ktest, ramdisk, crate::guest::Guest::X86)
}

const GPU: Program = Program {
    package: "virtio-gpu",
    bin: "virtio-gpu",
    toolchain: Toolchain::Stable,
    embed: None,
    place: Some((Where::Boot, "bin/virtio-gpu", In::All)),
};

const INPUT: Program = Program {
    package: "virtio-input",
    bin: "virtio-input",
    toolchain: Toolchain::Stable,
    embed: None,
    place: Some((Where::Boot, "bin/virtio-input", In::All)),
};

fn programs_for(guest: crate::guest::Guest) -> impl Iterator<Item = &'static Program> {
    let arm = guest == crate::guest::Guest::Arm;
    PROGRAMS
        .iter()
        .filter(move |p| !arm || p.bin != "i8042")
        .chain(arm.then_some(&INPUT))
        .chain(crate::gpu::enabled().then_some(&GPU))
}

pub fn check_c(root: &Path, guest: crate::guest::Guest) -> Result<Built, String> {
    let mut built = Built {
        embedded: vec![],
        ramdisk: vec![],
        sys: vec![],
    };
    let c: Vec<_> = programs_for(guest)
        .filter(|p| matches!(p.toolchain, Toolchain::C(_)))
        .collect();
    build_c_programs(root, guest, false, Ramdisk::Login, &c, &mut built)?;
    Ok(built)
}

fn build_c_programs(
    root: &Path,
    guest: crate::guest::Guest,
    ktest: bool,
    ramdisk: Ramdisk,
    c: &[&Program],
    built: &mut Built,
) -> Result<(), String> {
    if !c.is_empty() {
        let toolchain = crate::std_toolchain::ensure_for(root, guest)?;
        let sysroot = crate::musl::build_for(
            guest,
            &root.join(if guest == crate::guest::Guest::Arm {
                crate::musl::ARM_OUT
            } else {
                crate::musl::OUT
            }),
        )?;
        if guest == crate::guest::Guest::Arm {
            crate::musl::check_for(guest, &sysroot)?;
        };
        let posix =
            crate::c::build_rust_lib(root, &toolchain, crate::c::POSIX, crate::c::Link::Static)?;
        // The libraries first: a program is linked against the built file.
        let mut libraries: Vec<(&str, PathBuf)> = Vec::new();
        for library in LIBRARIES.iter().filter(|l| l.holds.holds(ramdisk)) {
            let sources = crate::c::sources(&root.join(library.package))?;
            let so = crate::c::build_so(root, &sysroot, library.place, &sources, library.flags)?;
            built.sys.push((library.place, so.clone()));
            libraries.push((library.place, so));
        }
        for p in c {
            let Toolchain::C(link) = p.toolchain else {
                continue;
            };
            let sources = if p.package == crate::awk::SOURCE {
                crate::awk::sources(root, &root.join(crate::awk::out_dir(guest)))?
            } else {
                crate::c::sources(&root.join(p.package))?
            };
            let mut libs = Vec::new();
            for place in needs(p.bin) {
                let (_, so) = libraries
                    .iter()
                    .find(|(built, _)| built == place)
                    .ok_or_else(|| format!("{} needs {place}, which this image lacks", p.bin))?;
                libs.push(so.clone());
            }
            let elf = crate::c::build_c(root, &sysroot, p.bin, &sources, link, &posix, &libs, &[])?;
            built.add(
                &[*p],
                elf.parent().expect("in target/user-c/bin"),
                ktest,
                ramdisk,
            );
        }
    }
    Ok(())
}

pub fn build_for(
    root: &Path,
    ktest: bool,
    ramdisk: Ramdisk,
    guest: crate::guest::Guest,
) -> Result<Built, String> {
    let programs: Vec<&Program> = programs_for(guest)
        .filter(|p| {
            p.embedded(ktest).is_some()
                || p.in_ramdisk(ramdisk).is_some()
                || (!ktest || guest == crate::guest::Guest::X86) && p.in_image(ramdisk).is_some()
        })
        .collect();
    let (stable, rest): (Vec<&Program>, Vec<&Program>) = programs
        .into_iter()
        .partition(|p| p.toolchain == Toolchain::Stable);
    let (fixed, rest): (Vec<&Program>, Vec<&Program>) = rest
        .into_iter()
        .partition(|p| p.toolchain == Toolchain::StableFixed);
    let (fude, rest): (Vec<&Program>, Vec<&Program>) = rest
        .into_iter()
        .partition(|p| p.toolchain == Toolchain::Fude);
    let (kibi, rest): (Vec<&Program>, Vec<&Program>) = rest
        .into_iter()
        .partition(|p| p.toolchain == Toolchain::Kibi);
    let (c, std): (Vec<&Program>, Vec<&Program>) = rest
        .into_iter()
        .partition(|p| matches!(p.toolchain, Toolchain::C(_)));
    let mut built = build_stable(root, ktest, ramdisk, &stable, Link::Pie, guest)?;
    let fixed = build_stable(root, ktest, ramdisk, &fixed, Link::Fixed, guest)?;
    built.embedded.extend(fixed.embedded);
    built.ramdisk.extend(fixed.ramdisk);
    built.sys.extend(fixed.sys);
    build_c_programs(root, guest, ktest, ramdisk, &c, &mut built)?;
    if !fude.is_empty() {
        let toolchain = crate::std_toolchain::ensure_for(root, guest)?;
        let out = crate::std_toolchain::build_fude(root, &toolchain)?;
        check_pie(&fude, &out, guest)?;
        built.add(&fude, &out, ktest, ramdisk);
    }
    if !kibi.is_empty() {
        let toolchain = crate::std_toolchain::ensure_for(root, guest)?;
        let out = crate::std_toolchain::build_kibi(root, &toolchain)?;
        check_pie(&kibi, &out, guest)?;
        built.add(&kibi, &out, ktest, ramdisk);
    }
    if !std.is_empty() {
        let toolchain = crate::std_toolchain::ensure_for(root, guest)?;
        let pairs = std_pairs(&std);
        let manifest = root.join("user-std/Cargo.toml");
        let manifest = std::fs::read_to_string(&manifest)
            .map_err(|e| format!("cannot read {}: {e}", manifest.display()))?;
        let libs = crate::std_toolchain::library_packages(&manifest);
        let out = crate::std_toolchain::build(root, &toolchain, &pairs, &libs, ramdisk)?;
        check_pie(&std, &out, guest)?;
        built.add(&std, &out, ktest, ramdisk);
    }
    Ok(built)
}

/// The `no_std` programs of the ARM boot check's boot module, kernel fixtures included. With
/// [`ARM_BOOT_STD`], every program its `arm-boot-services.conf` starts.
const ARM_BOOT_STABLE: [&str; 20] = [
    "init",
    "nsd",
    "devd",
    "rtc",
    "clockd",
    "virtio-blk",
    "virtio-input",
    "exit_zero",
    "fault_null",
    "interp_stub",
    "relro_write",
    "bad_ptr",
    "copy_fault",
    "read_fault",
    "handle_rules",
    "chan_rules",
    "stack_small",
    "deep_main",
    "vmo_rules",
    "cores",
];

/// The `std` programs of the ARM boot check's boot module, by package and name.
const ARM_BOOT_STD: [(&str, &str); 6] = [
    ("dispd", "dispd"),
    ("consoled", "consoled"),
    ("kurafsd", "kurafsd"),
    ("hello-std", "hello-std"),
    ("std-rules", "std-rules"),
    ("std-child", "std-child"),
];

/// Use the same entry point, linker flags and ELF validation as the full catalogue.
pub fn arm_boot_programs(root: &Path, archive: &mut sumi_initrd::Writer) -> Result<(), String> {
    let names = ARM_BOOT_STABLE;
    let fixtures: Vec<_> = programs_for(crate::guest::Guest::Arm)
        .filter(|p| names.contains(&p.bin) && p.toolchain == Toolchain::Stable)
        .collect();
    if fixtures.len() != names.len() {
        return Err("missing ARM user fixtures".into());
    }
    build_stable(
        root,
        true,
        Ramdisk::Normal,
        &fixtures,
        Link::Pie,
        crate::guest::Guest::Arm,
    )?;
    let dir = root
        .join(crate::guest::Guest::Arm.cargo_dir(Link::Pie.target_dir()))
        .join("aarch64-unknown-none/release");
    for name in names {
        let bytes = std::fs::read(dir.join(name)).map_err(|e| e.to_string())?;
        archive
            .add_file(&format!("bin/{name}"), &bytes)
            .map_err(|e| format!("{e:?}"))?;
    }
    let guest = crate::guest::Guest::Arm;
    let tc = crate::std_toolchain::ensure_for(root, guest)?;
    let pairs = ARM_BOOT_STD;
    let dir = crate::std_toolchain::build(root, &tc, &pairs, &[], Ramdisk::Normal)?;
    for (_, name) in pairs {
        let path = dir.join(name);
        guest.check_static(&path)?;
        archive
            .add_file(
                &format!("bin/{name}"),
                &std::fs::read(path).map_err(|e| e.to_string())?,
            )
            .map_err(|e| format!("{e:?}"))?;
    }
    Ok(())
}

/// Build the entire bare Rust program catalogue, including kernel fixtures.
pub fn check_bare(root: &Path, guest: crate::guest::Guest) -> Result<(), String> {
    for (tool, link) in [
        (Toolchain::Stable, Link::Pie),
        (Toolchain::StableFixed, Link::Fixed),
    ] {
        let programs: Vec<_> = programs_for(guest)
            .filter(|p| p.toolchain == tool)
            .collect();
        build_stable(root, true, Ramdisk::Desktop, &programs, link, guest)?;
        println!(
            "{} {} executables checked in {}",
            programs.len(),
            guest.name(),
            guest.cargo_dir(link.target_dir()).display()
        );
    }
    Ok(())
}

/// Cross-build every registered std executable, including the test profiles.
/// Inspect the resulting files independently of the host architecture.
pub fn check_std(root: &Path, guest: crate::guest::Guest) -> Result<(), String> {
    let tc = crate::std_toolchain::ensure_for(root, guest)?;
    let std: Vec<&Program> = PROGRAMS
        .iter()
        .filter(|p| p.toolchain == Toolchain::Std)
        .collect();
    let pairs = std_pairs(&std);
    let manifest =
        std::fs::read_to_string(root.join("user-std/Cargo.toml")).map_err(|e| e.to_string())?;
    let libs = crate::std_toolchain::library_packages(&manifest);
    let out = crate::std_toolchain::build(root, &tc, &pairs, &libs, Ramdisk::Desktop)?;
    for (_, bin) in &pairs {
        guest.check_static(&out.join(bin))?;
    }
    println!(
        "{} std executables checked for {}",
        pairs.len(),
        guest.name()
    );
    Ok(())
}

/// The libraries the C program `bin` is linked against ([`NEEDS`]).
fn needs(bin: &str) -> &'static [&'static str] {
    NEEDS
        .iter()
        .find(|(program, _)| *program == bin)
        .map_or(&[], |(_, libraries)| libraries)
}

/// The `(package, bin)` pairs the `std` toolchain builds for `programs`, each once: a program
/// placed twice (the rescue set's second copies in the boot module, KuraFS 6J-6) is built once
/// and copied to both places.
fn std_pairs<'a>(programs: &[&'a Program]) -> Vec<(&'a str, &'a str)> {
    let mut pairs: Vec<(&str, &str)> = programs.iter().map(|p| (p.package, p.bin)).collect();
    pairs.sort_unstable();
    pairs.dedup();
    pairs
}

/// Checks each of `programs`, built into `out` with the `std` toolchain (phase 7.5b Task 3:
/// position-independent, by `user-std.ld`), for the layout the loader and the relocator need
/// ([`crate::pie::check_layout`], pre-flight A5), as [`build_stable`] checks `sumi-rt`'s.
fn check_pie(programs: &[&Program], out: &Path, guest: crate::guest::Guest) -> Result<(), String> {
    for p in programs {
        let path = out.join(p.bin);
        if guest == crate::guest::Guest::Arm {
            guest.check_static(&path)?;
            continue;
        }
        let elf = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        crate::pie::check_layout(&elf).map_err(|e| format!("{} {e}", path.display()))?;
    }
    Ok(())
}

impl Built {
    /// Adds `programs`, built into `out`.
    fn add(&mut self, programs: &[&Program], out: &Path, ktest: bool, ramdisk: Ramdisk) {
        for p in programs {
            if let Some(var) = p.embedded(ktest) {
                self.embedded.push((var, out.join(p.bin)));
            }
            if let Some(path) = p.in_ramdisk(ramdisk) {
                self.ramdisk.push((path, out.join(p.bin)));
            }
            if let Some(path) = p.in_image(ramdisk) {
                self.sys.push((path, out.join(p.bin)));
            }
        }
    }
}

/// How a `no_std` program is linked.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Link {
    /// Position-independent (static-pie, `ET_DYN` with no interpreter), by
    /// `user/sumi-rt/user.ld`: every program but one.
    Pie,
    /// At a fixed address (`ET_EXEC`, `0x400000`), by `user/testprogs/exec.ld`: the test
    /// program the kernel's tests check that such files still run with.
    Fixed,
}

impl Link {
    /// The linker script, from the repository's root.
    fn script(self) -> &'static str {
        match self {
            Link::Pie => "user/sumi-rt/user.ld",
            Link::Fixed => "user/testprogs/exec.ld",
        }
    }

    /// The target directory, from the repository's root: one per kind, since the two are
    /// built from the same sources with different flags.
    fn target_dir(self) -> &'static str {
        match self {
            Link::Pie => "target/user",
            Link::Fixed => "target/user-exec",
        }
    }

    /// The `RUSTFLAGS` of the build, with `script` the linker script's path.
    ///
    /// `x86_64-unknown-none` builds static-pie by default (position-independent code, linked
    /// `-static -pie --no-dynamic-linker -z text`), which is what [`Link::Pie`] wants; its
    /// default code model is the kernel's, so both kinds ask for `small`. `-z
    /// pack-relative-relocs` packs the relative relocations the program applies to itself at
    /// start (`DT_RELR`: 8 bytes for a run of pointers where `DT_RELA` takes 24 each).
    /// [`Link::Fixed`] is what every program was built with before: `-C
    /// relocation-model=static`.
    fn rustflags(self, script: &Path) -> String {
        let script = script.display();
        match self {
            Link::Pie => format!(
                "-C code-model=small -C link-arg=-T{script} -C link-arg=-zpack-relative-relocs"
            ),
            Link::Fixed => {
                format!("-C relocation-model=static -C code-model=small -C link-arg=-T{script}")
            }
        }
    }
}

/// Builds the `no_std` `programs` into `link`'s target directory, linked as `link` says.
///
/// They are built without debuginfo (the workspace release profile has it on), so the kernel
/// image and the ramdisk stay small. Each built file is then checked: a position-independent
/// one for the layout the loader and the relocator need ([`crate::pie::check_layout`],
/// pre-flight A5), a fixed-address one for being one.
fn build_stable(
    root: &Path,
    ktest: bool,
    ramdisk: Ramdisk,
    programs: &[&Program],
    link: Link,
    guest: crate::guest::Guest,
) -> Result<Built, String> {
    let mut built = Built {
        embedded: Vec::new(),
        ramdisk: Vec::new(),
        sys: Vec::new(),
    };
    if programs.is_empty() {
        return Ok(built);
    }
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let mut cmd = Command::new(&cargo);
    let mut flags = link.rustflags(&root.join(link.script()));
    let target = format!("{}-unknown-none", guest.name());
    if guest == crate::guest::Guest::Arm {
        flags.push_str(" -C link-arg=-zmax-page-size=4096");
        if link == Link::Pie {
            // The distributed bare-metal liballoc contains absolute pointers
            // in .rodata. Re-emit its bitcode as PIC rather than permit text relocations.
            flags.push_str(" -C lto=fat -C embed-bitcode=yes -C relocation-model=pic -C link-arg=-pie -C link-arg=-static -C link-arg=--no-dynamic-linker");
        }
    }
    cmd.current_dir(root)
        .env("RUSTFLAGS", flags)
        .env("CARGO_PROFILE_RELEASE_DEBUG", "false")
        .env("CARGO_PROFILE_RELEASE_STRIP", "debuginfo")
        .args(["build", "--target", &target, "--release"])
        .arg("--target-dir")
        .arg(guest.cargo_dir(link.target_dir()));
    if ramdisk == Ramdisk::Desktop && programs.iter().any(|p| p.package == "init") {
        cmd.args(["--features", "init/desktop-tests"]);
    }
    if ramdisk == Ramdisk::Desktop && programs.iter().any(|p| p.package == "virtio-gpu") {
        let feature = if crate::gpu::inject_driver() {
            "virtio-gpu/desktop-tests"
        } else {
            "virtio-gpu/scanout-trace"
        };
        cmd.args(["--features", feature]);
    }
    let mut packages: Vec<&str> = programs.iter().map(|p| p.package).collect();
    packages.sort_unstable();
    packages.dedup();
    for package in packages {
        cmd.args(["-p", package]);
    }
    for p in programs {
        cmd.args(["--bin", p.bin]);
    }
    let status = cmd
        .status()
        .map_err(|e| format!("failed to run {cmd:?}: {e}"))?;
    if !status.success() {
        return Err(format!("{cmd:?} failed with {status}"));
    }
    let out = root
        .join(guest.cargo_dir(link.target_dir()))
        .join(&target)
        .join("release");
    for p in programs {
        let path = out.join(p.bin);
        if guest == crate::guest::Guest::Arm && link == Link::Pie {
            guest.check_static(&path)?;
            continue;
        }
        let elf = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let checked = match link {
            // exec.ld deliberately omits PT_DYNAMIC and in-memory headers.
            // Kind::Fixed checks TCC's distinct static C runtime contract.
            Link::Fixed if guest == crate::guest::Guest::Arm => {
                let image =
                    sumi_elf::parse_headers_for(&elf, elf.len() as u64, sumi_elf::Machine::Aarch64)
                        .map_err(|e| format!("{}: {e}", path.display()))?;
                if image.kind == sumi_elf::ElfKind::Exec && !image.interp {
                    Ok(())
                } else {
                    Err("expected fixed-address Rust fixture".into())
                }
            }
            Link::Pie => crate::pie::check_layout(&elf),
            Link::Fixed => match crate::pie::is_fixed_address(&elf) {
                Ok(true) => Ok(()),
                Ok(false) => Err("is not a fixed-address file (ET_EXEC)".into()),
                Err(e) => Err(e),
            },
        };
        checked.map_err(|e| format!("{} {e}", path.display()))?;
    }
    built.add(programs, &out, ktest, ramdisk);
    Ok(built)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Print Shop and `signal` are test programs of `elements-check`, which builds them itself.
    #[test]
    fn llmfake_probe_and_signal_are_in_no_shipped_image() {
        for program in PROGRAMS.iter().chain([&INPUT, &GPU]) {
            let bin = program.bin;
            // Their checks put them on their own disks.
            assert!(!["Shop", "Probe", "signal"].contains(&bin), "{bin}");
            if program.package == "llmfake" {
                for shipped in [Ramdisk::Normal, Ramdisk::Graphical] {
                    assert_eq!(program.in_image(shipped), None, "{bin} in {shipped:?}");
                    assert_eq!(program.in_ramdisk(shipped), None, "{bin} in {shipped:?}");
                }
            }
        }
    }

    /// The desktop starts it by its name in the boot image ([`image`](crate::image) packs it as
    /// `applications/Kokoro.app`), so no other build has it, and no disk.
    #[test]
    fn kokoro_is_sealed_in_the_graphical_image_only() {
        for ramdisk in RAMDISKS {
            let here = ramdisk == Ramdisk::Graphical;
            assert_eq!(
                boot_bin_names(ramdisk).contains(&"kokoro"),
                here,
                "{ramdisk:?}"
            );
            assert!(!bin_names(ramdisk).contains(&"kokoro"), "{ramdisk:?}");
        }
    }

    #[test]
    fn desktop_has_real_sessions_without_login_probes() {
        for disk in RAMDISKS {
            assert_eq!(boot_bin_names(disk).contains(&"windowhello"), disk == Ramdisk::Terminal);
            assert_eq!(boot_bin_names(disk).contains(&"sumi-shell"), matches!(disk, Ramdisk::Terminal | Ramdisk::Graphical));
            assert_eq!(boot_bin_names(disk).contains(&"suzuri"), matches!(disk, Ramdisk::Terminal | Ramdisk::Graphical));
            for binary in ["windowd", "appd"] {
                assert_eq!(
                    boot_bin_names(disk).contains(&binary),
                    matches!(disk, Ramdisk::Desktop | Ramdisk::Graphical | Ramdisk::Terminal)
                );
            }
            for binary in ["windowtest", "windowprobe", "gallery"] {
                assert_eq!(
                    boot_bin_names(disk).contains(&binary),
                    disk == Ramdisk::Desktop,
                    "{binary}"
                );
            }
        }
        for disk in [Ramdisk::Desktop, Ramdisk::Terminal, Ramdisk::Graphical, Ramdisk::DesktopControl] {
            assert!(boot_bin_names(disk).contains(&"kurafsd"));
            assert!(bin_names(disk).contains(&"fude"));
            assert!(!boot_bin_names(disk).contains(&"checker"));
            assert!(!bin_names(disk).contains(&"sessiontest"));
            assert!(crate::image::holds_c_library(disk, false));
        }
    }

    /// Whether `p` is one of the rescue stage's second copies in the shipped boot module
    /// (KuraFS 6J-6, [`RESCUE_SET`]).
    fn rescue_copy(p: &Program) -> bool {
        matches!(p.place, Some((Where::Boot, _, In::Rescue))) && RESCUE_SET.contains(&p.bin)
    }

    const RAMDISKS: [Ramdisk; 10] = [
        Ramdisk::Graphical,
        Ramdisk::Terminal,
        Ramdisk::Desktop,
        Ramdisk::DesktopControl,
        Ramdisk::Normal,
        Ramdisk::Services,
        Ramdisk::Consoles,
        Ramdisk::Login,
        Ramdisk::Doom,
        Ramdisk::Kura,
    ];

    /// Plan 7e Task 5 (rulings H11, K14, L16), restated for phase 7.7 Task 4: each tool is a
    /// program of its own, a binary of the `tools` package built with the `std` toolchain, at
    /// `/sys/bin/<tool>` (seen as `/bin/<tool>`) in the system image of every build, and in no
    /// ramdisk; and each has a spec, so a completion file.
    #[test]
    fn every_tool_is_a_program_in_every_image() {
        let tools = crate::completions::tools();
        // The boot-resident `kura` of the rescue stage (6J-6) is a second copy, checked by
        // `the_boot_module_holds_the_rescue_set`.
        let programs: Vec<&Program> = PROGRAMS
            .iter()
            .filter(|p| p.package == "tools" && !rescue_copy(p))
            .collect();
        assert_eq!(programs.len(), tools.len());
        for tool in tools {
            let p = programs
                .iter()
                .find(|p| p.bin == tool)
                .unwrap_or_else(|| panic!("{tool}"));
            assert!(p.toolchain == Toolchain::Std && p.embed.is_none(), "{tool}");
            let path = format!("bin/{tool}");
            for ramdisk in [
                Ramdisk::Normal,
                Ramdisk::Services,
                Ramdisk::Consoles,
                Ramdisk::Login,
                Ramdisk::Kura,
            ] {
                assert_eq!(p.in_image(ramdisk), Some(path.as_str()), "{tool}");
                assert_eq!(p.in_ramdisk(ramdisk), None, "{tool}");
            }
        }
    }

    /// What is wrong with `programs` for the trusted `path`: more than one program there, or one
    /// from another toolchain than `Std`, which makes only static programs ([`check_pie`]). A
    /// path outside `bin/` is wrong too, since this does not look there.
    /// Nothing is wrong with a program that does not exist yet.
    fn untrusted(programs: &[Program], path: &str) -> Option<String> {
        let Some(name) = path.strip_prefix("bin/") else {
            return Some(format!("{path} is not in bin/"));
        };
        let named: Vec<&Program> = programs
            .iter()
            .filter(|p| p.bin == name || p.place.is_some_and(|(_, at, _)| at == path))
            .collect();
        match named[..] {
            [] => None,
            [p] if p.toolchain != Toolchain::Std => Some(format!("{path} may be dynamic")),
            [p] if p.in_image(Ramdisk::Graphical) != Some(path) => {
                Some(format!("{name} is not at {path}"))
            }
            [_] => None,
            _ => Some(format!("{path}: {} programs", named.len())),
        }
    }

    #[test]
    fn programs_that_appd_trusts_come_from_the_static_toolchain() {
        for path in crate::pie::TRUSTED {
            assert_eq!(untrusted(PROGRAMS, path), None);
        }
        for bin in ["open", "tell", "security"] {
            assert!(PROGRAMS.iter().any(|p| p.bin == bin), "{bin}");
        }
        // What a new one could do wrong.
        let path = "bin/tell";
        let tell = |toolchain, at| Program {
            package: "tools",
            bin: "tell",
            toolchain,
            embed: None,
            place: Some((Where::Sys, at, In::All)),
        };
        assert_eq!(untrusted(&[tell(Toolchain::Std, path)], path), None);
        for programs in [
            &[tell(Toolchain::C(crate::c::Link::Dynamic), path)][..],
            &[tell(Toolchain::Stable, path)],
            &[tell(Toolchain::Std, "bin/say")],
            &[tell(Toolchain::Std, path), tell(Toolchain::Std, path)],
        ] {
            assert!(untrusted(programs, path).is_some());
        }
        for path in ["tell", "sbin/tell", "/bin/tell"] {
            assert!(untrusted(&[tell(Toolchain::Std, path)], path).is_some());
        }
    }

    /// Phase 7.8 Task 10 (Task 11 adds `a.c`, `b.c`, `ab.c`, `m.c`): every file of
    /// `user/c/tcctest` (the fude-tcc boots' sources, and
    /// `wait.c`, which is `cwait`'s own source) goes into the login image under
    /// `share/test/tcc/`, the bytes as they are, and into the Doom boot's, which is the login
    /// image's; into no other. So do the scripts of `user/testprogs/scripts`, under
    /// `share/test/net/`.
    #[test]
    fn the_test_sources_are_in_the_login_image_only() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let login = test_sources(&root, Ramdisk::Login).unwrap();
        let names = |folder: &str| -> Vec<&str> {
            login
                .iter()
                .filter_map(|(path, _)| path.strip_prefix(folder))
                .collect()
        };
        // The network tools' scripts (phase 11 milestone 4, Task 12).
        assert_eq!(names("share/test/net/"), ["fetch.sh", "nc.sh"]);
        assert_eq!(names("share/test/files/"), ["awk.sh", "mv.sh"]);
        // The authority of `tlsfake`'s certificates (phase 12 part B, Task 6), and no key.
        assert_eq!(names("share/test/tls/"), ["ca.pem"]);
        assert_eq!(
            names("share/test/tcc/"),
            [
                "a.c",
                "ab.c",
                "b.c",
                "bad.c",
                "dl.c",
                "env.c",
                "forty.c",
                "hello.c",
                "m.c",
                "relro.c",
                "relro_libc.c",
                "t.c",
                "tz.c",
                "uset.c",
                "wait.c"
            ]
        );
        for (path, bytes) in &login {
            let name = path.rsplit('/').next().unwrap();
            let from = if path == "share/test/tls/ca.pem" {
                "user-std/sumi-tls/tests/certs/root-a.pem".into()
            } else if path.starts_with("share/test/net/") {
                format!("user/testprogs/scripts/{name}")
            } else if path.starts_with("share/test/files/") {
                format!("user/testprogs/files/{name}")
            } else {
                format!("{TEST_SOURCES}/{name}")
            };
            assert_eq!(bytes, &std::fs::read(root.join(from)).unwrap(), "{path}");
        }
        let wait = &login
            .iter()
            .find(|(p, _)| p.ends_with("/wait.c"))
            .unwrap()
            .1;
        assert_eq!(
            wait,
            &std::fs::read(root.join("user/c/cwait/cwait.c")).unwrap()
        );
        // `bad.c`'s error is on its third line (the fude-tcc boot's `t6` looks for it).
        let bad = &login.iter().find(|(p, _)| p.ends_with("/bad.c")).unwrap().1;
        let third = String::from_utf8_lossy(bad)
            .lines()
            .nth(2)
            .unwrap()
            .to_owned();
        assert_eq!(third, "{ return 0 +; }");
        assert_eq!(test_sources(&root, Ramdisk::Doom).unwrap(), login);
        for which in [
            Ramdisk::Normal,
            Ramdisk::Services,
            Ramdisk::Consoles,
            Ramdisk::Kura,
        ] {
            assert!(test_sources(&root, which).unwrap().is_empty(), "{which:?}");
        }
    }

    /// What `ls /bin` lists: the programs a build's image holds in `bin/`, sorted; and what
    /// `ls /boot/bin` lists: the services and their helpers.
    #[test]
    fn bin_names_are_the_images_programs() {
        let login = bin_names(Ramdisk::Login);
        for name in ["fude", "grep", "ls", "sessiontest", "chello"] {
            assert!(login.contains(&name), "{name}: {login:?}");
        }
        for name in ["checker", "logind", "init", "hello-std"] {
            assert!(!login.contains(&name), "{name}: {login:?}");
        }
        assert!(login.windows(2).all(|w| w[0] < w[1]), "{login:?}");
        let boot = boot_bin_names(Ramdisk::Login);
        for name in ["checker", "kurafsd", "init", "verifytest"] {
            assert!(boot.contains(&name), "{name}: {boot:?}");
        }
        // The second stage's services are in neither `bin/` (phase 10 stage 4, Task 9): in
        // the image's `services/`.
        for name in [
            "accountd", "netd", "dnsd", "llmd", "ramfsd", "logind", "privd",
        ] {
            assert!(!boot.contains(&name) && !login.contains(&name), "{name}");
        }
        for name in ["fude", "ls", "sessiontest", "chello"] {
            assert!(!boot.contains(&name), "{name}: {boot:?}");
        }
        // The services boot's test programs are in no other ramdisk.
        assert!(!boot.contains(&"hello-std"), "{boot:?}");
        assert!(boot_bin_names(Ramdisk::Services).contains(&"hello-std"));
        // The Kura boot's test client is in its ramdisk alone (phase 10 stage 3, Task 8), and
        // `kurafsd` in the ramdisks whose boots serve a pool.
        let kura = boot_bin_names(Ramdisk::Kura);
        assert!(
            kura.contains(&"kurafstest") && kura.contains(&"kurafsd") && kura.contains(&"devd"),
            "{kura:?}"
        );
        assert!(
            !kura.contains(&"selftest") && !kura.contains(&"kuratest"),
            "{kura:?}"
        );
        for other in [
            Ramdisk::Normal,
            Ramdisk::Services,
            Ramdisk::Consoles,
            Ramdisk::Login,
            Ramdisk::Doom,
        ] {
            assert!(!boot_bin_names(other).contains(&"kurafstest"), "{other:?}");
            let pools = other != Ramdisk::Services && other != Ramdisk::Consoles;
            assert_eq!(
                boot_bin_names(other).contains(&"kurafsd"),
                pools,
                "{other:?}"
            );
        }
    }

    /// The names of the programs the `.conf` files of `user/conf` and `user/testconf` start
    /// from `dir` (`program = <dir><name>`: `/boot/bin/` or `/sys/services/`).
    fn conf_programs(dir: &str) -> Vec<String> {
        let prefix = format!("program = {dir}");
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut names = Vec::new();
        for dir in ["user/conf", "user/testconf"] {
            for entry in std::fs::read_dir(root.join(dir)).unwrap() {
                let path = entry.unwrap().path();
                if path.extension().is_none_or(|e| e != "conf") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                for line in text.lines() {
                    if let Some(name) = line.trim().strip_prefix(prefix.as_str()).map(str::trim) {
                        names.push(name.to_string());
                    }
                }
            }
        }
        names.sort();
        names.dedup();
        names
    }

    /// Phase 7.7 Task 4 (the rule for the rename): a program named by a `program = /boot/bin/`
    /// line of any `.conf`, or started by path from a service or a services-boot test program,
    /// stays in the ramdisk (`/boot/bin`); every other program is in the system image
    /// (`/sys/bin`, or `/sys/services` for the second stage's services, phase 10 stage 4), at
    /// the same relative path, and in no ramdisk. A new program that is neither fails here
    /// until it is placed.
    #[test]
    fn no_session_program_in_the_ramdisk() {
        // The programs no `.conf` names that a service or `init` starts by path.
        const HELPERS: [&str; 14] = [
            "windowhello",
            "sumi-shell",
            "suzuri",
            "kokoro",
            "init",
            "supervisor",
            "nsd",
            "nschild",
            "startup_child",
            "std-child",
            "rawcrash",
            "borrowtest",
            "windowprobe", // launched by windowtest on Desktop only
            "gallery",     // unprivileged graphical checks on Desktop only
        ];
        let named = conf_programs("/boot/bin/");
        assert!(named.len() > 15, "{named:?}");
        for p in PROGRAMS.iter().chain([&INPUT, &GPU]) {
            let Some((place, path, _)) = p.place else {
                continue;
            };
            // The rescue stage's second copies (6J-6) are boot programs by their own rule
            // (`the_boot_module_holds_the_rescue_set`); their first copies are still checked.
            if rescue_copy(p) {
                continue;
            }
            // `cother` is in `share/test/` (phase 7.7 Task 9), the second stage's services in
            // `services/` (phase 10 stage 4, Task 9).
            let name = path
                .strip_prefix("bin/")
                .or_else(|| path.strip_prefix("share/test/"))
                .or_else(|| path.strip_prefix("services/"))
                .unwrap();
            let rescue_too = RESCUE_SET.contains(&name) && place == Where::Sys;
            if (named.iter().any(|n| n == name) || HELPERS.contains(&name)) && !rescue_too {
                assert_eq!(place, Where::Boot, "{name} is a service or its helper");
                continue;
            }
            assert_eq!(place, Where::Sys, "{name} is a session program");
            for ramdisk in RAMDISKS {
                assert_eq!(p.in_ramdisk(ramdisk), None, "{name} in {ramdisk:?}");
            }
        }
        // Every program a `.conf` names is a ramdisk program of some build.
        for name in &named {
            let path = format!("bin/{name}");
            let p = PROGRAMS
                .iter()
                .chain([&INPUT, &GPU])
                .find(|p| matches!(p.place, Some((_, at, _)) if at == path))
                .unwrap_or_else(|| panic!("{name}: no program"));
            assert!(matches!(p.place, Some((Where::Boot, _, _))), "{name}");
        }
        // And every program a `.conf` names in `/sys/services` (the second stages, phase 10
        // stage 4, Task 9) is a program of the system image there.
        let services = conf_programs("/sys/services/");
        assert_eq!(
            services,
            [
                "accountd", "dnsd", "llmd", "llmfake", "logind", "netd", "privd", "ramfsd",
                "tlsfake"
            ]
        );
        for name in &services {
            let path = format!("services/{name}");
            assert!(
                PROGRAMS
                    .iter()
                    .any(|p| matches!(p.place, Some((Where::Sys, at, _)) if at == path)),
                "{name}: no program at {path}"
            );
        }
        // Each is in the image of every build that holds it, and the images people log in to
        // hold Fude and the tools.
        for ramdisk in RAMDISKS {
            for p in PROGRAMS.iter().filter(|p| p.in_image(ramdisk).is_some()) {
                assert_eq!(p.in_ramdisk(ramdisk), None, "{}", p.bin);
            }
        }
    }

    /// Phase 10 stage 4, Task 9 (R94): the shipped boot module holds the early set alone,
    /// `init`, `nsd`, `supervisor`, the device manager and its drivers, `clockd`, `dispd`,
    /// `consoled` and `kurafsd`; the second stage's services start from `/sys`. Exactly these
    /// twelve: ten since Task 10 retired the system image's file service, the network card's
    /// driver since phase 11, and `clockd` since phase 12.
    #[test]
    fn boot_module_is_the_early_set() {
        // Since KuraFS 6J-6 the rescue set too (`the_boot_module_holds_the_rescue_set`).
        let mut early = vec![
            "init",
            "nsd",
            "supervisor",
            "devd",
            "i8042",
            "rtc",
            "virtio-blk",
            "virtio-net",
            "clockd",
            "dispd",
            "consoled",
            "kurafsd",
        ];
        early.extend(RESCUE_SET);
        early.sort_unstable();
        let mut arm_early = early.clone();
        arm_early.retain(|name| *name != "i8042");
        arm_early.push("virtio-input");
        arm_early.sort_unstable();
        assert_eq!(
            names_in_bin(
                programs_for(crate::guest::Guest::Arm)
                    .filter_map(|p| p.in_ramdisk(Ramdisk::Normal))
            ),
            arm_early
        );
        assert_eq!(boot_bin_names(Ramdisk::Normal), early);
    }

    /// The ARM boot check packs its boot module from a list of its own ([`arm_boot_programs`]),
    /// not from the catalogue's places: that list holds every program its first stage starts.
    #[test]
    fn the_arm_boot_check_holds_its_first_stage() {
        let config = include_str!("../../user/testconf/arm-boot-services.conf");
        let named: Vec<&str> = config
            .lines()
            .filter_map(|l| l.trim().strip_prefix("program = /boot/bin/"))
            .collect();
        assert!(named.contains(&"devd") && named.contains(&"kurafsd"));
        for name in named {
            assert!(
                ARM_BOOT_STABLE.contains(&name) || ARM_BOOT_STD.iter().any(|p| p.1 == name),
                "{name}"
            );
        }
    }

    /// KuraFS 6J-6: the shipped build's `std` programs (both architectures) are built once each,
    /// though some are placed twice (in `sys` and in the boot module). The pairs
    /// are unique, hold every `std` program of the build, and nothing else.
    #[test]
    fn a_program_placed_twice_is_built_once() {
        for guest in [crate::guest::Guest::X86, crate::guest::Guest::Arm] {
            let std: Vec<&Program> = programs_for(guest)
                .filter(|p| p.toolchain == Toolchain::Std)
                .filter(|p| {
                    p.in_ramdisk(Ramdisk::Normal).is_some() || p.in_image(Ramdisk::Normal).is_some()
                })
                .collect();
            let pairs = std_pairs(&std);
            let mut unique = pairs.clone();
            unique.dedup();
            assert_eq!(pairs, unique, "{guest:?}");
            for twice in [
                ("ramfsd", "ramfsd"),
                ("tools", "kura"),
                ("tools", "ls"),
                ("tools", "cat"),
            ] {
                assert_eq!(
                    std.iter().filter(|p| (p.package, p.bin) == twice).count(),
                    2
                );
                assert_eq!(
                    pairs.iter().filter(|&&p| p == twice).count(),
                    1,
                    "{twice:?}"
                );
            }
            for p in &std {
                assert!(pairs.contains(&(p.package, p.bin)), "{}", p.bin);
            }
            assert!(
                pairs.contains(&("rescued", "rescued")) && pairs.contains(&("rescue", "rescue"))
            );
        }
    }

    /// The Browse screen suggests `ls /pool/etc`. Fude runs with /boot/bin
    /// alone on PATH. Ensure the listing and file reader both work without
    /// mounting the installed system or copying them onto unrelated images.
    #[test]
    fn recovery_shell_has_the_public_browsing_tools() {
        for guest in [crate::guest::Guest::X86, crate::guest::Guest::Arm] {
            for profile in RAMDISKS {
                for tool in ["bin/ls", "bin/cat"] {
                    let copies = programs_for(guest)
                        .filter_map(|program| program.in_ramdisk(profile))
                        .filter(|&path| path == tool)
                        .count();
                    assert_eq!(
                        copies,
                        usize::from(matches!(profile, Ramdisk::Normal | Ramdisk::Graphical)),
                        "{guest:?} {profile:?} {tool}"
                    );
                }
            }
        }
    }

    /// KuraFS 6J-6 (recovery contract "Entry and trust"; owner ruling Q7): the shipped boot
    /// module holds the early set and the rescue set, Fude, `kura`, `ls`, `cat`, the menu (`rescue`),
    /// `rescued` and `ramfsd`, on both architectures. The graphical image carries the same
    /// independent copies beside its desktop services. Every program the
    /// rescue stage names below `/boot/bin/`, and every program `rescued` starts, is there.
    #[test]
    fn the_boot_module_holds_the_rescue_set() {
        assert_eq!(
            RESCUE_SET,
            [
                "account-check",
                "cat",
                "fude",
                "kura",
                "ls",
                "ramfsd",
                "rescue",
                "rescued"
            ]
        );
        let early = [
            // Phase 12: rescue keeps the first stage's clock service.
            "clockd",
            "consoled",
            "devd",
            "dispd",
            "init",
            "kurafsd",
            "nsd",
            "rtc",
            "supervisor",
            "virtio-blk",
            // Phase 11: the network card's driver.
            "virtio-net",
        ];
        for guest in [crate::guest::Guest::X86, crate::guest::Guest::Arm] {
            let mut want: Vec<&str> = early.iter().chain(&RESCUE_SET).copied().collect();
            want.push(if guest == crate::guest::Guest::Arm {
                "virtio-input"
            } else {
                "i8042"
            });
            want.sort_unstable();
            let got =
                names_in_bin(programs_for(guest).filter_map(|p| p.in_ramdisk(Ramdisk::Normal)));
            assert_eq!(got, want, "{guest:?}");
        }
        let copies: Vec<&Program> = PROGRAMS.iter().filter(|p| rescue_copy(p)).collect();
        assert_eq!(copies.len(), RESCUE_SET.len());
        for p in &copies {
            assert_eq!(
                p.in_ramdisk(Ramdisk::Normal),
                Some(format!("bin/{}", p.bin).as_str())
            );
            for other in RAMDISKS.into_iter().filter(|&r| r != Ramdisk::Normal) {
                let expected = (other == Ramdisk::Graphical).then(|| format!("bin/{}", p.bin));
                assert_eq!(
                    p.in_ramdisk(other),
                    expected.as_deref(),
                    "{} in {other:?}",
                    p.bin
                );
            }
            for ramdisk in RAMDISKS {
                assert_eq!(p.in_image(ramdisk), None, "{}", p.bin);
            }
        }
        // The first copies stay where a normal start finds them.
        for (bin, path) in [
            ("cat", "bin/cat"),
            ("fude", "bin/fude"),
            ("kura", "bin/kura"),
            ("ls", "bin/ls"),
            ("ramfsd", "services/ramfsd"),
        ] {
            assert!(
                PROGRAMS
                    .iter()
                    .any(|p| p.bin == bin && p.in_image(Ramdisk::Normal) == Some(path)),
                "{bin}"
            );
        }
        // What the rescue stage starts, and what `rescued` starts by path.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let rescue = std::fs::read_to_string(root.join("user/conf/rescue.conf")).unwrap();
        let boot = boot_bin_names(Ramdisk::Normal);
        let named: Vec<&str> = rescue
            .lines()
            .filter_map(|l| l.trim().strip_prefix("program = /boot/bin/"))
            .collect();
        assert_eq!(
            named,
            ["kurafsd", "ramfsd", "rescued", "consoled", "account-check"]
        );
        for name in named.iter().chain(&["fude", "rescue"]) {
            assert!(boot.contains(name), "{name}: {boot:?}");
        }
        // Both boot profiles must work even when no installed program can run.
        for ramdisk in RAMDISKS {
            let staged = crate::image::config_files(ramdisk, false)
                .iter()
                .any(|(at, _)| *at == "etc/rescue.conf");
            assert_eq!(
                staged,
                matches!(ramdisk, Ramdisk::Normal | Ramdisk::Graphical),
                "{ramdisk:?}"
            );
        }
    }

    /// Phase 10 stage 4, Task 9: the second stage's services are programs of the normal
    /// image's `sys`, at `services/NAME`, mode 0755, and in no ramdisk; the login and Doom
    /// images hold them there too.
    #[test]
    fn services_live_in_sys() {
        for name in [
            "accountd", "netd", "dnsd", "llmd", "ramfsd", "logind", "privd",
        ] {
            let path = format!("services/{name}");
            let p = PROGRAMS.iter().find(|p| p.bin == name).unwrap();
            for ramdisk in [Ramdisk::Normal, Ramdisk::Login, Ramdisk::Doom] {
                assert_eq!(p.in_image(ramdisk), Some(path.as_str()), "{ramdisk:?}");
            }
            for ramdisk in RAMDISKS {
                assert_eq!(p.in_ramdisk(ramdisk), None, "{name} in {ramdisk:?}");
            }
            assert_eq!(crate::image::program_mode(&path), 0o755, "{path}");
            assert!(!bin_names(Ramdisk::Normal).contains(&name), "{name}");
        }
    }

    /// Phase 12 part B, Task 6: `tlsfake`, which has a test certificate for this machine and its
    /// key in it, is in the login image and the Doom boot's alone. It is in their `sys` and no
    /// ramdisk: it is large, and a ramdisk's pages are the machine's for good.
    #[test]
    fn the_test_https_server_is_in_the_login_image_only() {
        let p = PROGRAMS.iter().find(|p| p.bin == "tlsfake").unwrap();
        assert!(p.embed.is_none());
        for ramdisk in RAMDISKS {
            let login = matches!(ramdisk, Ramdisk::Login | Ramdisk::Doom);
            let path = login.then_some("services/tlsfake");
            assert_eq!(p.in_image(ramdisk), path, "{ramdisk:?}");
            assert_eq!(p.in_ramdisk(ramdisk), None, "{ramdisk:?}");
        }
    }

    /// The assistant's round 1: `llmfake`, the language model of the guest checks, is in the
    /// login image and the Doom boot's alone, in their `sys` as `tlsfake` is: nothing that a person
    /// asks on another image can reach a model that is none. So is `asktest`, which a person types.
    #[test]
    fn llmfake_is_in_the_login_image_only() {
        for (name, place) in [("llmfake", "services/llmfake"), ("asktest", "bin/asktest")] {
            let p = PROGRAMS.iter().find(|p| p.bin == name).expect(name);
            assert!(p.embed.is_none());
            for ramdisk in RAMDISKS {
                let login = matches!(ramdisk, Ramdisk::Login | Ramdisk::Doom);
                assert_eq!(p.in_image(ramdisk), login.then_some(place), "{ramdisk:?}");
                assert_eq!(p.in_ramdisk(ramdisk), None, "{ramdisk:?}");
            }
        }
    }

    /// Plan 7.5 Task 2 (ruling 75-L10) and phase 7.5b Task 4: the C test programs (`awk` is no
    /// test: [`awk_in_every_image`]), `chello` (the
    /// first, built from `user/c/hello`), `cstack` (`user/c/cstack`) and `cterm` (and, since
    /// phase 7.8, `cwait`), are in the login image only (the fude boots run them), in its system image since phase 7.7. The
    /// dynamic `chello` was in the shipped image too (ruling 77-final-I1) until that image
    /// stopped carrying example programs ([`the_shipped_image_holds_no_example_program`]).
    #[test]
    fn the_c_programs_are_in_the_login_image() {
        let c: Vec<&Program> = PROGRAMS
            .iter()
            .filter(|p| matches!(p.toolchain, Toolchain::C(_)) && p.bin != "awk")
            .collect();
        let found: Vec<(&str, &str)> = c.iter().map(|p| (p.package, p.bin)).collect();
        assert_eq!(
            found,
            [
                ("user/c/hello", "chello"),
                ("user/c/hello", "chello-static"),
                ("user/c/cstack", "cstack"),
                ("user/c/cterm", "cterm"),
                ("user/c/cgreet", "cgreet"),
                ("user/c/cwait", "cwait"),
                ("user/c/cfake", "cfake"),
                ("user/c/cother", "cother"),
                ("user/c/ccat3", "ccat3")
            ]
        );
        for p in c {
            assert!(p.embed.is_none());
            // `cother` is the one that is not in `bin/`: it names a linker Sumi does not
            // have, so it lies where the image's checks of `bin/` do not look.
            let path = if p.bin == "cother" {
                "share/test/cother".to_string()
            } else {
                format!("bin/{}", p.bin)
            };
            assert_eq!(p.in_image(Ramdisk::Login), Some(path.as_str()));
            for other in RAMDISKS {
                assert_eq!(p.in_ramdisk(other), None);
            }
            for other in [
                Ramdisk::Normal,
                Ramdisk::Services,
                Ramdisk::Consoles,
                Ramdisk::Kura,
            ] {
                assert_eq!(p.in_image(other), None, "{} in {other:?}", p.bin);
            }
        }
    }

    /// The shipped image carries no example or test program: not the demos `devdemo` and
    /// `cores` nor the `echo` service they talk to (the services boot's ramdisk alone holds
    /// them, and its configuration starts them), and no C program but `awk` (`chello`, which
    /// ruling 77-final-I1 had put there, is in the login image only). It still holds the C library
    /// and the compiler; and every image that holds a dynamic C program holds the C library it
    /// runs on (the kernel's test build, which starts nothing from its image, holds the
    /// shipped image's programs without it).
    #[test]
    fn the_shipped_image_holds_no_example_program() {
        for name in ["echo", "devdemo", "cores"] {
            for ramdisk in RAMDISKS {
                assert_eq!(
                    boot_bin_names(ramdisk).contains(&name),
                    ramdisk == Ramdisk::Services,
                    "{name} in {ramdisk:?}"
                );
            }
        }
        assert!(!bin_names(Ramdisk::Normal).contains(&"chello"));
        let c = |ramdisk| -> Vec<&str> {
            PROGRAMS
                .iter()
                .filter(|p| matches!(p.toolchain, Toolchain::C(_)))
                .filter_map(|p| p.in_image(ramdisk))
                .collect()
        };
        assert_eq!(c(Ramdisk::Normal), ["bin/awk"]);
        assert!(crate::image::holds_c_library(Ramdisk::Normal, false));
        let dynamic = |ramdisk| -> Vec<&str> {
            PROGRAMS
                .iter()
                .filter(|p| p.toolchain == Toolchain::C(crate::c::Link::Dynamic))
                .filter_map(|p| p.in_image(ramdisk))
                .collect()
        };
        // `chello` needs no library but the C library.
        assert!(needs("chello").is_empty());
        for ramdisk in RAMDISKS {
            assert!(
                dynamic(ramdisk).is_empty() || crate::image::holds_c_library(ramdisk, false),
                "{ramdisk:?} holds a dynamic program and no libc.so"
            );
        }
        assert!(dynamic(Ramdisk::Services).is_empty() && dynamic(Ramdisk::Consoles).is_empty());
    }

    /// Every program the configurations of a build's ramdisk start (`program = /boot/bin/X` in
    /// its `etc/services.conf` and `etc/drivers.conf`, and in its second stage, phase 10 stage
    /// 4) is in that ramdisk: a program moved out of a ramdisk (as the demos left the shipped
    /// one) takes its configuration's services with it. Every program its second stage starts
    /// from `/sys/services/X` (Task 9) is in its image's `services/`.
    #[test]
    fn each_ramdisk_holds_what_its_configuration_starts() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for ramdisk in RAMDISKS {
            let held = boot_bin_names(ramdisk);
            let in_image: Vec<&str> = PROGRAMS
                .iter()
                .filter_map(|p| p.in_image(ramdisk))
                .collect();
            let sources = crate::image::config_files(ramdisk, false)
                .into_iter()
                .filter(|(path, _)| *path == "etc/services.conf" || *path == "etc/drivers.conf")
                .map(|(_, src)| src)
                .chain(crate::image::system_config(ramdisk));
            for src in sources {
                let text = std::fs::read_to_string(root.join(src)).unwrap();
                let text = crate::image::service_text(src, &text, ramdisk);
                for line in text.lines() {
                    let line = line.trim();
                    if let Some(name) = line.strip_prefix("program = /boot/bin/") {
                        assert!(
                            held.contains(&name.trim()),
                            "{ramdisk:?}: {src} starts {name}"
                        );
                    }
                    if let Some(name) = line.strip_prefix("program = /sys/services/") {
                        let path = format!("services/{}", name.trim());
                        assert!(
                            in_image.contains(&path.as_str()),
                            "{ramdisk:?}: {src} starts {path}"
                        );
                    }
                }
            }
        }
    }

    /// Phase 7.7 Task 9: a C program links dynamic unless it says static. The programs that
    /// say so are listed here, by name; each of the others (`chello`, `cstack`, `cterm`,
    /// `cgreet`, `cwait`, `cfake`, `cother`, `ccat3`, `awk`) is dynamic, and so is any C program added later. (Doom, which is no
    /// entry of [`PROGRAMS`], is static: `doom::LINK`.)
    #[test]
    fn c_programs_are_dynamic_by_default() {
        const STATIC: [&str; 1] = ["chello-static"];
        for p in PROGRAMS {
            let Toolchain::C(link) = p.toolchain else {
                continue;
            };
            let want = if STATIC.contains(&p.bin) {
                crate::c::Link::Static
            } else {
                crate::c::Link::Dynamic
            };
            assert_eq!(link, want, "{}", p.bin);
        }
        let dynamic: Vec<&str> = PROGRAMS
            .iter()
            .filter(|p| p.toolchain == Toolchain::C(crate::c::Link::Dynamic))
            .map(|p| p.bin)
            .collect();
        assert_eq!(
            dynamic,
            [
                "chello", "cstack", "cterm", "cgreet", "cwait", "cfake", "cother", "ccat3", "awk"
            ]
        );
        // `cother` is not in `bin/`, so the program names `ls /bin` lists do not hold it.
        assert!(!bin_names(Ramdisk::Login).contains(&"cother"));
        assert!(bin_names(Ramdisk::Login).contains(&"cterm"));
    }

    /// Phase 7.7 Task 7: the test libraries are in the login image only, under `lib/` (where
    /// musl's linker looks) or a folder below it (where it looks only when told), and never
    /// in `bin/`; each has sources; and a program is linked only against libraries its
    /// own images hold, and only if it is dynamic.
    #[test]
    fn the_libraries_are_in_the_login_image() {
        let places: Vec<&str> = LIBRARIES.iter().map(|l| l.place).collect();
        assert_eq!(
            places,
            [
                "lib/libgreet.so",
                "lib/second/libgreet.so",
                "lib/libshout.so"
            ]
        );
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        for l in LIBRARIES {
            assert!(
                l.place.starts_with("lib/") && l.place.ends_with(".so"),
                "{}",
                l.place
            );
            for ramdisk in RAMDISKS {
                let login = matches!(ramdisk, Ramdisk::Login | Ramdisk::Doom);
                assert_eq!(l.holds.holds(ramdisk), login, "{} {ramdisk:?}", l.place);
            }
            let sources = crate::c::sources(&root.join(l.package)).unwrap();
            assert!(!sources.is_empty(), "{}", l.package);
        }
        // The two builds of one source differ by a flag.
        assert_eq!(LIBRARIES[0].package, LIBRARIES[1].package);
        assert_ne!(LIBRARIES[0].flags, LIBRARIES[1].flags);
        // No library's path is a program's, and none is the C library's.
        for l in LIBRARIES {
            assert!(
                PROGRAMS
                    .iter()
                    .all(|p| p.place.map(|(_, path, _)| path) != Some(l.place))
            );
            assert!(!l.place.ends_with("libc.so") && !l.place.contains("ld-musl"));
        }
        assert_eq!(needs("cgreet"), ["lib/libgreet.so"]);
        assert!(needs("chello").is_empty() && needs("fude").is_empty());
        for (program, libraries) in NEEDS {
            let p = PROGRAMS
                .iter()
                .find(|p| p.bin == *program)
                .unwrap_or_else(|| panic!("{program} is no program"));
            assert!(
                p.toolchain == Toolchain::C(crate::c::Link::Dynamic),
                "{program}"
            );
            for place in *libraries {
                let l = LIBRARIES
                    .iter()
                    .find(|l| l.place == *place)
                    .unwrap_or_else(|| panic!("{place} is no library"));
                for ramdisk in RAMDISKS {
                    assert!(
                        p.in_image(ramdisk).is_none() || l.holds.holds(ramdisk),
                        "{program} without {place} in {ramdisk:?}"
                    );
                }
            }
        }
    }

    /// Plan 7.5 Task 3 (ruling 75-L11, invariant T6): Doom goes into the Doom boot's image and
    /// local console and graphical builds, and nowhere else. the Doom boot's image holds every
    /// program the login boot's does (its script logs in as the login boot's does).
    #[test]
    fn doom_only_in_local_images() {
        assert!(doom_in(Ramdisk::Doom, false) && doom_in(Ramdisk::Doom, true));
        for local in [Ramdisk::Normal, Ramdisk::Graphical] {
            assert!(doom_in(local, true));
            assert!(!doom_in(local, false));
        }
        for other in [
            Ramdisk::Services,
            Ramdisk::Consoles,
            Ramdisk::Login,
            Ramdisk::Desktop,
            Ramdisk::DesktopControl,
            Ramdisk::Terminal,
            Ramdisk::Kura,
        ] {
            assert!(!doom_in(other, true) && !doom_in(other, false), "{other:?}");
        }
        for p in PROGRAMS {
            assert_eq!(
                p.in_ramdisk(Ramdisk::Login),
                p.in_ramdisk(Ramdisk::Doom),
                "{}",
                p.bin
            );
            assert_eq!(
                p.in_image(Ramdisk::Login),
                p.in_image(Ramdisk::Doom),
                "{}",
                p.bin
            );
        }
        assert_eq!(bin_names(Ramdisk::Doom), bin_names(Ramdisk::Login));
        assert_eq!(
            boot_bin_names(Ramdisk::Doom),
            boot_bin_names(Ramdisk::Login)
        );
    }

    /// Plan 7e Task 2, restated for phase 7.7 Task 4: Fude is `/sys/bin/fude` (`/bin/fude`)
    /// in the system images of the builds people log in to (the shipped one, whose owner's
    /// shell it is, and the login image the login and fude boots run), built from `fude/`
    /// with the `std` toolchain, and in no ramdisk; the services and consoles boots never
    /// start it.
    #[test]
    fn fude_is_in_the_images_people_log_in_to() {
        // Its second copy, the recovery shell in the shipped boot module (6J-6), is checked by
        // `the_boot_module_holds_the_rescue_set`.
        let fude: Vec<&Program> = PROGRAMS
            .iter()
            .filter(|p| p.package == "fude" && !rescue_copy(p))
            .collect();
        assert_eq!(fude.len(), 1);
        let fude = fude[0];
        assert!(fude.bin == "fude" && fude.toolchain == Toolchain::Fude && fude.embed.is_none());
        assert_eq!(fude.in_image(Ramdisk::Normal), Some("bin/fude"));
        assert_eq!(fude.in_image(Ramdisk::Login), Some("bin/fude"));
        assert_eq!(fude.in_image(Ramdisk::Doom), Some("bin/fude"));
        assert_eq!(fude.in_image(Ramdisk::Services), None);
        assert_eq!(fude.in_image(Ramdisk::Consoles), None);
        for ramdisk in RAMDISKS {
            assert_eq!(fude.in_ramdisk(ramdisk), None, "{ramdisk:?}");
        }
    }

    /// Phase 7.6 (kibi) Task 3: kibi, the default text editor, is `/sys/bin/kibi` in every
    /// system image that holds Fude, built from `third_party/kibi` with its own toolchain
    /// entry, and in no ramdisk.
    #[test]
    fn kibi_in_every_image() {
        let kibi: Vec<&Program> = PROGRAMS.iter().filter(|p| p.package == "kibi").collect();
        assert_eq!(kibi.len(), 1);
        let kibi = kibi[0];
        assert!(kibi.bin == "kibi" && kibi.toolchain == Toolchain::Kibi && kibi.embed.is_none());
        let fude = PROGRAMS.iter().find(|p| p.package == "fude").unwrap();
        for ramdisk in RAMDISKS {
            let expected = fude.in_image(ramdisk).map(|_| "bin/kibi");
            assert_eq!(kibi.in_image(ramdisk), expected, "{ramdisk:?}");
            assert_eq!(kibi.in_ramdisk(ramdisk), None, "{ramdisk:?}");
        }
        assert_eq!(kibi.in_image(Ramdisk::Normal), Some("bin/kibi"));
    }

    /// `awk` is `/sys/bin/awk` in every system image that holds Fude, and in no ramdisk.
    #[test]
    fn awk_in_every_image() {
        let awk: Vec<&Program> = PROGRAMS.iter().filter(|p| p.bin == "awk").collect();
        assert_eq!(awk.len(), 1);
        let fude = PROGRAMS.iter().find(|p| p.package == "fude").unwrap();
        for ramdisk in RAMDISKS {
            let expected = fude.in_image(ramdisk).map(|_| "bin/awk");
            assert_eq!(awk[0].in_image(ramdisk), expected, "{ramdisk:?}");
            assert_eq!(awk[0].in_ramdisk(ramdisk), None, "{ramdisk:?}");
        }
        assert_eq!(awk[0].in_image(Ramdisk::Normal), Some("bin/awk"));
    }
}
