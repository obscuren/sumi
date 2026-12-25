// The command lines of Sumi's tools (plan 7e Task 5): one `sumi_args::Spec` a tool. Each tool
// parses its arguments with its spec, and xtask writes Fude's completion file for each from
// the same spec (`xtask/src/completions.rs` includes this file, ruling L16), so this file names
// only `sumi_args` items, by full path, and has no inner doc comments.

/// `ls`.
pub const LS: sumi_args::Spec = sumi_args::Spec {
    name: "ls",
    about: "List each FILE, or the entries of each folder (the current folder if none).",
    flags: &[
        sumi_args::Flag {
            short: Some('a'),
            long: "all",
            value: None,
            about: "show names that start with .",
        },
        sumi_args::Flag {
            short: Some('l'),
            long: "",
            value: None,
            about: "long listing: mode, owner, group, size, time",
        },
        sumi_args::Flag {
            short: Some('1'),
            long: "",
            value: None,
            about: "one name a line",
        },
        sumi_args::Flag {
            short: Some('d'),
            long: "directory",
            value: None,
            about: "list folders themselves, not their entries",
        },
        sumi_args::Flag {
            short: Some('F'),
            long: "classify",
            value: None,
            about: "mark each name's kind: / * = @ |",
        },
        sumi_args::Flag {
            short: None,
            long: "color",
            value: Some("WHEN"),
            about: "colour names by kind: auto, always or never",
        },
    ],
    operands: "[FILE]...",
    commands: &[],
    number_flag: None,
};

/// `cat`.
pub const CAT: sumi_args::Spec = sumi_args::Spec {
    name: "cat",
    about: "Write each FILE (standard input for none or -) to standard output.",
    flags: &[],
    operands: "[FILE]...",
    commands: &[],
    number_flag: None,
};

/// `head`.
pub const HEAD: sumi_args::Spec = sumi_args::Spec {
    name: "head",
    about: "Write the first 10 lines of each FILE (standard input for none or -).",
    flags: &[
        sumi_args::Flag {
            short: Some('n'),
            long: "lines",
            value: Some("NUM"),
            about: "the first NUM lines",
        },
        sumi_args::Flag {
            short: Some('c'),
            long: "bytes",
            value: Some("NUM"),
            about: "the first NUM bytes",
        },
    ],
    operands: "[FILE]...",
    commands: &[],
    number_flag: Some("lines"),
};

/// `tail`.
pub const TAIL: sumi_args::Spec = sumi_args::Spec {
    name: "tail",
    about: "Write the last 10 lines of each FILE (standard input for none or -).",
    flags: &[
        sumi_args::Flag {
            short: Some('n'),
            long: "lines",
            value: Some("NUM"),
            about: "the last NUM lines, or from line +NUM on",
        },
        sumi_args::Flag {
            short: Some('c'),
            long: "bytes",
            value: Some("NUM"),
            about: "the last NUM bytes, or from byte +NUM on",
        },
    ],
    operands: "[FILE]...",
    commands: &[],
    number_flag: Some("lines"),
};

/// `wc`.
pub const WC: sumi_args::Spec = sumi_args::Spec {
    name: "wc",
    about: "Count the lines, words and bytes of each FILE (standard input for none or -).",
    flags: &[
        sumi_args::Flag {
            short: Some('l'),
            long: "lines",
            value: None,
            about: "count lines",
        },
        sumi_args::Flag {
            short: Some('w'),
            long: "words",
            value: None,
            about: "count words",
        },
        sumi_args::Flag {
            short: Some('c'),
            long: "bytes",
            value: None,
            about: "count bytes",
        },
    ],
    operands: "[FILE]...",
    commands: &[],
    number_flag: None,
};

/// `grep`.
pub const GREP: sumi_args::Spec = sumi_args::Spec {
    name: "grep",
    about: "Write the lines of each FILE (standard input for none or -) that match PATTERN.",
    flags: &[
        sumi_args::Flag {
            short: Some('i'),
            long: "ignore-case",
            value: None,
            about: "ignore case",
        },
        sumi_args::Flag {
            short: Some('v'),
            long: "invert-match",
            value: None,
            about: "the lines that do not match",
        },
        sumi_args::Flag {
            short: Some('n'),
            long: "line-number",
            value: None,
            about: "number the lines",
        },
        sumi_args::Flag {
            short: Some('c'),
            long: "count",
            value: None,
            about: "count the lines instead",
        },
        sumi_args::Flag {
            short: Some('E'),
            long: "extended-regexp",
            value: None,
            about: "PATTERN is an extended regular expression",
        },
        sumi_args::Flag {
            short: Some('F'),
            long: "fixed-strings",
            value: None,
            about: "PATTERN is plain text",
        },
        sumi_args::Flag {
            short: Some('r'),
            long: "recursive",
            value: None,
            about: "search folders and everything in them",
        },
        sumi_args::Flag {
            short: Some('q'),
            long: "quiet",
            value: None,
            about: "write nothing; the exit status says if a line matched",
        },
    ],
    operands: "PATTERN [FILE]...",
    commands: &[],
    number_flag: None,
};

/// `sort`.
pub const SORT: sumi_args::Spec = sumi_args::Spec {
    name: "sort",
    about: "Write the lines of all FILEs (standard input for none or -) in order.",
    flags: &[
        sumi_args::Flag {
            short: Some('r'),
            long: "reverse",
            value: None,
            about: "reverse the order",
        },
        sumi_args::Flag {
            short: Some('n'),
            long: "numeric-sort",
            value: None,
            about: "compare by the number at the start",
        },
        sumi_args::Flag {
            short: Some('u'),
            long: "unique",
            value: None,
            about: "only the first of equal lines",
        },
        sumi_args::Flag {
            short: Some('k'),
            long: "key",
            value: Some("N[,M]"),
            about: "compare by fields N to M (to the end if no M)",
        },
    ],
    operands: "[FILE]...",
    commands: &[],
    number_flag: None,
};

/// `uniq`.
pub const UNIQ: sumi_args::Spec = sumi_args::Spec {
    name: "uniq",
    about: "Write INPUT (standard input for none or -) to OUTPUT without repeated lines.",
    flags: &[
        sumi_args::Flag {
            short: Some('c'),
            long: "count",
            value: None,
            about: "prefix each line with how often it came",
        },
        sumi_args::Flag {
            short: Some('d'),
            long: "repeated",
            value: None,
            about: "only lines that repeat",
        },
    ],
    operands: "[INPUT [OUTPUT]]",
    commands: &[],
    number_flag: None,
};

/// `cut`.
pub const CUT: sumi_args::Spec = sumi_args::Spec {
    name: "cut",
    about: "Write parts of each line of each FILE (standard input for none or -).",
    flags: &[
        sumi_args::Flag {
            short: Some('d'),
            long: "delimiter",
            value: Some("DELIM"),
            about: "fields end at DELIM, not a tab",
        },
        sumi_args::Flag {
            short: Some('f'),
            long: "fields",
            value: Some("LIST"),
            about: "these fields (1,3 or 2-4 or 3-)",
        },
        sumi_args::Flag {
            short: Some('c'),
            long: "characters",
            value: Some("LIST"),
            about: "these characters (1,3 or 2-4 or 3-)",
        },
    ],
    operands: "[FILE]...",
    commands: &[],
    number_flag: None,
};

/// `tr`.
pub const TR: sumi_args::Spec = sumi_args::Spec {
    name: "tr",
    about: "Copy standard input to standard output, changing SET1's bytes to SET2's.",
    flags: &[
        sumi_args::Flag {
            short: Some('d'),
            long: "delete",
            value: None,
            about: "delete SET1's bytes",
        },
        sumi_args::Flag {
            short: Some('s'),
            long: "squeeze-repeats",
            value: None,
            about: "write a run of the last SET's bytes once",
        },
    ],
    operands: "SET1 [SET2]",
    commands: &[],
    number_flag: None,
};

/// `tee`.
pub const TEE: sumi_args::Spec = sumi_args::Spec {
    name: "tee",
    about: "Copy standard input to standard output and to each FILE.",
    flags: &[sumi_args::Flag {
        short: Some('a'),
        long: "append",
        value: None,
        about: "add to the FILEs, do not replace them",
    }],
    operands: "[FILE]...",
    commands: &[],
    number_flag: None,
};

/// `mkdir`.
pub const MKDIR: sumi_args::Spec = sumi_args::Spec {
    name: "mkdir",
    about: "Make each folder.",
    flags: &[
        sumi_args::Flag {
            short: Some('p'),
            long: "parents",
            value: None,
            about: "make missing parents; no error if it exists",
        },
        sumi_args::Flag {
            short: Some('m'),
            long: "mode",
            value: Some("MODE"),
            about: "the new folders' mode, in octal (755)",
        },
    ],
    operands: "DIR...",
    commands: &[],
    number_flag: None,
};

/// `rm`.
pub const RM: sumi_args::Spec = sumi_args::Spec {
    name: "rm",
    about: "Remove each FILE.",
    flags: &[
        sumi_args::Flag {
            short: Some('r'),
            long: "recursive",
            value: None,
            about: "remove folders and everything in them",
        },
        sumi_args::Flag {
            short: Some('f'),
            long: "force",
            value: None,
            about: "no error for files that are not there",
        },
    ],
    operands: "FILE...",
    commands: &[],
    number_flag: None,
};

/// `cp`.
pub const CP: sumi_args::Spec = sumi_args::Spec {
    name: "cp",
    about: "Copy SOURCE to DEST, or each SOURCE into the folder DEST.",
    flags: &[sumi_args::Flag {
        short: Some('r'),
        long: "recursive",
        value: None,
        about: "copy folders and everything in them",
    }],
    operands: "SOURCE... DEST",
    commands: &[],
    number_flag: None,
};

/// `mv`.
pub const MV: sumi_args::Spec = sumi_args::Spec {
    name: "mv",
    about: "Move SOURCE to DEST, or each SOURCE into the folder DEST.",
    flags: &[],
    operands: "SOURCE... DEST",
    commands: &[],
    number_flag: None,
};

/// `touch`.
pub const TOUCH: sumi_args::Spec = sumi_args::Spec {
    name: "touch",
    about: "Make each FILE that is not there, empty; set the time of one that is, to now.",
    flags: &[sumi_args::Flag {
        short: Some('d'),
        long: "date",
        value: Some("@SECONDS"),
        about: "set the time to SECONDS since 1970 (the owner's to set)",
    }],
    operands: "FILE...",
    commands: &[],
    number_flag: None,
};

/// `chmod` (phase 7.8; a MODE that starts with `-` is the mode, not an option).
pub const CHMOD: sumi_args::Spec = sumi_args::Spec {
    name: "chmod",
    about: "Set each FILE's mode: octal (755), or [ugoa][+-=][rwx] clauses joined by commas (+x, go-w).",
    flags: &[],
    operands: "MODE FILE...",
    commands: &[],
    number_flag: None,
};

/// `env` (its flags end at its first operand: ruling T5-C7).
pub const ENV: sumi_args::Spec = sumi_args::Spec {
    name: "env",
    about: "Run COMMAND with NAME set to VALUE in its environment; without one, print the environment.",
    flags: &[
        sumi_args::Flag {
            short: Some('i'),
            long: "ignore-environment",
            value: None,
            about: "start from an empty environment",
        },
        sumi_args::Flag {
            short: Some('u'),
            long: "unset",
            value: Some("NAME"),
            about: "leave NAME out of the environment",
        },
    ],
    operands: "[NAME=VALUE]... [COMMAND [ARG]...]",
    commands: &[],
    number_flag: None,
};

/// `sleep`.
pub const SLEEP: sumi_args::Spec = sumi_args::Spec {
    name: "sleep",
    about: "Wait for the sum of the times: seconds, or with s, m or h after the number.",
    flags: &[],
    operands: "NUMBER[s|m|h]...",
    commands: &[],
    number_flag: None,
};

/// `id`.
pub const ID: sumi_args::Spec = sumi_args::Spec {
    name: "id",
    about: "Print your user and groups, with their numbers.",
    flags: &[],
    operands: "",
    commands: &[],
    number_flag: None,
};

/// `whoami`.
pub const WHOAMI: sumi_args::Spec = sumi_args::Spec {
    name: "whoami",
    about: "Print your user name.",
    flags: &[],
    operands: "",
    commands: &[],
    number_flag: None,
};

/// `uptime`.
pub const UPTIME: sumi_args::Spec = sumi_args::Spec {
    name: "uptime",
    about: "Print the time (in the TZ zone) and how long since the machine started.",
    flags: &[],
    operands: "",
    commands: &[],
    number_flag: None,
};

/// `date`.
pub const DATE: sumi_args::Spec = sumi_args::Spec {
    name: "date",
    about: "Print the date and time, in the TZ zone (the system's by default). It cannot set the clock.",
    flags: &[
        sumi_args::Flag {
            short: Some('u'),
            long: "utc",
            value: None,
            about: "print UTC",
        },
        sumi_args::Flag {
            short: Some('d'),
            long: "date",
            value: Some("@SECONDS"),
            about: "print the instant SECONDS since 1970 instead of now",
        },
    ],
    operands: "",
    commands: &[],
    number_flag: None,
};

/// `clear`.
pub const CLEAR: sumi_args::Spec = sumi_args::Spec {
    name: "clear",
    about: "Clear the terminal and its scrollback.",
    flags: &[],
    operands: "",
    commands: &[],
    number_flag: None,
};

/// `reset`.
pub const RESET: sumi_args::Spec = sumi_args::Spec {
    name: "reset",
    about: "Reset the terminal, and its input to lines with echo.",
    flags: &[],
    operands: "",
    commands: &[],
    number_flag: None,
};

/// `bootlog`.
pub const BOOTLOG: sumi_args::Spec = sumi_args::Spec {
    name: "bootlog",
    about: "Print the system log since the machine started, as the F12 screen shows it.",
    flags: &[
        sumi_args::Flag {
            short: None,
            long: "level",
            value: Some("LEVEL"),
            about: "only warn and error, or only error",
        },
        sumi_args::Flag {
            short: None,
            long: "since",
            value: Some("SEQ"),
            about: "from the record numbered SEQ on",
        },
        sumi_args::Flag {
            short: None,
            long: "panic",
            value: None,
            about: "the report kept from a panic in the last boot",
        },
    ],
    operands: "",
    commands: &[],
    number_flag: None,
};

/// `devctl`.
pub const DEVCTL: sumi_args::Spec = sumi_args::Spec {
    name: "devctl",
    about: "Manage device drivers.",
    flags: &[],
    operands: "COMMAND [ARG]...",
    commands: &[
        ("list", "List device drivers."),
        ("restart NAME", "Restart a driver after password approval."),
    ],
    number_flag: None,
};

/// `passwd`.
pub const PASSWD: sumi_args::Spec = sumi_args::Spec {
    name: "passwd",
    about: "Change your password, or USER's (privd asks for your password).",
    flags: &[],
    operands: "[USER]",
    commands: &[],
    number_flag: None,
};

pub const KURA: sumi_args::Spec = sumi_args::Spec {
    name: "kura",
    about: "Manage KuraFS storage and snapshots. Use bytes or KiB, MiB, GiB, TiB for sizes.",
    commands: &[
        ("usage [VOLUME]", "Show space usage and limits."),
        ("status [PATH]", "Show a file's integrity, or the pool's state."),
        ("status --details", "Show the full pool report. Needs approval."),
        ("check", "Check the pool, no repairs. Runs while attached."),
        ("scrub [ACTION]", "Start, pause, resume or cancel a scrub."),
        ("set copies=1|2 VOLUME", "Set copies for new data. See protect for names."),
        ("protect VOLUME [ACTION]", "Convert data. Bare non-system NAME is data/NAME."),
        ("system list", "List systems and the trial. Needs approval."),
        ("system try SYSTEM", "Arm SYSTEM for one trial start."),
        ("system keep", "Make the started trial the default system."),
        ("system discard", "Drop the armed or started trial."),
        ("snap [VOLUME] [NAME]", "Save a snapshot. Defaults to your home."),
        ("versions PATH", "List saved versions of a file or directory."),
        ("quota USER SIZE", "Set a home limit. Zero clears it."),
        ("volume list", "List visible volumes."),
        ("volume create NAME", "Create a data volume."),
        ("volume limit NAME SIZE", "Set or clear a data volume limit."),
        ("volume reserve NAME SIZE", "Reserve space for a data volume."),
        ("volume remove NAME", "Remove an empty data volume."),
        ("restore PATH", "Browse and recover. See kura restore --help."),
        ("restore PATH --list", "Show saved IDs. Add --json for scripts."),
        ("restore PATH --from ID", "Preview, diff, copy, replace or merge."),
        ("restore PATH --result OP", "Check an earlier recovery operation."),
        ("purge --list DIR", "List readable saved names in a directory."),
        ("purge [-f] PATH", "Erase exclusive copies. Drop all pool rewinds."),
        ("clean PATH...", "Approve each file or tree. Keep snapshots."),
        ("clean --snapshots home/USER", "Remove eligible automatic snapshots."),
    ],
    flags: &[
        sumi_args::Flag { short: Some('f'), long: "force", value: None, about: "purge: skip local confirmation. Admin approval still required" },
        sumi_args::Flag { short: None, long: "list", value: None, about: "snap: list snapshots. purge: list saved names" },
        sumi_args::Flag { short: None, long: "info", value: Some("ID"), about: "snap: show snapshot details" },
        sumi_args::Flag { short: None, long: "remove", value: Some("ID"), about: "snap: remove an unheld snapshot" },
        sumi_args::Flag { short: None, long: "warn", value: Some("SIZE"), about: "quota: warn at this usage" },
        sumi_args::Flag { short: None, long: "snapshots", value: None, about: "clean: target automatic snapshots only" },
        sumi_args::Flag { short: None, long: "before", value: Some("YYYY-MM-DD"), about: "clean --snapshots: strictly before midnight UTC" },
        sumi_args::Flag { short: None, long: "details", value: None, about: "status: full pool report, with admin approval" },
    ],
    operands: "COMMAND [OPTIONS] [ARG]...",
    number_flag: None,
};

pub const SHUTDOWN: sumi_args::Spec = sumi_args::Spec {
    name: "shutdown",
    about: "Schedule power-off or restart. TIME is now, +MINUTES or HH:MM (default +1).",
    flags: &[
        sumi_args::Flag { short: Some('P'), long: "poweroff", value: None, about: "power off" },
        sumi_args::Flag { short: Some('h'), long: "halt", value: None, about: "power off" },
        sumi_args::Flag { short: Some('r'), long: "reboot", value: None, about: "restart" },
        sumi_args::Flag { short: Some('c'), long: "cancel", value: None, about: "cancel a pending shutdown" },
    ],
    operands: "[TIME] [MESSAGE]...",
    commands: &[],
    number_flag: None,
};

pub const POWEROFF: sumi_args::Spec = sumi_args::Spec {
    name: "poweroff",
    about: "Power off now.",
    flags: &[],
    operands: "",
    commands: &[],
    number_flag: None,
};

pub const REBOOT: sumi_args::Spec = sumi_args::Spec {
    name: "reboot",
    about: "Restart now.",
    flags: &[],
    operands: "",
    commands: &[],
    number_flag: None,
};

/// `sudo` (its flags end at its program: ruling T5-C7).
pub const SUDO: sumi_args::Spec = sumi_args::Spec {
    name: "sudo",
    about: "Run PROGRAM as root (privd asks for your password).",
    flags: &[],
    operands: "PROGRAM [ARG]...",
    commands: &[],
    number_flag: None,
};

/// `useradd` (phase 7.6 Task 2c; `-G` is left out: `usermod -aG` adds groups).
pub const USERADD: sumi_args::Spec = sumi_args::Spec {
    name: "useradd",
    about: "Add the user NAME, with no password and no groups (privd asks for your password; \
            passwd sets theirs, usermod -aG adds groups).",
    flags: &[sumi_args::Flag {
        short: Some('c'),
        long: "comment",
        value: Some("FULL_NAME"),
        about: "the user's full name",
    }],
    operands: "NAME",
    commands: &[],
    number_flag: None,
};

/// `userdel`.
pub const USERDEL: sumi_args::Spec = sumi_args::Spec {
    name: "userdel",
    about: "Remove the user NAME (privd asks for your password). Refused while NAME is logged \
            in, and while the home holds more than the skeleton unless -r.",
    flags: &[sumi_args::Flag {
        short: Some('r'),
        long: "remove",
        value: None,
        about: "remove the home and its files too",
    }],
    operands: "NAME",
    commands: &[],
    number_flag: None,
};

/// `usermod`.
pub const USERMOD: sumi_args::Spec = sumi_args::Spec {
    name: "usermod",
    about: "Set the groups of the user NAME (privd asks for your password): -G replaces them \
            with GROUPS (comma separated, empty for none), -aG adds GROUPS to them; at most 16 \
            groups, the primary group included.",
    flags: &[
        sumi_args::Flag {
            short: Some('G'),
            long: "groups",
            value: Some("GROUPS"),
            about: "the groups (the primary group needs no listing)",
        },
        sumi_args::Flag {
            short: Some('a'),
            long: "append",
            value: None,
            about: "with -G: add to the groups rather than replace them",
        },
    ],
    operands: "NAME",
    commands: &[],
    number_flag: None,
};

/// `ps` (phase 7.6 spec §5.4).
pub const PS: sumi_args::Spec = sumi_args::Spec {
    name: "ps",
    about: "List the processes of your session: its pid, its memory (MEM: its own resident memory; device memory such as the screen's is left out), its CPU time and its command line ([name] for one that declared none). Under sudo fude it lists only the sudo job's processes, not the session's.",
    flags: &[sumi_args::Flag {
        short: Some('a'),
        long: "all",
        value: None,
        about: "every process on the system, with its user (asks privd: the admin box)",
    }],
    operands: "",
    commands: &[],
    number_flag: None,
};

/// `net` (phase 11 spec §5.6).
pub const NET: sumi_args::Spec = sumi_args::Spec {
    name: "net",
    about: "Show the network's state, or change its settings. With no COMMAND, a summary. A change asks for your password (privd's admin box) and lasts until reboot unless saved.",
    flags: &[sumi_args::Flag {
        short: Some('a'),
        long: "all",
        value: None,
        about: "sockets: every program's, with its app number first (asks privd: the admin box)",
    }],
    operands: "[COMMAND [ARG]...]",
    commands: &[
        ("if", "List the interfaces."),
        ("route", "Show the default route."),
        ("dns", "List the DNS servers."),
        ("sockets [-a]", "List this app's open sockets."),
        ("grants", "List this app's listen grants."),
        ("dhcp IFACE", "Take the settings from DHCP."),
        ("static IFACE ADDR/N [gateway G] [dns D...]", "Set a fixed address."),
        ("up IFACE", "Bring an interface up."),
        ("down IFACE", "Take an interface down."),
        ("renew IFACE", "Ask DHCP for a new lease."),
        ("save", "Save settings to /etc/net.conf."),
    ],
    number_flag: None,
};

/// `ifconfig` (phase 11 spec §5.6): BSD's subset.
pub const IFCONFIG: sumi_args::Spec = sumi_args::Spec {
    name: "ifconfig",
    about: "Show the network interfaces, or change one. With no IFACE, every interface. A change asks for your password (privd's admin box) and lasts until reboot unless saved with net save.",
    flags: &[sumi_args::Flag {
        short: Some('a'),
        long: "",
        value: None,
        about: "every interface, as with no IFACE",
    }],
    operands: "[-a | IFACE [COMMAND]]",
    commands: &[
        ("inet ADDR/N", "Set a fixed address. Keeps the gateway and DNS servers."),
        ("inet ADDR netmask MASK", "The same, with the prefix as a mask."),
        ("up", "Bring the interface up."),
        ("down", "Take the interface down."),
        ("dhcp", "Take the settings from DHCP."),
    ],
    number_flag: None,
};

/// `ping` (phase 11 spec §5.6): FreeBSD's subset.
pub const PING: sumi_args::Spec = sumi_args::Spec {
    name: "ping",
    about: "Send echo requests to HOST (a name or an IPv4 address), show each reply and its time, then the statistics. Without -c it runs until Ctrl+C, which shows the statistics too.",
    flags: &[
        sumi_args::Flag {
            short: Some('c'),
            long: "",
            value: Some("COUNT"),
            about: "stop after COUNT requests",
        },
        sumi_args::Flag {
            short: Some('i'),
            long: "",
            value: Some("SECONDS"),
            about: "the time between requests, at least 1 (default 1)",
        },
        sumi_args::Flag {
            short: Some('W'),
            long: "",
            value: Some("MS"),
            about: "wait MS milliseconds for each reply (default 10000); a later one is counted, not shown",
        },
        sumi_args::Flag {
            short: Some('s'),
            long: "",
            value: Some("SIZE"),
            about: "send SIZE bytes of data, 0 to 1472 (default 56)",
        },
    ],
    operands: "HOST",
    commands: &[],
    number_flag: None,
};

/// `host` (phase 11 spec §5.6): BIND's, for a name's IPv4 addresses.
pub const HOST: sumi_args::Spec = sumi_args::Spec {
    name: "host",
    about: "Look up the IPv4 addresses of NAME.",
    flags: &[],
    operands: "NAME",
    commands: &[],
    number_flag: None,
};

/// `nc` (phase 11 spec §5.6): OpenBSD's subset.
pub const NC: sumi_args::Spec = sumi_args::Spec {
    name: "nc",
    about: "Connect to PORT of HOST (a name or an IPv4 address), or with -l wait for one connection to PORT, and copy standard input to it and what it sends to standard output. With -l it ends when the other side does; without, when standard input has ended too. Listening on an address other than 127.0.0.1 asks for your password (privd's admin box); without ADDR it is every address.",
    flags: &[
        sumi_args::Flag {
            short: Some('l'),
            long: "",
            value: None,
            about: "listen for one connection instead of making one",
        },
        sumi_args::Flag {
            short: Some('u'),
            long: "",
            value: None,
            about: "UDP: each read of standard input is a datagram (or more, if it is long); with -l, talk to whoever sends first; the other side has no end, so only -w or Ctrl+C ends it",
        },
        sumi_args::Flag {
            short: Some('w'),
            long: "",
            value: Some("SECONDS"),
            about: "give up on connecting, or end a connection where nothing moved either way, after SECONDS; -l still waits for a connection without end",
        },
        sumi_args::Flag {
            short: Some('z'),
            long: "",
            value: None,
            about: "only see whether the port takes connections, and say so if it does: exit 0 or 1 (TCP only)",
        },
        sumi_args::Flag {
            short: Some('v'),
            long: "",
            value: None,
            about: "say when it listens and when a connection is made, and with -z why one was not",
        },
        sumi_args::Flag {
            short: Some('N'),
            long: "",
            value: None,
            about: "at the end of standard input, tell the other side that no more comes",
        },
    ],
    operands: "[HOST | -l [ADDR]] PORT",
    commands: &[],
    number_flag: None,
};

/// `fetch` (phase 11 spec §5.6, phase 12 https design §5.5): FreeBSD's subset.
pub const FETCH: sumi_args::Spec = sumi_args::Spec {
    name: "fetch",
    about: "Save the page or file at URL (http:// or https://) in the current folder, under the last name in the URL, or as fetch.out if it has none. Up to 5 redirects are followed, but none from https to http. An existing file is replaced only once all of the new one has come; until then that is in .fetch.XXXXXX.NAME beside it. On a failure fetch exits 1, leaves an existing file as it was and removes the unfinished one, unless the connection ended early and the length was known: then it says which file holds what came. Ctrl+C removes the unfinished file too.",
    flags: &[
        sumi_args::Flag {
            short: Some('o'),
            long: "",
            value: Some("FILE"),
            about: "save to FILE instead, or into it if it is a folder; - is standard output",
        },
        sumi_args::Flag {
            short: Some('q'),
            long: "",
            value: None,
            about: "say nothing but errors",
        },
        sumi_args::Flag {
            short: Some('T'),
            long: "",
            value: Some("SECONDS"),
            about: "give up on connecting, or on a server that sends nothing, after SECONDS (default 60)",
        },
        sumi_args::Flag {
            short: None,
            long: "ca-cert",
            value: Some("FILE"),
            about: "https: trust only the authorities in the PEM file FILE, not the system's; one that an admin blocked stays blocked",
        },
    ],
    operands: "URL",
    commands: &[],
    number_flag: None,
};

/// `ask` (assistant design §4.7).
pub const ASK: sumi_args::Spec = sumi_args::Spec {
    name: "ask",
    about: "Ask a language model and write its answer to standard output. The question is the WORDS; what is piped in goes along as a text that is not yours, or without WORDS is the question; 256 KiB at most. Flags come before the first word. Before it asks, it says on standard error which model it asks and on which computer. An administrator sets up the models in /etc/models.toml.",
    flags: &[
        sumi_args::Flag {
            short: Some('m'),
            long: "",
            value: Some("NAME"),
            about: "ask the model NAME instead of the default",
        },
        sumi_args::Flag {
            short: Some('c'),
            long: "",
            value: None,
            about: "go on with the last conversation of this terminal, with its model if -m names no other",
        },
        sumi_args::Flag {
            short: Some('l'),
            long: "",
            value: None,
            about: "list the models and where each runs; ask nothing",
        },
    ],
    operands: "[WORDS]...",
    commands: &[],
    number_flag: None,
};

/// `open` (the `open`, `tell` and `security` design §3).
pub const OPEN: sumi_args::Spec = sumi_args::Spec {
    name: "open",
    about: "Open each FILE in the app for its type, or start each APP. A word that names a file or folder here, or has a / in it, is a path; any other word is an app, with or without .app. The path of an app in /applications or ~/applications starts exactly that copy. If several apps open a file and none was chosen for its type yet, open lists them and asks, and remembers the answer. It never runs a file as a program. It works only when you type it in a Suzuri window, not in a script or behind an &.",
    flags: &[
        sumi_args::Flag {
            short: Some('a'),
            long: "",
            value: Some("APP"),
            about: "open the files in APP this time, or start APP if there are none; always an app, by its name or its path",
        },
        sumi_args::Flag {
            short: None,
            long: "always",
            value: None,
            about: "with -a: APP opens files of this type from now on",
        },
        sumi_args::Flag {
            short: None,
            long: "ask",
            value: None,
            about: "for one file, and the word is always a file: forget the app chosen for its type and choose again; the old choice is gone once the question is there, even if you do not answer it",
        },
        sumi_args::Flag {
            short: None,
            long: "read-only",
            value: None,
            about: "the app cannot change the file; in this version it never can",
        },
    ],
    operands: "[FILE | APP]...",
    commands: &[],
    number_flag: None,
};

/// `tell` (the `open`, `tell` and `security` design §3).
pub const TELL: sumi_args::Spec = sumi_args::Spec {
    name: "tell",
    about: "Ask a running app to do something. Without an APP, list the apps that run. With only an APP, list its ACTIONs with the types of their VALUEs. An app takes only the actions that it offers, and every app takes activate, which shows its window, and quit. tell never starts an app. A VALUE is true or false, a whole number, or text; write str= before text that looks like one of the others, as in str=42. A result is printed as one line. It works only when you type it in a Suzuri window, not in a script or behind an &.",
    flags: &[sumi_args::Flag {
        short: None,
        long: "instance",
        value: Some("NUMBER"),
        about: "the running app with this NUMBER, for an app that runs more than once; before the APP, which may then be left out if there is no ACTION",
    }],
    operands: "[APP [ACTION [VALUE]...]]",
    commands: &[],
    number_flag: None,
};

/// `security` (the `open`, `tell` and `security` design §3).
pub const SECURITY: sumi_args::Spec = sumi_args::Spec {
    name: "security",
    about: "Show what you have chosen to trust, and take it back. It never grants anything. Without a COMMAND, list what it can show. The RIGHTs of an app are overlay (draw above ordinary windows without taking input), geometry (read all window positions, sizes and stacking order) and desktop (draw on the desktop behind ordinary windows). security apps works only when you type it in a Suzuri window, not in a script or behind an &.",
    flags: &[],
    operands: "[COMMAND]",
    commands: &[
        (
            "apps",
            "List the apps with a RIGHT that you denied, or allowed with Remember, or that is live: the app runs and has it now. The desktop forgets your answer when the app is replaced, updated or removed.",
        ),
        (
            "apps reset APP [RIGHT]",
            "Forget what you decided about RIGHT, or about all three, and end it at once if APP has it now. APP is a name, or a path if both applications folders have it. It has to ask you again.",
        ),
    ],
    number_flag: None,
};

/// Every tool's spec.
pub const ALL: &[&sumi_args::Spec] = &[
    &LS, &CAT, &HEAD, &TAIL, &WC, &GREP, &SORT, &UNIQ, &CUT, &TR, &TEE, &MKDIR, &RM, &CP, &MV,
    &TOUCH, &CHMOD, &ENV, &SLEEP, &ID, &WHOAMI, &UPTIME, &DATE, &CLEAR, &RESET, &BOOTLOG, &DEVCTL,
    &PASSWD, &SUDO, &KURA, &SHUTDOWN, &POWEROFF, &REBOOT, &USERADD, &USERDEL, &USERMOD, &PS,
    &NET, &IFCONFIG, &PING, &HOST, &NC, &FETCH, &ASK, &OPEN, &TELL, &SECURITY,
];
