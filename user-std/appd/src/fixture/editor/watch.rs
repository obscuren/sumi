//! Exercise two separately admitted, empty-namespace clients without a shell.
use super::*;
use sumi_proto::{
    app::consent::{Answer, Choice, PATH},
    kind,
    window::watch::*,
};

fn client(view: Handle, parent: Handle, role: &str) -> Check<(Lease, Task)> {
    let (mut lease, endpoint) = Lease::reserve(view, until()).map_err(err)?;
    let mut task = Task::launch(view, parent, Some(endpoint), role)?;
    lease.bind(task.owner, until()).map_err(err)?;
    lease.scope(0, until()).map_err(err)?;
    task.send(Start(lease.identity().1))?;
    require(task.recv()?.1 == Ready)?;
    Ok((lease, task))
}
fn request(view: Handle, request: ReviewWatch, expected: Choice) -> Check<OwnedHandle> {
    let deadline = deadline_after(121_000_000_000);
    let (h, k) = ns::open(view, PATH, 0, deadline).map_err(err)?;
    let end = own(h);
    require(k == kind::SERVICE)?;
    let mut b = [0; 512];
    let n = request.encode(&mut b).map_err(err)?;
    let mut reply = [0; 64];
    let info = sumi_rt::call(h, &mut b[..n], &[], &mut reply, &mut [], deadline).map_err(err)?;
    let answer = Answer::decode(&reply[..info.bytes as usize]).map_err(err)?;
    require(
        info.stamp.pid != 0
            && answer.token.session == request.session
            && answer.token.number == request.number
            && answer.choice == expected,
    )?;
    Ok(end)
}
pub(super) fn exercise(log: Handle, view: Handle, parent: Handle) -> Check<()> {
    let (sink, mut target) = client(view, parent, "watch-target")?;
    let (source, mut owner) = client(view, parent, "watch-owner")?;
    let (generation, id) = source.identity();
    require(sink.identity().0 == generation && target.owner.uid == owner.owner.uid)?;
    let session = clock_get().max(1);
    let ask = |number, operation, choice| {
        request(
            view,
            ReviewWatch {
                session,
                number,
                watch: Watch {
                    operation,
                    generation,
                    owner: id,
                    target: sink.identity().1,
                },
                requester: "org.sumi.reader".into(),
                destination: "org.sumi.canvas".into(),
            },
            choice,
        )
    };
    let _ = debug_write(log, "two watch clients mapped without shell");
    drop(ask(1, CAPTURE, Choice::Deny)?);
    let _ = debug_write(log, "capture denied");
    let grant = ask(2, CAPTURE, Choice::Once)?;
    require(owner.recv()?.1 == Applied)?;
    let _ = debug_write(log, "isolated capture verified");
    require(owner.recv()?.1 == Denied)?;
    drop(grant);
    let _ = debug_write(log, "capture stopped and stale tile refused");
    let grant = ask(3, AUTOMATE, Choice::Once)?;
    require(target.recv()?.1 == Applied)?;
    require(owner.recv()?.1 == Applied)?;
    let _ = debug_write(log, "synthetic command delivered without gesture");
    drop(grant);
    require(owner.recv()?.1 == Denied)?;
    owner.join()?;
    source.release(until()).map_err(err)?;
    target.send(End)?;
    target.join()?;
    sink.release(until()).map_err(err)?;
    let _ = debug_write(log, "broker loss stopped automation");
    Ok(())
}
