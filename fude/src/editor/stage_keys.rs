//! Moving by pipeline stage: Alt+← and Alt+→ jump to the start of the
//! previous or next stage (the commands between `|`, `&&`, `;`…).
//!
//! reedline's key bindings are fixed events, but a stage jump depends on the
//! line, so this edit mode wraps Emacs and reads the line from a mirror the
//! highlighter updates on every repaint.

use std::sync::{Arc, Mutex};

use reedline::{EditCommand, EditMode, Emacs, PromptEditMode, ReedlineEvent, ReedlineRawEvent};

/// The line and cursor as last painted.
pub type Mirror = Arc<Mutex<(String, usize)>>;

/// Emacs editing plus stage jumps.
pub struct StageKeys {
    emacs: Emacs,
    mirror: Mirror,
}

impl StageKeys {
    /// Wraps `emacs`, reading the line from `mirror`.
    pub const fn new(emacs: Emacs, mirror: Mirror) -> Self {
        Self { emacs, mirror }
    }
}

/// The edit for a stage jump: `forward` or back, from the mirrored line.
#[must_use]
pub fn stage_jump(line: &str, cursor: usize, forward: bool) -> ReedlineEvent {
    let position = if forward {
        crate::stages::next_stage(line, cursor)
    } else {
        crate::stages::previous_stage(line, cursor)
    };
    ReedlineEvent::Edit(vec![EditCommand::MoveToPosition {
        position,
        select: false,
    }])
}

impl EditMode for StageKeys {
    fn parse_event(&mut self, event: ReedlineRawEvent) -> ReedlineEvent {
        let ev: crossterm::event::Event = event.into();
        if let crossterm::event::Event::Key(k) = &ev
            && k.modifiers == crossterm::event::KeyModifiers::ALT
            && matches!(
                k.code,
                crossterm::event::KeyCode::Left | crossterm::event::KeyCode::Right
            )
        {
            let forward = k.code == crossterm::event::KeyCode::Right;
            let (line, cursor) = self
                .mirror
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            return stage_jump(&line, cursor, forward);
        }
        match ReedlineRawEvent::try_from(ev) {
            Ok(raw) => self.emacs.parse_event(raw),
            Err(()) => ReedlineEvent::None,
        }
    }

    fn edit_mode(&self) -> PromptEditMode {
        self.emacs.edit_mode()
    }

    fn handle_mode_specific_event(&mut self, event: ReedlineEvent) -> reedline::EventStatus {
        self.emacs.handle_mode_specific_event(event)
    }
}
