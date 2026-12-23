//! The program (see the crate docs of `main.rs`): the server's handler, the port loop, and the
//! threads. Every decision about a question is [`Questions`]'; this file carries out its [`Act`]s.

use std::collections::VecDeque;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use modeld::pipe::Pipe;
use sumi_proto::model::{PATH, Piece};
use sumi_proto::{NOT_FOUND, Status, UNSUPPORTED, dir, kind};
use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
use sumi_rt::{
    Error, Handle, MsgInfo, PACKET_USER, Packet, SIG_SIGNALED, WAIT_FOREVER, bootstrap,
    deadline_after, debug_format, debug_write, handle_close, port_create, port_queue, port_wait,
    timer_create, timer_set, wait_async,
};

use crate::file::ModelsFile;
use crate::questions::{Act, Questions, Work, failed};
use crate::worker;

/// The timer: the next time an answer has waited too long.
const KEY_TIMER: u64 = 1;
/// The lifecycle channel (shutdown spec §6.5).
const KEY_LIFECYCLE: u64 = 2;
/// The workers. The packet's first number is the client's connection.
const KEY_WORKER: u64 = 3;

const MODELS_PATH: &str = "/etc/models.toml";
/// A worker's stack: TLS and certificates, and a parser that goes no deeper than 128 levels.
const WORKER_STACK: usize = 1 << 20;
/// The helper's stack: it only makes one call to `netd` at a time.
const HELPER_STACK: usize = 128 << 10;
/// The most packets handled in one turn beyond the first.
const DRAIN: usize = 64;

/// A worker's end: the client's connection, and the answer's last piece.
type Ended = (u64, Option<Piece>);

struct Modeld {
    questions: Questions,
    file: ModelsFile,
    /// What is not carried out yet.
    acts: VecDeque<Act>,
    /// Where workers tell their end, and where the loop hears of it.
    ended: (Sender<Ended>, Receiver<Ended>),
    /// To the helper: answers whose connection is to be broken.
    breaks: Sender<Arc<Pipe>>,
    log: Handle,
    port: Handle,
    timer: Handle,
    /// When the timer goes off, and whether its packet is watched for.
    armed: Option<Instant>,
    watched: bool,
    /// The timer could not be set the last time. That is told once.
    unarmed: bool,
}

impl Handler for Modeld {
    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        // Anyone whose view keeps `/svc/model` may ask; nothing opens below it, or on a connection.
        match (open.from, open.path, open.flags & dir::NODE != 0) {
            (None, "", false) => {}
            (None, _, _) => return Err(NOT_FOUND),
            (Some(_), _, _) => return Err(UNSUPPORTED),
        }
        // The user only counts: each has a share. An open that names nobody is the system's own.
        let uid = open.on_behalf_of.map_or(0, |stamp| stamp.uid);
        self.questions.open(open.conn, uid)?;
        Ok(kind::SERVICE)
    }

    fn request(&mut self, conn: u64, msg: &[u8], _: &MsgInfo, handles: &[Handle]) -> Option<Reply> {
        // No request carries a handle.
        for &handle in handles {
            let _ = handle_close(handle);
        }
        let (file, log) = (&mut self.file, self.log);
        let mut listed = || {
            let (listed, news) = file.now();
            if let Some(why) = news {
                let _ = debug_format(log, format_args!("modeld: {MODELS_PATH}: {why}"));
            }
            listed
        };
        let acts = self
            .questions
            .request(conn, msg, &mut listed, Instant::now());
        // The replies are among them.
        self.acts.extend(acts);
        None
    }

    fn closed(&mut self, conn: u64) {
        self.acts.extend(self.questions.closed(conn));
    }
}

impl Modeld {
    /// Carries out what is to be done, answering clients through `server`.
    fn run(&mut self, server: &mut Server) {
        while let Some(act) = self.acts.pop_front() {
            match act {
                Act::Reply { conn, bytes } => {
                    let handles = Vec::new();
                    server.send_reply(conn, Reply { bytes, handles }, self);
                }
                Act::Start(work) => self.start(work),
                Act::Break(pipe) => {
                    // The helper is there as long as this end of the channel.
                    let _ = self.breaks.send(pipe);
                }
                Act::Log(line) => {
                    let _ = debug_write(self.log, &line);
                }
            }
        }
    }

    /// Starts a worker.
    fn start(&mut self, work: Work) {
        let (conn, place) = (work.conn, work.entry.place.clone());
        let (port, ended) = (self.port, self.ended.0.clone());
        let ask = move || {
            let pipe = work.pipe.clone();
            // Nobody waits for a piece of a cancelled answer.
            let wake = || tell(port, conn, || pipe.cancelled());
            worker::run(work, wake, |last| {
                let _ = ended.send((conn, last));
                tell(port, conn, || false);
            });
        };
        let started = thread::Builder::new().stack_size(WORKER_STACK).spawn(ask);
        if let Err(e) = started {
            let _ = debug_format(self.log, format_args!("modeld: no worker: {e}"));
            let last = failed(&format!("{place}: there is no memory to ask it"));
            let acts = self.questions.ended(conn, Some(last), Instant::now());
            self.acts.extend(acts);
        }
    }

    /// Takes the ends of workers. The loop looks for them before anything else, so that a slot that
    /// is free counts as free.
    fn take_ended(&mut self) {
        while let Ok((conn, last)) = self.ended.1.try_recv() {
            let acts = self.questions.ended(conn, last, Instant::now());
            self.acts.extend(acts);
        }
    }

    /// Sets the timer for the next deadline. One that is set for an earlier time is left: a deadline
    /// moves with every piece, and a timer that goes off too early only leads back here.
    fn arm(&mut self) {
        let Some(at) = self.questions.next_wake() else {
            return;
        };
        if self.watched && self.armed.is_some_and(|armed| armed <= at) {
            return;
        }
        let left = at.saturating_duration_since(Instant::now()).as_nanos();
        let deadline = deadline_after(u64::try_from(left).unwrap_or(u64::MAX));
        let set = timer_set(self.timer, deadline).and_then(|()| {
            if !self.watched {
                wait_async(self.timer, SIG_SIGNALED, self.port, KEY_TIMER)?;
                self.watched = true;
            }
            Ok(())
        });
        self.armed = set.is_ok().then_some(at);
        if let Err(e) = set
            && !self.unarmed
        {
            let _ = debug_format(self.log, format_args!("modeld: timer: {e:?}"));
        }
        self.unarmed = set.is_err();
    }

    fn packet(&mut self, server: &mut Server, packet: &Packet) {
        self.take_ended();
        match packet.key {
            KEY_TIMER => {
                self.watched = false;
                self.armed = None;
            }
            KEY_WORKER => {
                let acts = self.questions.told(packet.data[0], Instant::now());
                self.acts.extend(acts);
            }
            key if server.owns(key) => server.dispatch(packet, self),
            _ => {}
        }
    }

    /// The loop, until a `STOP`.
    fn serve(&mut self, server: &mut Server, own: Option<Handle>) -> Result<(), Error> {
        loop {
            self.acts.extend(self.questions.tick(Instant::now()));
            self.run(server);
            self.arm();
            let mut next = port_wait(self.port, WAIT_FOREVER)?;
            for left in (0..=DRAIN).rev() {
                if stop_asked(own, self.port, &next) {
                    // The end of the process closes the connections and ends the threads.
                    self.acts.extend(self.questions.stop(Instant::now()));
                    self.run(server);
                    return Ok(());
                }
                self.packet(server, &next);
                // Answers go out as they come, and the queue stays short.
                self.run(server);
                if left == 0 {
                    break;
                }
                match port_wait(self.port, 0) {
                    Ok(packet) => next = packet,
                    Err(_) => break,
                }
            }
        }
    }
}

/// Tells the loop that there is news of the answer on `conn`: a piece, or the worker's end. A full
/// port is tried again until it takes the packet, because no other will come for this; only
/// `given_up` ends that.
fn tell(port: Handle, conn: u64, given_up: impl Fn() -> bool) {
    let packet = Packet {
        key: KEY_WORKER,
        kind: PACKET_USER,
        reserved: 0,
        data: [conn, 0, 0, 0],
    };
    let mut wait = Duration::from_millis(10);
    while port_queue(port, &packet).is_err() && !given_up() {
        thread::sleep(wait);
        wait = (wait * 2).min(Duration::from_millis(500));
    }
}

/// The helper: breaks the connections of cancelled answers, one after the other.
fn break_all(cancelled: Receiver<Arc<Pipe>>) {
    for pipe in cancelled {
        if let Some(breaks) = pipe.take_break() {
            breaks();
        }
    }
}

/// Whether `packet` is the lifecycle channel's and carries a `STOP` (else it is watched again).
fn stop_asked(own: Option<Handle>, port: Handle, packet: &Packet) -> bool {
    match own {
        Some(own) if packet.key == KEY_LIFECYCLE => {
            sumi_rt::lifecycle::on_packet(own, port, KEY_LIFECYCLE).is_some()
        }
        _ => false,
    }
}

pub fn main() -> ExitCode {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return ExitCode::from(1);
    };
    let Some(outgoing) = boot.take("outgoing") else {
        let _ = debug_write(log, "modeld: a bootstrap handle is missing");
        return ExitCode::from(1);
    };
    let (Ok(port), Ok(timer)) = (port_create(), timer_create()) else {
        let _ = debug_write(log, "modeld: no port or timer");
        return ExitCode::from(3);
    };
    let own = sumi_rt::lifecycle::take();
    if let Some(own) = own
        && let Err(e) = sumi_rt::lifecycle::watch(own, port, KEY_LIFECYCLE)
    {
        let _ = debug_format(log, format_args!("modeld: cannot watch lifecycle: {e:?}"));
    }
    let (breaks, cancelled) = channel();
    let helper = thread::Builder::new()
        .stack_size(HELPER_STACK)
        .spawn(|| break_all(cancelled));
    if let Err(e) = helper {
        let _ = debug_format(log, format_args!("modeld: no helper: {e}"));
        return ExitCode::from(3);
    }
    let mut m = Modeld {
        questions: Questions::default(),
        file: ModelsFile::new(MODELS_PATH),
        acts: VecDeque::new(),
        ended: channel(),
        breaks,
        log,
        port,
        timer,
        armed: None,
        watched: false,
        unarmed: false,
    };
    let Ok(mut server) = Server::new(port, outgoing) else {
        let _ = debug_format(log, format_args!("modeld: cannot serve {PATH}"));
        return ExitCode::from(3);
    };
    server.set_log(log);
    let _ = debug_format(log, format_args!("modeld: serving {PATH}"));
    match m.serve(&mut server, own) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let _ = debug_format(log, format_args!("modeld: port failed: {e:?}"));
            ExitCode::from(4)
        }
    }
}
