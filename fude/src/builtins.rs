//! Fude's builtins: `only`, `reach`, `profile`, `always` (see [`crate::narrow`]).

use std::io::Write as _;
use std::path::PathBuf;

use brush_core::builtins::{
    self, ContentOptions, ContentType, Invocation, Registration, UsageError,
};
use brush_core::{ExecutionContext, ExecutionResult, ShellExtensions};

use crate::config;
use crate::launcher::HasView;
use crate::narrow::{self, NO_NETWORK, Narrowing, ONLY_VAR, Rule, SharedPolicy, quote, split_only};

/// A launcher that carries Fude's narrowing policy, and can say what the shell's own view has.
pub trait HasPolicy: HasView {
    /// The shared policy.
    fn policy(&self) -> &SharedPolicy;

    /// Whether narrowing is enforced: on Sumi, not on the host.
    fn enforces(&self) -> bool;
}

fn words(invocation: Invocation<'_>) -> Vec<String> {
    invocation
        .into_args()
        .iter()
        .map(ToString::to_string)
        .collect()
}

fn policy<SE: ShellExtensions>(context: &ExecutionContext<'_, SE>) -> SharedPolicy
where
    SE::ProcessLauncher: HasPolicy,
{
    context.shell.process_launcher().policy().clone()
}

/// Whether the shell has a function or alias `name` that dresses up the program of that name:
/// one Fude ships ([`config::is_shipped`]), or what the user put in its place. `only` and
/// `always` look past it, to the program.
fn dresses_up<SE: ShellExtensions>(context: &ExecutionContext<'_, SE>, name: &str) -> bool {
    let shell = &context.shell;
    (shell.aliases().contains_key(name) || shell.funcs().get(name).is_some())
        && config::is_shipped(&config::functions_dir(shell), name)
}

/// What `name` is when the shell would run it itself rather than start a program, looked up
/// as brush does: an alias, a function, a builtin (special ones included), a keyword. `None`
/// for a program. `past` looks past an alias or function: the caller's one answer of
/// [`dresses_up`], which it must also act on (the folder may change between two). `only`
/// itself is let through, unless a function or alias has taken its name: an `only` inside
/// another narrows it further (final review I2).
fn not_a_program<SE: ShellExtensions>(
    context: &ExecutionContext<'_, SE>,
    name: &str,
    past: bool,
) -> Option<&'static str> {
    let shell = &context.shell;
    if !past && shell.aliases().contains_key(name) {
        Some("an alias")
    } else if !past && shell.funcs().get(name).is_some() {
        Some("a shell function")
    } else if name == "only" {
        None
    } else if shell.builtins().get(name).is_some_and(|b| b.is_enabled()) {
        Some("a shell builtin")
    } else if shell.is_keyword(name) {
        Some("a shell keyword")
    } else {
        None
    }
}

fn status(code: u8) -> ExecutionResult {
    ExecutionResult::new(code)
}

/// Says which folders an `only` inside another lists in vain ([`Narrowing::within`]).
fn write_left_out(
    to: &mut impl std::io::Write,
    who: &str,
    left_out: &[PathBuf],
) -> std::io::Result<()> {
    for path in left_out {
        writeln!(
            to,
            "{who}: {}: outside the enclosing only; left out",
            path.display()
        )?;
    }
    Ok(())
}

macro_rules! words_builtin {
    ($name:ident, $short:expr, $usage:expr, $help:expr) => {
        #[doc = $short]
        pub struct $name {
            args: Vec<String>,
        }

        impl builtins::ParseArgs for $name {
            fn content(
                name: &str,
                content_type: ContentType,
                _options: &ContentOptions,
            ) -> Result<String, brush_core::Error> {
                Ok(match content_type {
                    ContentType::DetailedHelp | ContentType::ManPage => {
                        format!("{}\n\n{}\n", $usage, $help)
                    }
                    ContentType::ShortUsage => format!("{}\n", $usage),
                    ContentType::ShortDescription => format!("{name} - {}\n", $short),
                })
            }

            fn parse(invocation: Invocation<'_>) -> Result<Self, UsageError> {
                Ok(Self {
                    args: words(invocation),
                })
            }
        }
    };
}

/// `only`'s help on the host, where nothing is enforced.
#[cfg(not(target_os = "sumi"))]
const ONLY_HELP: &str = "Gives the command exactly what is listed: folders or files, the network (net) and always its terminal. It narrows programs: a builtin, function or alias is refused (give the program's path), except that a function Fude ships (ls) stands for its program, run bare; and so is a variable assignment before the command (give the program a variable through env: only . -- env V=1 prog). Inside another only, it narrows that one further. On this host it is not enforced: the command runs with everything your account can reach, and Fude says so.";

/// `only`'s help on Sumi, where it is enforced (plan 7e Task 4).
#[cfg(target_os = "sumi")]
const ONLY_HELP: &str = "Gives the command exactly what is listed: folders or files, the network (net) and always its terminal, plus what the shell itself has of programs (/boot, /bin), the system's files (/sys) and the account query (/svc/accounts); nothing else is in its view. It narrows programs: a builtin, function or alias is refused (give the program's path), except that a function Fude ships (ls) stands for its program, run bare; and so is a variable assignment before the command (give the program a variable through env: only . -- env V=1 prog). Inside another only, it narrows that one further. The network is sockets, names and the certificates an administrator added or blocked (/svc/net, /svc/dns, /etc/certs), never the right to listen for other machines or to change its settings; in a session without it the command runs without it, and Fude says so.";

words_builtin!(
    OnlyCommand,
    "Run a command with only the listed folders, network and terminal.",
    "only <folder|file|net|@profile>... -- <command> [args...]",
    ONLY_HELP
);
words_builtin!(
    ReachCommand,
    "Show what a command would be given.",
    "reach <command> [args...]   or   reach only <what>... -- <command>",
    "Shows what the command would get: what an `only` lists, what a rule (`always`) gives it, or everything your account can reach."
);
words_builtin!(
    ProfileCommand,
    "Name a set of folders and network for `only @name`.",
    "profile [<name> [= <folder|net|@profile>...]]",
    "With no arguments, lists profiles. `profile claude = ~/project net` defines one; use it as `only @claude -- claude`."
);
words_builtin!(
    AlwaysCommand,
    "Narrow every run of some commands.",
    "always [<command>... = <folder|net|@profile>...]   or   always -r <command>...",
    "`always npm npx = .` gives every npm and npx run only the folder it runs in. A rule narrows programs: a builtin, function, alias or keyword is refused, except that a function Fude ships (`ls`) stands for its program: the rule narrows the program it starts, not what the function itself does. An only typed for the command replaces its rule for that run. With no arguments, lists the rules; -r removes them. No rules ship by default."
);

impl<SE: ShellExtensions> builtins::Builtin<SE> for OnlyCommand
where
    SE::ProcessLauncher: HasPolicy,
{
    type Error = brush_core::Error;

    async fn execute(
        self,
        context: ExecutionContext<'_, SE>,
    ) -> Result<ExecutionResult, Self::Error> {
        let (what, cmd) = match split_only(&self.args) {
            Ok(split) => split,
            Err(e) => {
                writeln!(context.stderr(), "{e}")?;
                return Ok(status(2));
            }
        };
        // Only a program gets the narrowing (final review I3): anything the shell runs itself
        // would run with the shell's whole view while looking narrowed. Every word crosses
        // quoted, so an assignment word would be taken for the program; it is refused, naming
        // it, rather than looked up (ruling F2-I3).
        if narrow::looks_like_an_assignment(&cmd[0]) {
            // The variable reaches the program through `env`, which is itself a program.
            let program = cmd
                .iter()
                .find(|w| !narrow::looks_like_an_assignment(w))
                .map_or("<program>", String::as_str);
            writeln!(
                context.stderr(),
                "only: {} is an assignment; only narrows programs (to give the program a variable: only … -- env {} {program})",
                cmd[0],
                cmd[0],
            )?;
            return Ok(status(2));
        }
        // Asked once: what is excused here is started through `command` below.
        let past = dresses_up(&context, &cmd[0]);
        if let Some(what) = not_a_program(&context, &cmd[0], past) {
            writeln!(
                context.stderr(),
                "only: {name} is {what}; only narrows programs (give its path, e.g. /bin/{name})",
                name = cmd[0]
            )?;
            return Ok(status(2));
        }
        // `command` runs the program behind such a function, but only the builtin does: a
        // function or alias named `command` would run in the shell itself, with its whole view.
        let taken = if context.shell.aliases().contains_key("command") {
            Some("an alias")
        } else if context.shell.funcs().get("command").is_some() {
            Some("a shell function")
        } else if !context
            .shell
            .builtins()
            .get("command")
            .is_some_and(|b| b.is_enabled())
        {
            Some("turned off")
        } else {
            None
        };
        if past && let Some(taken) = taken {
            writeln!(
                context.stderr(),
                "only: command is {taken}; only needs the builtin to run the program {name} (undo that, or give the program's path, e.g. /bin/{name})",
                name = cmd[0]
            )?;
            return Ok(status(2));
        }
        let cwd = context.shell.working_dir().to_owned();
        let resolved = narrow::lock(&policy(&context)).resolve(what, &cwd);
        let mut n = match resolved {
            Ok(n) => n,
            Err(e) => {
                writeln!(context.stderr(), "only: {e}")?;
                return Ok(status(2));
            }
        };
        // A folder or a file (Task 4 M3).
        if let Some(missing) = n.folders.iter().find(|f| !f.exists()) {
            writeln!(
                context.stderr(),
                "only: {}: no such file or folder",
                missing.display()
            )?;
            return Ok(status(2));
        }
        // Inside another `only` (its narrowing is in the environment this one runs in), this
        // one narrows that one further, never wider (final review I2).
        let outer = context.shell.env_str(ONLY_VAR).map(|v| v.into_owned());
        if let Some(outer) = outer {
            let Some(outer) = Narrowing::decode(&outer) else {
                writeln!(
                    context.stderr(),
                    "only: {ONLY_VAR} does not say what to give; not started"
                )?;
                return Ok(status(2));
            };
            let (inside, left_out) = n.within(&outer);
            write_left_out(&mut context.stderr(), "only", &left_out)?;
            n = inside;
        }
        // Where the launcher enforces it (plan 7e Task 4), it also says what cannot be given.
        if !context.shell.process_launcher().enforces() {
            writeln!(
                context.stderr(),
                "only: narrowing not enforced on this host: {} runs with everything your account can reach (on Sumi it would get {})",
                cmd[0],
                n.describe()
            )?;
        }

        let script = format!(
            "{ONLY_VAR}={} {}{}",
            quote(&n.encode()),
            if past { "command -- " } else { "" },
            cmd.iter().map(|w| quote(w)).collect::<Vec<_>>().join(" ")
        );
        let source = context.shell.call_stack().current_pos_as_source_info();
        context
            .shell
            .run_string(script, &source, &context.params)
            .await
    }
}

impl<SE: ShellExtensions> builtins::Builtin<SE> for ReachCommand
where
    SE::ProcessLauncher: HasPolicy,
{
    type Error = brush_core::Error;

    async fn execute(
        self,
        context: ExecutionContext<'_, SE>,
    ) -> Result<ExecutionResult, Self::Error> {
        let Some(first) = self.args.first() else {
            writeln!(context.stderr(), "usage: reach <command> [args...]")?;
            return Ok(status(2));
        };
        let cwd = context.shell.working_dir().to_owned();
        let reached = narrow::lock(&policy(&context)).reach(&self.args, &cwd);
        match reached {
            Ok(Some(reach)) if !context.shell.process_launcher().enforces() => {
                writeln!(
                    context.stdout(),
                    "{}: {}  ({})",
                    reach.command,
                    reach.narrowing.describe(),
                    reach.why
                )?;
                write_left_out(&mut context.stdout(), "reach", &reach.left_out)?;
                writeln!(
                    context.stdout(),
                    "reach: not enforced on this host; here {} still gets everything your \
                     account can reach",
                    reach.command
                )?;
            }
            // Exactly what its view keeps (plan 7e Task 4).
            Ok(Some(reach)) => {
                let shell = match context
                    .shell
                    .process_launcher()
                    .shell_view(&reach.narrowing)
                {
                    Ok(shell) => shell,
                    Err(e) => {
                        writeln!(context.stderr(), "reach: {e}")?;
                        return Ok(status(2));
                    }
                };
                writeln!(
                    context.stdout(),
                    "{}: {}  ({})",
                    reach.command,
                    reach.narrowing.describe_view(&shell),
                    reach.why
                )?;
                write_left_out(&mut context.stdout(), "reach", &reach.left_out)?;
                if reach.narrowing.lacks_network(&shell) {
                    writeln!(context.stdout(), "reach: {NO_NETWORK}")?;
                }
            }
            Ok(None) => {
                writeln!(
                    context.stdout(),
                    "{first}: everything your account can reach (no rule)"
                )?;
            }
            Err(e) => {
                writeln!(context.stderr(), "reach: {e}")?;
                return Ok(status(2));
            }
        }
        Ok(status(0))
    }
}

impl<SE: ShellExtensions> builtins::Builtin<SE> for ProfileCommand
where
    SE::ProcessLauncher: HasPolicy,
{
    type Error = brush_core::Error;

    async fn execute(
        self,
        context: ExecutionContext<'_, SE>,
    ) -> Result<ExecutionResult, Self::Error> {
        let policy = policy(&context);
        match self.args.as_slice() {
            [] => {
                let p = narrow::lock(&policy);
                for (name, items) in p.profiles() {
                    writeln!(context.stdout(), "profile {name} = {}", items.join(" "))?;
                }
            }
            [name] => {
                let items = narrow::lock(&policy).profiles().get(name).cloned();
                match items {
                    Some(items) => {
                        writeln!(context.stdout(), "profile {name} = {}", items.join(" "))?
                    }
                    None => {
                        writeln!(context.stderr(), "profile: no profile {name}")?;
                        return Ok(status(1));
                    }
                }
            }
            [name, eq, items @ ..] if eq == "=" && !name.is_empty() && !name.starts_with('@') => {
                narrow::lock(&policy).set_profile(name, items.to_vec());
            }
            _ => {
                writeln!(
                    context.stderr(),
                    "usage: profile [<name> [= <folder|net|@profile>...]]"
                )?;
                return Ok(status(2));
            }
        }
        Ok(status(0))
    }
}

impl<SE: ShellExtensions> builtins::Builtin<SE> for AlwaysCommand
where
    SE::ProcessLauncher: HasPolicy,
{
    type Error = brush_core::Error;

    async fn execute(
        self,
        context: ExecutionContext<'_, SE>,
    ) -> Result<ExecutionResult, Self::Error> {
        let policy = policy(&context);
        if self.args.is_empty() {
            let p = narrow::lock(&policy);
            for r in p.rules() {
                writeln!(
                    context.stdout(),
                    "always {} = {}",
                    r.commands.join(" "),
                    r.items.join(" ")
                )?;
            }
            return Ok(status(0));
        }
        if self.args[0] == "-r" {
            let mut code = 0;
            for c in &self.args[1..] {
                if !narrow::lock(&policy).remove_rule(c) {
                    writeln!(context.stderr(), "always: no rule for {c}")?;
                    code = 1;
                }
            }
            return Ok(status(code));
        }
        match self.args.iter().position(|a| a == "=") {
            Some(eq) if eq > 0 => {
                // A rule applies only to a program the launcher starts: a name the shell runs
                // itself would keep a rule that never applies, silently.
                for name in &self.args[..eq] {
                    let what = if name == "only" {
                        Some("a shell builtin")
                    } else {
                        not_a_program(&context, name, dresses_up(&context, name))
                    };
                    if let Some(what) = what {
                        writeln!(
                            context.stderr(),
                            "always: {name} is {what}; a rule narrows programs, and this never starts one"
                        )?;
                        return Ok(status(2));
                    }
                }
                narrow::lock(&policy).add_rule(Rule {
                    commands: self.args[..eq].to_vec(),
                    items: self.args[eq + 1..].to_vec(),
                });
                Ok(status(0))
            }
            _ => {
                writeln!(
                    context.stderr(),
                    "usage: always <command>... = <folder|net|@profile>..."
                )?;
                Ok(status(2))
            }
        }
    }
}

#[cfg(target_os = "sumi")]
words_builtin!(
    AppCommand,
    "Control applications in the authorised desktop session.",
    "app list [--running] | refresh | info NAME | install PATH.app | remove NAME | run NAME | open NAME PATH | activate NAME [--instance ID] | quit NAME [--instance ID] | actions NAME | send NAME ACTION [VALUE ...] | permissions | reset NAME SCOPE",
    "Use --home or --system before the name for info, install, remove or run. The default install location is your home. Use the bundle directory name with or without .app. Get the session instance ID from app list --running. Integers and true or false are typed. Prefix text with str= to force a string. Reset accepts overlay, geometry or desktop."
);

#[cfg(target_os = "sumi")]
impl<SE: ShellExtensions> builtins::Builtin<SE> for AppCommand {
    type Error = brush_core::Error;
    async fn execute(
        self,
        context: ExecutionContext<'_, SE>,
    ) -> Result<ExecutionResult, Self::Error> {
        let home = context.shell.env_str("HOME");
        match crate::application::execute(&self.args, home.as_deref(), context.shell.working_dir()) {
            Ok(output) => {
                write!(context.stdout(), "{output}")?;
                Ok(status(0))
            }
            Err(e) => {
                writeln!(context.stderr(), "app: {e}")?;
                Ok(status(1))
            }
        }
    }
}

/// Fude's builtins, to register in a shell.
#[must_use]
pub fn registrations<SE: ShellExtensions>() -> Vec<(String, Registration<SE>)>
where
    SE::ProcessLauncher: HasPolicy,
{
    vec![
        #[cfg(target_os = "sumi")]
        ("app".to_owned(), Registration::of::<AppCommand>()),
        ("only".to_owned(), Registration::of::<OnlyCommand>()),
        ("reach".to_owned(), Registration::of::<ReachCommand>()),
        ("profile".to_owned(), Registration::of::<ProfileCommand>()),
        ("always".to_owned(), Registration::of::<AlwaysCommand>()),
    ]
}
