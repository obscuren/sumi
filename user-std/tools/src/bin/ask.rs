//! `ask`: a question to a language model, with the answer on standard output (assistant design
//! §4.7).
//!
//! `ask WORDS...` asks the default model, `-m` another; what is piped in goes with the words;
//! `-c` goes on with the last conversation of the terminal; `-l` shows the models. What it reads,
//! says and prints is [`tools::ask`]; the models are the ones `/svc/llm` has. Ctrl+C kills `ask` as
//! it does most tools, which closes its connection and so stops the model. Exit codes: 0 the whole answer; 1 a failure, or an answer cut
//! short; 2 a bad command line, or nothing to ask; 141 standard output was closed; 3 on the
//! Mac, which has no model service, for every command line that is good. `--help` and a bad
//! command line act there as on Sumi.

use std::process::ExitCode;

use tools::ask::parse;
use tools::specs::ASK;

fn main() -> ExitCode {
    // The first word ends the flags: a question may name one (`ask what does ls -l do`).
    match parse(&ASK.args_until_operand()) {
        Ok(options) => sumi::run(&options),
        Err(why) => ASK.usage_error(&why),
    }
}

/// The Mac has no model service to ask.
#[cfg(not(target_os = "sumi"))]
mod sumi {
    pub fn run(_: &tools::ask::Options) -> std::process::ExitCode {
        tools::only_on_sumi("ask")
    }
}

/// The models, the terminal, and standard input if something is piped in.
#[cfg(target_os = "sumi")]
mod sumi {
    use std::io::{IsTerminal, Read, stderr, stdin, stdout};
    use std::path::Path;
    use std::process::ExitCode;

    use sumi_config::session_view::TERMINAL_ID;
    use tools::ask::{Monotonic, Terminal};
    use tools::platform::Names;

    /// Where the last conversation of each terminal is: memory, and empty after each start.
    const KEPT: &str = "/tmp";

    /// Does what `options` says.
    pub fn run(options: &tools::ask::Options) -> ExitCode {
        let mut input = stdin().lock();
        let piped = (!input.is_terminal()).then_some(&mut input as &mut dyn Read);
        // Only to read the file does it matter who this is.
        let uid = options.go_on.then(|| Names::new().me()).flatten();
        let terminal = std::env::var(TERMINAL_ID)
            .ok()
            .and_then(|id| Terminal::new(Path::new(KEPT), &id, uid.map(|me| me.uid)));
        let waiting = stderr().is_terminal().then(Monotonic::default);
        ExitCode::from(tools::ask::run(
            options,
            &sumi_ai::Service,
            terminal.as_ref(),
            piped,
            &mut stdout().lock(),
            &mut stderr(),
            waiting.as_ref(),
        ))
    }
}
