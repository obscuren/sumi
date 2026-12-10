//! The event source on Sumi (Sumi's own file: third_party/crossterm/SUMI.md).
//!
//! Keys come as bytes on the console terminal's key input
//! (`std::os::sumi::terminal::current()`), parsed by Unix's escape parser; a resize is an event
//! on the job connection (Sumi has no `SIGWINCH`). No `mio`, no signals.

use std::os::sumi::terminal::{self, Ready, Terminal};
use std::{collections::VecDeque, io, time::Duration};

use crate::event::{
    source::EventSource, sys::unix::parse::parse_event, timeout::PollTimeout, Event, InternalEvent,
};

// As Unix's: the console writes a key's bytes at once, and a paste in pieces.
const TTY_BUFFER_SIZE: usize = 1_024;

pub(crate) struct SumiInternalEventSource {
    parser: Parser,
    tty_buffer: [u8; TTY_BUFFER_SIZE],
}

fn current() -> io::Result<&'static Terminal> {
    terminal::current().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotConnected,
            "the program has no console terminal",
        )
    })
}

impl SumiInternalEventSource {
    pub fn new() -> io::Result<Self> {
        current()?;
        Ok(SumiInternalEventSource {
            parser: Parser::default(),
            tty_buffer: [0u8; TTY_BUFFER_SIZE],
        })
    }
}

impl EventSource for SumiInternalEventSource {
    fn try_read(&mut self, timeout: Option<Duration>) -> io::Result<Option<InternalEvent>> {
        if let Some(event) = self.parser.next() {
            return Ok(Some(event));
        }

        // Asked each time: a shell may set its terminal after the source was made.
        let terminal = current()?;
        let timeout = PollTimeout::new(timeout);

        loop {
            match terminal.wait(timeout.leftover())? {
                Ready::TimedOut => return Ok(None),
                Ready::Event => {
                    if let Some(terminal::Event::Resized(size)) = terminal.next_event() {
                        return Ok(Some(InternalEvent::Event(Event::Resize(
                            size.cols, size.rows,
                        ))));
                    }
                }
                Ready::Input => {
                    // Something is there (or the input ended): this does not wait.
                    let read_count = terminal.read_input(&mut self.tty_buffer)?;
                    if read_count == 0 {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "the terminal's key input ended",
                        ));
                    }
                    self.parser.advance(
                        &self.tty_buffer[..read_count],
                        read_count == TTY_BUFFER_SIZE,
                    );
                    if let Some(event) = self.parser.next() {
                        return Ok(Some(event));
                    }
                }
            }

            // Processing above can take some time, check if timeout expired
            if timeout.elapsed() {
                return Ok(None);
            }
        }
    }

}

//
// Following `Parser` structure is the one of `source/unix/mio.rs` (which is built for Unix
// only, with `mio`).
//
#[derive(Debug)]
struct Parser {
    buffer: Vec<u8>,
    internal_events: VecDeque<InternalEvent>,
}

impl Default for Parser {
    fn default() -> Self {
        Parser {
            buffer: Vec::with_capacity(256),
            internal_events: VecDeque::with_capacity(128),
        }
    }
}

impl Parser {
    fn advance(&mut self, buffer: &[u8], more: bool) {
        for (idx, byte) in buffer.iter().enumerate() {
            let more = idx + 1 < buffer.len() || more;

            self.buffer.push(*byte);

            match parse_event(&self.buffer, more) {
                Ok(Some(ie)) => {
                    self.internal_events.push_back(ie);
                    self.buffer.clear();
                }
                Ok(None) => {
                    // Event can't be parsed, because we don't have enough bytes for
                    // the current sequence. Keep the buffer and process next bytes.
                }
                Err(_) => {
                    // Event can't be parsed (not enough parameters, parameter is not a number, ...).
                    // Clear the buffer and continue with another sequence.
                    self.buffer.clear();
                }
            }
        }
    }
}

impl Iterator for Parser {
    type Item = InternalEvent;

    fn next(&mut self) -> Option<Self::Item> {
        self.internal_events.pop_front()
    }
}
