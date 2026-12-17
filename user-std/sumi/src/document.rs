//! Scoped document access for both graphical and console clients. Names are
//! display-only. The provider keeps parent directories and paths private.
pub use sumi_proto::{
    dir::publish::{LIMIT, Prior},
    file::StatReply,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Denied,
    Cancelled,
    Conflict,
    Failed,
    TooLarge,
    /// Publication may have committed. Resolve by reopening, never retry blindly.
    Uncertain,
    Busy,
    Stale,
}
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Identity {
    service: u64,
    file: u64,
}

impl Identity {
    fn verified(stat: &StatReply, size: usize) -> Result<Self> {
        if stat.kind != sumi_proto::kind::FILE
            || stat.service_id == 0
            || stat.file_id == 0
            || stat.size != size as u64
        {
            return Err(Error::Invalid);
        }
        Ok(Self {
            service: stat.service_id,
            file: stat.file_id,
        })
    }
}

/// A timestamp alone cannot detect two writes within one clock tick.
#[derive(Debug, PartialEq, Eq)]
pub struct Version {
    id: Identity,
    mtime_ns: u64,
    bytes: Vec<u8>,
}
impl Version {
    pub fn new(stat: StatReply, bytes: Vec<u8>) -> Result<Self> {
        Ok(Self {
            id: Identity::verified(&stat, bytes.len())?,
            mtime_ns: stat.mtime_ns,
            bytes,
        })
    }
    pub fn identity(&self) -> Identity {
        self.id
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn prior(&self) -> Prior<'_> {
        Prior {
            service: self.id.service,
            file: self.id.file,
            mtime_ns: self.mtime_ns,
            bytes: &self.bytes,
        }
    }
}

/// Returned only after picker approval. None for prior means create exclusively.
pub struct Destination<H> {
    pub handle: H,
    pub display_name: String,
    pub prior: Option<Version>,
}

pub trait Provider {
    /// An owned, account-bound capability to exactly one selected object.
    type Handle;
    /// Read one consistent snapshot, authenticating the service and identity.
    fn read(&mut self, handle: &mut Self::Handle) -> Result<(String, Version)>;
    /// Cancellation or denial must issue no destination grant.
    fn pick_save(&mut self) -> Result<Destination<Self::Handle>>;
    /// Atomically compare identity, time and bytes (or require absence) and
    /// publish all bytes. Return the committed stat and bind the capability
    /// to the result. A lost commit reply is Uncertain, never a retry.
    fn publish(
        &mut self,
        handle: &mut Self::Handle,
        prior: Option<Prior<'_>>,
        bytes: &[u8],
    ) -> Result<StatReply>;
}

pub struct Document<H> {
    handle: H,
    name: String,
    version: Version,
    uncertain: bool,
}

impl<H> Document<H> {
    pub fn open(provider: &mut impl Provider<Handle = H>, mut handle: H) -> Result<Self> {
        let (name, version) = provider.read(&mut handle)?;
        Ok(Self {
            handle,
            name,
            version,
            uncertain: false,
        })
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn version(&self) -> &Version {
        &self.version
    }
    pub fn identity(&self) -> Identity {
        self.version.identity()
    }

    pub fn save(&mut self, provider: &mut impl Provider<Handle = H>, bytes: &[u8]) -> Result<()> {
        if self.uncertain {
            return Err(Error::Uncertain);
        }
        match publish(provider, &mut self.handle, Some(&self.version), bytes) {
            Ok(version) => {
                self.version = version;
                Ok(())
            }
            Err(e) => {
                self.uncertain = e == Error::Uncertain;
                Err(e)
            }
        }
    }

    /// The caller can exclude destinations already open in a different
    /// buffer. Never use a fresh picker version to bypass a source conflict.
    pub fn save_as(
        provider: &mut impl Provider<Handle = H>,
        source: Option<&Self>,
        bytes: &[u8],
        occupied: impl FnOnce(Identity) -> bool,
    ) -> Result<Self> {
        let Destination {
            mut handle,
            display_name,
            prior,
        } = provider.pick_save()?;
        if let Some(selected) = &prior
            && (occupied(selected.id)
                || source.is_some_and(|s| {
                    s.identity() == selected.id && (s.uncertain || s.version != *selected)
                }))
        {
            return Err(Error::Conflict);
        }
        let version = publish(provider, &mut handle, prior.as_ref(), bytes)?;
        Ok(Self {
            handle,
            name: display_name,
            version,
            uncertain: false,
        })
    }
}

fn publish<P: Provider>(
    provider: &mut P,
    handle: &mut P::Handle,
    prior: Option<&Version>,
    bytes: &[u8],
) -> Result<Version> {
    if bytes.len() > LIMIT || prior.is_some_and(|v| v.bytes.len() > LIMIT) {
        return Err(Error::TooLarge);
    }
    let stat = provider.publish(handle, prior.map(Version::prior), bytes)?;
    Version::new(stat, bytes.to_owned()).map_err(|_| Error::Uncertain)
}
#[cfg(test)]
mod tests;

pub mod private;
pub mod selected;
