//! Fude's input backend: wraps a line editor and gives it Fude's prompt, with hooks around each
//! read (on Sumi the launcher's runs: plan 7e Task 3).

use std::sync::Arc;

use brush_interactive::{InputBackend, InteractivePrompt, ReadResult, ShellError, ShellRef};

/// What happens around each line read.
pub trait LineHooks: Send + Sync {
    /// The prompt is composed and the editor is about to read.
    fn before_read(&self);

    /// A line (or a bound command) was read and is about to run.
    fn after_read(&self);
}

/// Wraps an input backend, replacing brush's `PS1` prompt with Fude's
/// (the `prompt` function, or the default).
pub struct FudeBackend<IB> {
    inner: IB,
    hooks: Option<Arc<dyn LineHooks>>,
}

impl<IB: InputBackend> FudeBackend<IB> {
    /// Wraps `inner`.
    pub const fn new(inner: IB) -> Self {
        Self { inner, hooks: None }
    }

    /// Calls `hooks` around each read.
    #[must_use]
    pub fn with_hooks(mut self, hooks: Arc<dyn LineHooks>) -> Self {
        self.hooks = Some(hooks);
        self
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
        if let Some(hooks) = &self.hooks {
            hooks.before_read();
        }
        let read = self.inner.read_line(shell, prompt).await;
        if let (Some(hooks), Ok(ReadResult::Input(_) | ReadResult::BoundCommand(_))) =
            (&self.hooks, &read)
        {
            hooks.after_read();
        }
        read
    }

    fn get_read_buffer(&self) -> Option<(String, usize)> {
        self.inner.get_read_buffer()
    }

    fn set_read_buffer(&mut self, buffer: String, cursor: usize) {
        self.inner.set_read_buffer(buffer, cursor);
    }
}
