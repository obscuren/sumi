//! One in-flight operation per event loop. Only the work and its owned
//! result cross threads. The callback stays with the original UI.
type Payload = Box<dyn std::any::Any + Send>;
type Complete = Box<dyn FnOnce(Option<Payload>)>;
type Work = Box<dyn FnOnce() -> Payload + Send>;
pub(super) type Prepare = Box<dyn Fn() -> Option<Background>>;

/// A single operation prepared by [super::App::on_background].
/// Completion runs on the UI thread, with None if the thread could not
/// start. The callback is dropped when the loop exits. Already started
/// work may still finish, so check the document generation in the callback
/// and arrange cancellation in the worker when needed.
#[cfg_attr(not(any(test, target_os = "sumi")), allow(dead_code))]
pub struct Background {
    work: Work,
    complete: Complete,
}

impl Background {
    pub fn new<T: Send + 'static>(
        work: impl FnOnce() -> T + Send + 'static,
        complete: impl FnOnce(Option<T>) + 'static,
    ) -> Self {
        Self {
            work: Box::new(move || Box::new(work())),
            complete: Box::new(move |result| {
                complete(result.and_then(|value| value.downcast::<T>().ok().map(|v| *v)))
            }),
        }
    }
}

#[cfg(any(test, target_os = "sumi"))]
#[derive(Default)]
struct Slot {
    pending: Option<Complete>,
    ready: Option<Payload>,
}

#[cfg(any(test, target_os = "sumi"))]
impl Slot {
    // A completion can decide a deferred close. Drain lifecycle events
    // again before preparing more work or blocking on the kernel port.
    fn pump(&mut self, prepare: &Prepare, spawn: impl FnOnce(Work) -> bool) -> bool {
        if let Some(result) = self.ready.take()
            && let Some(complete) = self.pending.take()
        {
            complete(Some(result));
            return true;
        }
        if self.pending.is_none()
            && let Some(job) = prepare()
        {
            if spawn(job.work) {
                self.pending = Some(job.complete);
            } else {
                (job.complete)(None);
                return true;
            }
        }
        false
    }
}

#[cfg(target_os = "sumi")]
use sumi::lifecycle::inbox::{Inbox, Sender, Wake};

#[cfg(target_os = "sumi")]
pub(super) struct Events {
    inbox: Inbox<Payload>,
    sender: std::sync::Arc<Sender<Payload>>,
    slot: Slot,
}

#[cfg(target_os = "sumi")]
impl Events {
    pub(super) fn new() -> Result<Self, sumi_rt::Error> {
        let (inbox, sender) = Inbox::new()?;
        Ok(Self {
            inbox,
            sender: std::sync::Arc::new(sender),
            slot: Slot::default(),
        })
    }

    pub(super) fn port(&self) -> sumi_rt::Handle {
        self.inbox.port()
    }

    pub(super) fn pump(&mut self, prepare: &Prepare) -> bool {
        self.slot.pump(prepare, |work| {
            let tx = self.sender.clone();
            std::thread::Builder::new()
                .spawn(move || {
                    // Exactly one result fits. If the receiver is gone,
                    // dropping this result cannot invoke the UI callback.
                    let _ = tx.send(work());
                })
                .is_ok()
        })
    }

    /// The key of what is ready. `None` sends the loop round again: a result came in, or it is
    /// `until`. Something is to be done then even if nothing arrived: a window asks again for what
    /// was refused, input has waited long enough for the clipboard, or a kept description is dropped.
    pub(super) fn wait(&mut self, until: u64) -> Result<Option<u64>, sumi_rt::Error> {
        match self.inbox.wait(until) {
            Ok(Wake::Ready(key)) => Ok(Some(key)),
            Ok(Wake::Message(result)) => {
                self.slot.ready = Some(result);
                Ok(None)
            }
            Err(sumi_rt::Error::TimedOut) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, rc::Rc};

    #[test]
    fn only_one_job_runs_and_only_the_ui_delivers_its_result() {
        let ui = std::thread::current().id();
        let calls = Rc::new(Cell::new(0));
        let queued = Rc::new(Cell::new(true));
        let prepare: Prepare = Box::new({
            let calls = calls.clone();
            let queued = queued.clone();
            move || {
                let calls = calls.clone();
                queued.replace(false).then(|| {
                    Background::new(
                        move || {
                            assert_ne!(std::thread::current().id(), ui);
                            42
                        },
                        move |result| {
                            assert_eq!(std::thread::current().id(), ui);
                            assert_eq!(result, Some(42));
                            calls.set(calls.get() + 1);
                        },
                    )
                })
            }
        });
        let mut slot = Slot::default();
        let mut worker = None;
        slot.pump(&prepare, |work| {
            worker = Some(std::thread::spawn(work));
            true
        });
        let busy: Prepare = Box::new(|| panic!("busy slot polled"));
        assert!(!slot.pump(&busy, |_| unreachable!()));
        slot.ready = Some(worker.unwrap().join().unwrap());
        assert_eq!(calls.get(), 0);
        assert!(slot.pump(&busy, |_| unreachable!()));
        assert!(!slot.pump(&prepare, |_| unreachable!()));
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn direct_peer_loss_notifies_once_before_a_late_worker_returns() {
        use super::super::{Closing, Observer, direct_event, next_event};
        use sumi::{
            Intent,
            lifecycle::{Dispatcher, Event, Launch},
        };
        let mut app = Dispatcher::new(Launch {
            reason: Intent::Direct,
            instance: None,
            window: 0,
            generation: 0,
        });
        let losses = Rc::new(Cell::new(0));
        let count = losses.clone();
        let mut observer: Option<Observer> = Some(Box::new(move |event| {
            if matches!(event, Event::DesktopLost) {
                count.set(count.get() + 1);
            }
        }));
        let mut closing = Closing::default();
        let mut poll = |app: &mut Dispatcher<()>| next_event(app, &mut observer, &mut closing);
        while let Some(event) = poll(&mut app) {
            if matches!(event, Event::DidFinishLaunching(_)) {
                assert!(app.attach_direct(1, 4));
            }
        }
        app.opened();
        assert!(matches!(poll(&mut app), Some(Event::DidOpen(4))));
        let mut late = None;
        let mut slot = Slot::default();
        let prepare: Prepare =
            Box::new(|| Some(Background::new(|| (), |_| panic!("late callback"))));
        slot.pump(&prepare, |work| {
            late = Some(work);
            true
        });
        assert!(
            direct_event::<()>(&mut app, || Err(crate::Error::Platform(
                -8, // sumi_abi::Error::PeerClosed on the wire
            )))
            .is_none()
        );
        assert!(matches!(poll(&mut app), Some(Event::DesktopLost)));
        assert!(app.ended());
        assert!(poll(&mut app).is_none());
        drop(slot);
        drop(late.unwrap()());
        assert_eq!(losses.get(), 1);
    }

    #[test]
    fn failed_spawn_reports_once_and_exit_discards_late_completion() {
        let failed = Rc::new(Cell::new(0));
        let prepare: Prepare = Box::new({
            let failed = failed.clone();
            move || {
                let failed = failed.clone();
                Some(Background::new(
                    || 1,
                    move |result| {
                        assert!(result.is_none());
                        failed.set(failed.get() + 1);
                    },
                ))
            }
        });
        let mut slot = Slot::default();
        assert!(slot.pump(&prepare, |_| false));
        assert_eq!(failed.get(), 1);
        let mut late = None;
        slot.pump(&prepare, |work| {
            late = Some(work);
            true
        });
        drop(slot);
        drop(late.unwrap()());
        assert_eq!(failed.get(), 1);
    }
}
