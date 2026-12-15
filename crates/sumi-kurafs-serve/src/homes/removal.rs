//! Match accountd's ready marker, including a partially completed rename
//! sequence. Public /etc copies are never evidence of retirement.
use super::*;
use alloc::collections::BTreeSet;
use sumi_accounts::files::{parse_passwd, parse_retired};
use sumi_proto::BUSY;

struct Record {
    passwd: String,
    users: Vec<sumi_accounts::User>,
    retired: BTreeSet<u32>,
}
impl<D: Disk> Fs<D> {
    fn record_text(
        &mut self,
        vol: VolId,
        file: &str,
        marked: bool,
    ) -> Result<Option<String>, Status> {
        let mut obj = None;
        if marked {
            obj = self
                .pool
                .lookup(vol, ROOT_OBJ, format!("{file}.new").as_bytes())
                .map_err(status)?;
        }
        if obj.is_none() {
            obj = self
                .pool
                .lookup(vol, ROOT_OBJ, file.as_bytes())
                .map_err(status)?;
        }
        let Some(obj) = obj else { return Ok(None) };
        let st = self.pool.stat(vol, obj).map_err(status)?;
        if st.kind != ObjKind::File || st.size > 2 << 20 {
            return Err(IO);
        }
        let mut buf = Vec::new();
        buf.try_reserve_exact(st.size as usize)
            .map_err(|_| sumi_proto::NO_SPACE)?;
        buf.resize(st.size as usize, 0);
        let mut done = 0;
        while let Some(rest) = buf.get_mut(done..).filter(|r| !r.is_empty()) {
            let n = self
                .pool
                .read(vol, obj, done as u64, rest)
                .map_err(status)?;
            if n == 0 {
                return Err(IO);
            }
            done += n;
        }
        Ok(Some(String::from_utf8(buf).map_err(|_| IO)?))
    }

    fn home_record(&mut self) -> Result<Option<Record>, Status> {
        let Some(v) = self.volume_id("service/accountd")? else {
            return Ok(None);
        };
        if !self
            .pool
            .volumes()
            .map_err(status)?
            .iter()
            .any(|a| a.id == v && a.kind == VolumeKind::Service)
        {
            return Err(IO);
        }
        let marker = self
            .pool
            .lookup(v, ROOT_OBJ, b"new.ready")
            .map_err(status)?;
        if let Some(obj) = marker {
            let st = self.pool.stat(v, obj).map_err(status)?;
            if st.size != 0 || st.kind != ObjKind::File {
                return Err(IO);
            }
        }
        let passwd = self.record_text(v, "passwd", marker.is_some())?;
        let retired = self.record_text(v, "retired", marker.is_some())?;
        if passwd.is_none() && retired.is_none() && marker.is_none() {
            return Ok(None);
        }
        let passwd = passwd.ok_or(IO)?;
        let retired = parse_retired(&retired.ok_or(IO)?).map_err(|_| IO)?;
        let users = parse_passwd(&passwd).map_err(|_| IO)?;
        let mut uids = BTreeSet::new();
        let mut names = BTreeSet::new();
        if users.is_empty()
            || users
                .iter()
                .any(|u| !uids.insert(u.uid) || !names.insert(&u.name))
        {
            return Err(IO);
        }
        Ok(Some(Record {
            passwd,
            users,
            retired,
        }))
    }
    /// Called only on accountd's private storage root. No removal or
    /// replacement is admitted while a prior outcome is unresolved.
    pub fn prepare_removal(
        &mut self,
        name: &str,
        uid: u32,
        recursive: bool,
        skel: &[SkelEntry],
        now: u64,
    ) -> Result<(), Status> {
        if !self.pool.pending_homes().map_err(status)?.is_empty() {
            return Err(BUSY);
        }
        let r = self.home_record()?.ok_or(IO)?;
        if sumi_accounts::system_account(uid)
            || !r.users.iter().any(|u| u.uid == uid && u.name == name)
        {
            return Err(BAD_MESSAGE);
        }
        match self.check_removal(name, uid, recursive, skel) {
            Ok(v) => {
                // Preserve BUSY for session and other transient conflicts.
                // Only report history after verifying the name, uid and contents.
                if self.pool.has_history(v) {
                    return Err(sumi_proto::HAS_HISTORY);
                }
                self.pool
                    .prepare_home(v, uid, now)
                    .map_err(|e| if e == Error::Busy { BUSY } else { status(e) })?;
                self.watch_detach(v);
                Ok(())
            }
            Err(NOT_FOUND) => Ok(()),
            Err(s) => Err(s),
        }
    }

    /// Run before boot-time seeding and on accountd restart. No authoritative
    /// record means no decision, including for a storage volume still empty.
    pub fn reconcile_homes(&mut self, now: u64) -> Result<Option<String>, Status> {
        let tickets = self.pool.pending_homes().map_err(status)?;
        let Some(record) = self.home_record()? else {
            return if tickets.is_empty() {
                Ok(None)
            } else {
                Err(IO)
            };
        };
        for ticket in tickets {
            if sumi_accounts::system_account(ticket.uid) {
                return Err(IO);
            }
            // accountd reserves a newly issued number for life, even
            // while active. Absence and retirement are both required.
            let retired = match record.users.iter().find(|u| u.uid == ticket.uid) {
                Some(u) if u.name == ticket.name => false,
                None if record.retired.contains(&ticket.uid) => true,
                _ => return Err(IO),
            };
            self.pool
                .resolve_home(&ticket, retired, now)
                .map_err(status)?;
        }
        Ok(Some(record.passwd))
    }
}
