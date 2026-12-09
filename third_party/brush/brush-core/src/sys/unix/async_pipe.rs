//! Async pipe reading utilities for Unix.

use std::io;
use std::os::unix::io::OwnedFd;

use tokio::net::unix::pipe;

use crate::{error, extensions::TaskSpawner};

pub(crate) struct AsyncPipeReader(pipe::Receiver);

impl AsyncPipeReader {
    pub(crate) fn new(reader: std::io::PipeReader) -> io::Result<Self> {
        Ok(Self(pipe::Receiver::from_file(std::fs::File::from(
            OwnedFd::from(reader),
        ))?))
    }

    /// Reads until all writers have closed the pipe. `_spawner` is the other
    /// platforms' (Sumi patch 6): here tokio's I/O driver reads.
    pub(crate) async fn read_to_string(
        &mut self,
        _spawner: &impl TaskSpawner,
    ) -> Result<String, error::Error> {
        use tokio::io::AsyncReadExt;
        let mut s = String::new();
        self.0.read_to_string(&mut s).await?;
        Ok(s)
    }
}
