//! What the terminal has to tell the desktop. The channel is short, and a
//! desktop that is busy does not read. That is no reason to end a shell. So what
//! does not fit waits here, in its order.
use std::collections::VecDeque;
use sumi_abi::Error;
use sumi_exchange::wire::Message;

/// More than 64 clicks that waited together can need.
const MAX: usize = 256;
/// Texts that wait at a time. A desktop asks for one, and for the next one when it
/// has that.
const TEXTS: usize = 4;
const RETRY_NS: u64 = 20_000_000;

#[derive(Default)]
pub struct Outbox {
    waiting: VecDeque<Message>,
    retry: Option<u64>,
}
impl Outbox {
    /// For what the person can do again. Nothing new of that kind begins while
    /// the desktop reads nothing, so this has a bound in memory. All that
    /// belongs to something that has begun is taken without this question.
    pub fn has_room(&self) -> bool {
        self.waiting.len() < MAX
    }
    pub fn push(&mut self, m: Message) {
        // A motion that waits says as much as two.
        if m != Message::DragMotion || self.waiting.back() != Some(&m) {
            self.waiting.push_back(m)
        }
    }
    /// The answer to a question of the desktop, which can ask as often as it
    /// likes and read nothing. Then it gets the refusal, and in the end nothing.
    /// It waits for 2 seconds at most and takes that for a refusal too.
    pub fn answer(&mut self, m: Message, refusal: Message) {
        let is_text = |m: &&Message| matches!(m, Message::Data(..));
        if self.has_room() {
            let full = self.waiting.iter().filter(is_text).count() >= TEXTS;
            self.push(if full && is_text(&&m) { refusal } else { m })
        }
    }
    /// Sends what fits. An error is the end of the channel.
    pub fn flush(
        &mut self,
        now: u64,
        mut send: impl FnMut(&Message) -> Result<(), Error>,
    ) -> Result<(), Error> {
        if self.retry.is_some_and(|at| now < at) {
            return Ok(());
        }
        self.retry = None;
        while let Some(m) = self.waiting.front() {
            match send(m) {
                Ok(()) => self.waiting.pop_front(),
                Err(Error::ShouldWait | Error::NoMemory) => {
                    self.retry = Some(now.saturating_add(RETRY_NS));
                    break;
                }
                Err(e) => return Err(e),
            };
        }
        Ok(())
    }
    /// Call `flush` then, also if nothing else happens.
    pub fn deadline(&self) -> u64 {
        self.retry.unwrap_or(u64::MAX)
    }
}
#[cfg(test)]
mod tests;
