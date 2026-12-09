//! `id`: the user this process runs as and its groups, with their numbers and names
//! (`uid=1000(test) gid=1000(test) groups=1000(test),1001(admin)`), from `/svc/accounts`
//! (`ME`, `GROUPS_OF`, `GROUP`).

use std::process::ExitCode;

use tools::platform::Names;
use tools::system::{Named, id_line};
use tools::{Out, Tool, no_operands, specs};

fn main() -> ExitCode {
    let args = specs::ID.args();
    no_operands(&specs::ID, &args);
    let mut tool = Tool::new("id");
    let mut names = Names::new();
    let Some(me) = names.me() else {
        tool.say("/svc/accounts", "no answer");
        return tool.status();
    };
    let gids = names.groups_of(me.uid).unwrap_or_else(|| vec![me.gid]);
    let mut named = |id| Named {
        id,
        name: names.group_name(id),
    };
    let group = named(me.gid);
    let groups: Vec<Named> = gids.into_iter().map(&mut named).collect();
    let user = Named {
        id: me.uid,
        name: Some(me.name),
    };
    let mut out = Out::new("id");
    out.line(id_line(&user, &group, &groups).as_bytes());
    out.flush();
    tool.status()
}
