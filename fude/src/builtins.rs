//! Fude's builtins: `only`, `reach`, `profile`, `always` (see [`crate::narrow`]).

use std::io::Write as _;

use brush_core::builtins::{
    self, ContentOptions, ContentType, Invocation, Registration, UsageError,
};
use brush_core::{ExecutionContext, ExecutionResult, ShellExtensions};

use crate::narrow::{self, ONLY_VAR, Rule, SharedPolicy, quote, split_only};

/// A launcher that carries Fude's narrowing policy.
pub trait HasPolicy {
    /// The shared policy.
    fn policy(&self) -> &SharedPolicy;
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

fn status(code: u8) -> ExecutionResult {
    ExecutionResult::new(code)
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
const ONLY_HELP: &str = "Gives the command exactly what is listed: folders, the network (net) and always its terminal. On this host it is not enforced: the command runs with everything your account can reach, and Fude says so.";

/// `only`'s help on Sumi, where it is enforced (plan 7e Task 4).
#[cfg(target_os = "sumi")]
const ONLY_HELP: &str = "Gives the command exactly what is listed: folders, the network (net) and always its terminal, plus programs (/boot) and the account query (/svc/accounts); nothing else is in its view. The network waits for networking (phase 11): with net the command runs without it.";

words_builtin!(
    OnlyCommand,
    "Run a command with only the listed folders, network and terminal.",
    "only <folder|net|@profile>... -- <command> [args...]",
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
    "`always npm npx = .` gives every npm and npx run only the folder it runs in. With no arguments, lists the rules; -r removes them. No rules ship by default."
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
        let cwd = context.shell.working_dir().to_owned();
        let resolved = narrow::lock(&policy(&context)).resolve(what, &cwd);
        let n = match resolved {
            Ok(n) => n,
            Err(e) => {
                writeln!(context.stderr(), "only: {e}")?;
                return Ok(status(2));
            }
        };
        if let Some(missing) = n.folders.iter().find(|f| !f.is_dir()) {
            writeln!(
                context.stderr(),
                "only: {}: no such folder",
                missing.display()
            )?;
            return Ok(status(2));
        }
        #[cfg(not(target_os = "sumi"))]
        writeln!(
            context.stderr(),
            "only: narrowing not enforced on this host: {} runs with everything your account can reach (on Sumi it would get {})",
            cmd[0],
            n.describe()
        )?;
        // On Sumi the launcher enforces it (plan 7e Task 4); only the network waits.
        #[cfg(target_os = "sumi")]
        if n.net {
            writeln!(context.stderr(), "only: {}", narrow::NET_WAITS)?;
        }

        let script = format!(
            "{ONLY_VAR}={} {}",
            quote(&n.encode()),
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
            #[cfg(not(target_os = "sumi"))]
            Ok(Some((cmd, n, why))) => {
                writeln!(context.stdout(), "{cmd}: {}  ({why})", n.describe())?;
                writeln!(
                    context.stdout(),
                    "reach: not enforced on this host; here {cmd} still gets everything your account can reach"
                )?;
            }
            // On Sumi: exactly what its view keeps (plan 7e Task 4).
            #[cfg(target_os = "sumi")]
            Ok(Some((cmd, n, why))) => {
                writeln!(context.stdout(), "{cmd}: {}  ({why})", n.describe_view())?;
                if n.net {
                    writeln!(context.stdout(), "reach: {}", narrow::NET_WAITS)?;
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

/// Fude's builtins, to register in a shell.
#[must_use]
pub fn registrations<SE: ShellExtensions>() -> Vec<(String, Registration<SE>)>
where
    SE::ProcessLauncher: HasPolicy,
{
    vec![
        ("only".to_owned(), Registration::of::<OnlyCommand>()),
        ("reach".to_owned(), Registration::of::<ReachCommand>()),
        ("profile".to_owned(), Registration::of::<ProfileCommand>()),
        ("always".to_owned(), Registration::of::<AlwaysCommand>()),
    ]
}
