//! Serve a bounded set of ordinary read operations while a single
//! scoped thread owns the live pool. No connection tables, mutable tree
//! state, allocation bitmaps or watcher state are shared between threads.
use super::*;
use sumi_kurafs_serve::{HistoryPin, RecoveryScope, RestorePlan};
use sumi_proto::{
    BUSY,
    kura::recovery::{Report, Transaction, WIRE},
};

pub struct Task {
    pub conn: u64,
    pub header: Header,
    pub pin: HistoryPin,
    pub home: bool,
    pub destination: Option<Node>,
    pub request: Transaction,
    pub token: Option<Box<RestorePlan>>,
    pub nonce: [u8; 16],
}
type Outcome = Result<(Report, Option<Box<RestorePlan>>), Status>;
impl Task {
    fn perform(self, writer: &mut Fs<PoolDisk>) -> Outcome {
        let scope = RecoveryScope {
            pin: &self.pin,
            home: self.home,
            destination: self.destination,
        };
        match self.token {
            None => {
                let plan = writer.review_restore(&scope, &self.request, self.nonce, now())?;
                Ok((plan.report.clone(), Some(Box::new(plan))))
            }
            Some(plan) => Ok((writer.execute_restore(&scope, &self.request, &plan)?, None)),
        }
    }
}

/// No mutable opens, management, publication, watches or creation of new
/// saved handles from the temporary reader's local pin table. Other operations
/// use normal opener checks and protocol handling. Close always makes progress.
pub struct Reading<'a>(&'a mut Kurafsd);
impl Handler for Reading<'_> {
    fn open_flags(&self) -> u32 {
        dir::OPEN_FLAGS
    }
    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        if open.flags & dir::WRITE_FLAGS != 0
            || open.path.split('/').any(|s| s == ".versions")
            || open
                .from
                .and_then(|id| self.0.conns.get(&id))
                .is_some_and(|c| {
                    matches!(c.at, At::Tree(Node::Saved { .. } | Node::History { .. }))
                })
        {
            return Err(BUSY);
        }
        self.0.open(open)
    }
    fn request(
        &mut self,
        conn: u64,
        msg: &[u8],
        info: &MsgInfo,
        handles: &[Handle],
    ) -> Option<Reply> {
        let Ok(h) = Header::decode(msg) else {
            close(handles);
            return Some(Reply::status(&Header::new(0), BAD_MESSAGE));
        };
        if !matches!(h.ordinal, file::STAT | file::READ | dir::READ_DIR)
            || !self
                .0
                .conns
                .get(&conn)
                .is_some_and(|c| matches!(c.at, At::Tree(_)))
        {
            close(handles);
            return Some(Reply::status(&h, BUSY));
        }
        self.0.request(conn, msg, info, handles)
    }
    fn closed(&mut self, conn: u64) {
        self.0.closed(conn)
    }
}
impl Kurafsd {
    fn during_recovery(
        &mut self,
        task: Task,
        mut service: impl FnMut(&mut Reading<'_>) -> bool,
    ) -> Outcome {
        let view = self.fs.recovery_read_view()?;
        let mut writer = std::mem::replace(&mut self.fs, view);
        let result = std::thread::scope(|scope| {
            // Failure to obtain a worker happens before accepting any changes.
            let handle = std::thread::Builder::new()
                .spawn_scoped(scope, || task.perform(&mut writer))
                .map_err(|_| NO_SPACE)?;
            while !handle.is_finished() && service(&mut Reading(self)) {}
            // An unexpected panic aborts the daemon and forces reopen. Never
            // resume using a writer unwound in an arbitrary tree operation.
            handle.join().unwrap_or_else(|_| std::process::abort())
        });
        // A watch connection could have gone away during publication.
        writer.retain_watches(|key| self.conns.contains_key(&key));
        self.fs = writer;
        result
    }
    pub fn run_recovery(
        &mut self,
        task: Task,
        server: &mut Server,
        mut next: impl FnMut(&mut Server, &mut Reading<'_>) -> bool,
    ) {
        let conn = task.conn;
        let h = task.header;
        let reply = match self.during_recovery(task, |reader| next(server, reader)) {
            Ok((report, plan)) => {
                if let Some(c) = self.conns.get_mut(&conn) {
                    c.pending = plan.map(|p| (p, sumi_rt::clock_get()));
                }
                reply_with(&h, WIRE, |b| report.encode(b))
            }
            Err(s) => Reply::status(&h, s),
        };
        server.send_reply(conn, reply, self);
    }
}
