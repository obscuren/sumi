//! One-shot faults for the disposable desktop fixture. Only a direct
//! presentation can move an armed fault to the sole live control request.
use super::{Handle, SEAT, debug_format, debug_write};
pub use sumi_proto::scanout::fault::Fault;
use sumi_virtio::gpu::{
    ATTACH, CREATE_2D, DETACH, FLUSH, OUT_OF_MEMORY, SET_SCANOUT, TRANSFER, UNREF,
};

#[derive(PartialEq, Eq)]
pub enum Injection {
    Idle,
    Armed(Fault),
    Pending(Fault),
    Recheck,
}

fn mark(log: Handle, fault: Fault) {
    let _ = debug_format(log, format_args!("injected GPU fault {fault:?}"));
}

fn crash(log: Handle, fault: Fault) -> ! {
    mark(log, fault);
    // Deliberately leave reset and DMA quarantine to devd and the kernel.
    sumi_rt::exit(3)
}

impl Injection {
    pub fn disarm(&mut self) {
        // A simulated stall or missed interrupt has already happened.
        // Leave the actual request live through the usual drain or reset.
        if !matches!(
            self,
            Self::Pending(Fault::Stuck | Fault::LostIrq) | Self::Recheck
        ) {
            *self = Self::Idle;
        }
    }

    pub fn resource(&self, log: Handle, id: u32, fault: Fault) {
        // Crash midway through the pair, with the first image still pinned.
        if id == SEAT[1] && *self == Self::Armed(fault) {
            crash(log, fault);
        }
    }

    pub fn setup(&self, log: Handle, op: u32, body: &[u32], status: u32) {
        if status == OUT_OF_MEMORY {
            return;
        }
        let fault = match op {
            CREATE_2D => Fault::Create,
            ATTACH => Fault::Attach,
            DETACH => Fault::Detach,
            UNREF => Fault::Unref,
            _ => return,
        };
        // All four validated command bodies start with the resource ID.
        self.resource(log, body[0], fault);
    }

    pub fn published(&mut self, log: Handle, id: u32, op: u32) {
        let Self::Armed(fault) = *self else { return };
        if !SEAT.contains(&id) {
            return;
        }
        match (op, fault) {
            (TRANSFER, Fault::Stuck | Fault::LostIrq) => mark(log, fault),
            (TRANSFER, Fault::StaleFence | Fault::Transfer)
            | (SET_SCANOUT, Fault::Select)
            | (FLUSH, Fault::Flush) => {}
            _ => return,
        }
        *self = Self::Pending(fault);
    }

    pub fn timed_recheck(&mut self) {
        if *self == Self::Pending(Fault::LostIrq) {
            *self = Self::Recheck;
        }
    }

    /// Hide the used entry from immediate and IRQ-driven polls. A port
    /// timeout permits exactly one poll, even if the ring is still empty.
    pub fn withhold(&mut self) -> bool {
        match self {
            Self::Pending(Fault::Stuck | Fault::LostIrq) => true,
            Self::Recheck => {
                *self = Self::Pending(Fault::LostIrq);
                false
            }
            _ => false,
        }
    }

    pub fn response(&mut self, log: Handle, words: &mut [u32; 12]) {
        if *self == Self::Pending(Fault::StaleFence) {
            words[2] ^= 1;
            mark(log, Fault::StaleFence);
            *self = Self::Idle;
        }
    }

    pub fn completed(&mut self, log: Handle) {
        match *self {
            Self::Pending(Fault::LostIrq) => {
                let _ = debug_write(log, "GPU lost IRQ recovered on timed recheck");
                *self = Self::Idle;
            }
            Self::Pending(fault) => crash(log, fault),
            _ => {}
        }
    }
}
