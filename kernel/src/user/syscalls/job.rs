//! Jobs in system calls. Phase 4 has no call that acts on a job alone: a job handle is what
//! `spawn` puts a new process in.

use alloc::sync::Arc;

use sumi_abi::{Error, Handle};

use super::lookup;
use crate::object::Object;
use crate::object::handle::HandleTable;
use crate::object::job::Job;

/// The job `h` names, if `h` holds `required`.
pub(super) fn job(table: &HandleTable, h: Handle, required: u32) -> Result<Arc<Job>, Error> {
    lookup(table, h, required, |object| match object {
        Object::Job(job) => Some(job),
        _ => None,
    })
}
