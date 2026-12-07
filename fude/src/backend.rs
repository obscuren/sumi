//! Fude's input backend: wraps a line editor and gives it Fude's prompt.

use brush_interactive::{InputBackend, InteractivePrompt, ReadResult, ShellError, ShellRef};

/// Wraps an input backend, replacing brush's `PS1` prompt with Fude's
/// (the `prompt` function, or the default).
pub struct FudeBackend<IB> {
    inner: IB,
}

impl<IB: InputBackend> FudeBackend<IB> {
    /// Wraps `inner`.
    pub const fn new(inner: IB) -> Self {
        Self { inner }
    }
}

impl<IB: InputBackend> InputBackend for FudeBackend<IB> {
    async fn read_line(
        &mut self,
        shell: &ShellRef<impl brush_core::ShellExtensions>,
        mut prompt: InteractivePrompt,
    ) -> Result<ReadResult, ShellError> {
        let text = {
            let shell = shell.lock().await;
            crate::prompt::compose(&shell).await
        };
        prompt.prompt = text;
        self.inner.read_line(shell, prompt).await
    }

    fn get_read_buffer(&self) -> Option<(String, usize)> {
        self.inner.get_read_buffer()
    }

    fn set_read_buffer(&mut self, buffer: String, cursor: usize) {
        self.inner.set_read_buffer(buffer, cursor);
    }
}
