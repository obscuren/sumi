//! Application services usable without a window or graphics stack.
pub use sumi_app as lifecycle;
pub use sumi_bundle as bundle;
pub use sumi_proto::app::{Instance, Intent, Reply, action, permissions};
pub use sumi_recovery as history;

pub mod prelude {
    pub use crate::{
        Instance, Intent, Reply,
        bundle::Manifest,
        lifecycle::{Delegate, Dispatcher, Launch, Vote},
    };
}
