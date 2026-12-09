//! Async pipe reading utilities for non-Unix platforms.
//!
//! Uses a blocking task of the shell's spawner for the I/O operation only,
//! not for the entire subshell execution (Sumi patch 6: the spawner's, so an
//! embedder's that cannot start a thread fails the read with an error, where
//! tokio's blocking pool would panic).

use std::io::{self, Read};

use crate::{error, extensions::TaskSpawner};

pub(crate) struct AsyncPipeReader {
    inner: Option<std::io::PipeReader>,
}

impl AsyncPipeReader {
    pub(crate) fn new(fd: std::io::PipeReader) -> io::Result<Self> {
        Ok(Self { inner: Some(fd) })
    }

    /// Reads until all writers have closed the pipe, on a blocking task of `spawner`.
    pub(crate) async fn read_to_string(
        &mut self,
        spawner: &impl TaskSpawner,
    ) -> Result<String, error::Error> {
        let Some(reader) = self.inner.take() else {
            return Ok(String::new());
        };

        let read = spawner
            .spawn_blocking(async move {
                let mut s = String::new();
                { reader }.read_to_string(&mut s)?;
                Ok::<_, io::Error>(s)
            })
            .await;
        Ok(read.await??)
    }
}
