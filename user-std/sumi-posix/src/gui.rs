//! Single-reader, single-window application ABI. The main thread owns the
//! dispatcher and transport. No C callback runs under a Rust borrow.
use alloc::{boxed::Box, collections::VecDeque};
use core::ops::ControlFlow;
use core::sync::atomic::{AtomicU64, Ordering};
use sumi_app::{Dispatcher, Event, Launch, Token, Vote};
use sumi_proto::{BAD_MESSAGE, BUSY, Status, UNAVAILABLE, app::Intent};
use sumi_rt::Handle;
use sumi_window::{Event as Wire, Window};

mod broker;
use broker::{Broker, Owned};

static APPLICATION: AtomicU64 = AtomicU64::new(0);
static SURFACE: AtomicU64 = AtomicU64::new(0);
pub(crate) fn install(direct: Option<Handle>, application: Option<Handle>, window: Option<Handle>) {
    match (direct, application, window) {
        (Some(h), None, None) => SURFACE.store(h.0, Ordering::Release),
        (None, Some(a), Some(w)) => {
            APPLICATION.store(a.0, Ordering::Relaxed);
            SURFACE.store(w.0, Ordering::Release);
        }
        _ => {
            for h in [direct, application, window].into_iter().flatten() {
                drop(Owned(h));
            }
        }
    }
}
type Result<T> = core::result::Result<T, Status>;
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Record {
    object: usize,
    id: u64,
    pixels: usize,
    kind: u32,
    width: u32,
    height: u32,
    scale: u32,
    code: u32,
    mods: u32,
    x: i32,
    y: i32,
    value: i32,
}
const _: () = assert!(core::mem::size_of::<Record>() == 64);
struct Bridge {
    app: Dispatcher<()>,
    request: Option<Owned>,
    broker: Option<Broker>,
    window: Option<Window>,
    shown: bool,
    draw: bool,
    serial: u64,
    size: (u32, u32, u32),
    queue: VecDeque<Record>,
    last: u64,
    pending: Option<(u32, Option<Token>)>,
    deferred: Option<(u64, Token)>,
    frame_seq: u64,
    frame: Option<u64>,
    painted: bool,
    close_pending: bool,
}
impl Bridge {
    fn new() -> Result<Self> {
        let h = SURFACE.swap(0, Ordering::AcqRel);
        if h == 0 {
            return Err(UNAVAILABLE);
        }
        let request = Some(Owned(Handle(h)));
        let (broker, launch) = match APPLICATION.swap(0, Ordering::AcqRel) {
            0 => (
                None,
                Launch {
                    reason: Intent::Direct,
                    instance: None,
                    generation: 0,
                    window: 0,
                },
            ),
            a => {
                let (broker, launch) = Broker::start(Owned(Handle(a)))?;
                (Some(broker), launch)
            }
        };
        Ok(Self {
            app: Dispatcher::new(launch),
            request,
            broker,
            window: None,
            shown: false,
            draw: false,
            serial: 0,
            size: (0, 0, 1),
            queue: VecDeque::new(),
            last: 0,
            pending: None,
            deferred: None,
            frame_seq: 0,
            frame: None,
            painted: false,
            close_pending: false,
        })
    }
    fn create(&mut self, r: &Record, title: &str) -> Result<()> {
        if !matches!(self.pending, Some((2, _))) {
            return Err(BUSY);
        }
        let request = self.request.take().ok_or(BUSY)?;
        let h = request.0;
        core::mem::forget(request);
        let connect = if self.broker.is_some() {
            Window::connect
        } else {
            Window::direct_from
        };
        let w = connect(h, title, r.width, r.height)?;
        let (g, id) = w.identity();
        let attached = if self.broker.is_some() {
            self.app.attach_brokered(g, id)
        } else {
            self.app.attach_direct(g, id)
        };
        if !attached {
            return Err(BAD_MESSAGE);
        }
        self.window = Some(w);
        Ok(())
    }
    fn lost(&mut self) {
        self.broker = None;
        self.window = None;
        self.draw = false;
        self.queue.clear();
        self.deferred = None;
        self.app.lost();
    }
    fn input(&mut self, e: Wire) {
        match e {
            Wire::Configure(c) => {
                self.serial = c.serial;
                self.size = (c.width, c.height, u32::from(c.scale));
                self.draw = true;
                self.app.configured(&c);
            }
            Wire::Activity(a) => {
                self.app.activity(&a);
            }
            Wire::Focus(f) => {
                if !self.window.as_ref().is_some_and(Window::tracks_activity) {
                    self.app.focus(f.focused)
                }
            }
            Wire::Input(q) => {
                for e in q.events {
                    let (x, y) = e.position.unwrap_or((-1, -1));
                    self.queue.push_back(Record {
                        kind: 20 + u32::from(e.kind),
                        code: u32::from(e.code),
                        mods: u32::from(e.mods),
                        x,
                        y,
                        value: e.value,
                        ..Default::default()
                    });
                }
            }
            Wire::FrameDone(_) => {
                self.app.opened();
                if self.close_pending {
                    self.close_pending = false;
                    self.app.close()
                }
            }
            Wire::Redraw | Wire::Discarded(_) => self.draw = true,
            Wire::Close => {
                if self.app.main_window().is_some() {
                    self.app.close()
                } else {
                    self.close_pending = true
                }
            }
            _ => (),
        }
    }
    fn issue(&mut self, r: &mut Record, k: u32, t: Option<Token>) -> Result<i32> {
        self.last = self.last.checked_add(1).ok_or(BAD_MESSAGE)?;
        self.pending = Some((k, t));
        r.kind = k;
        r.id = self.last;
        Ok(1)
    }
    fn next(&mut self, r: &mut Record, wait: bool) -> Result<i32> {
        if self.pending.is_some() || self.frame.is_some() {
            return Err(BUSY);
        }
        *r = Record::default();
        loop {
            if let Some(e) = self.app.poll() {
                use Event::*;
                let kind = match e {
                    WillFinishLaunching(_) => 1,
                    DidFinishLaunching(_) => 2,
                    Ready => 3,
                    DidOpen(_) => 4,
                    DidResize { width, height, .. } => {
                        r.width = width;
                        r.height = height;
                        r.scale = self.size.2;
                        5
                    }
                    ShouldClose(t) => return self.issue(r, 7, Some(t)),
                    WillClose => 8,
                    DidClose(_) => 9,
                    LastWindowClosed => 10,
                    ShouldTerminate(t) => return self.issue(r, 11, Some(t)),
                    WillTerminate => 12,
                    DesktopLost => 13,
                    DidBecomeKey(_) => 14,
                    DidResignKey(_) => 15,
                    DidBecomeActive => 16,
                    DidResignActive => 17,
                    FullscreenChanged(_, full) => {
                        r.value = full.into();
                        18
                    }
                    VisibilityChanged(_, v) => {
                        r.value = i32::from(v);
                        19
                    }
                    _ => continue,
                };
                return self.issue(r, kind, None);
            }
            if self.app.ended() {
                return Ok(2);
            }
            if let Some(input) = self.queue.pop_front() {
                *r = input;
                return self.issue(r, r.kind, None);
            }
            let Some(w) = &mut self.window else {
                return Err(UNAVAILABLE);
            };
            if self.draw && self.shown && self.serial != 0 {
                match w.prepare_single(self.serial) {
                    Ok(true) if w.frame().is_some() => {
                        self.painted = false;
                        let (width, height, scale) = self.size;
                        r.width = width * scale;
                        r.height = height * scale;
                        r.scale = scale;
                        return self.issue(r, 6, None);
                    }
                    Ok(_) => (),
                    Err(_) if !w.connected() => {
                        self.lost();
                        continue;
                    }
                    Err(status) => return Err(status),
                }
            }
            let result = if let Some(broker) = &mut self.broker {
                match broker.next(w, &mut self.app, wait) {
                    Ok(ControlFlow::Continue(())) => continue,
                    Ok(ControlFlow::Break(event)) => Ok(event),
                    Err(status) => Err(status),
                }
            } else if wait {
                w.wait().map(Some)
            } else {
                w.poll()
            };
            match result {
                Ok(Some(e)) => {
                    let first = self.serial == 0 && matches!(e, Wire::Configure(_));
                    self.input(e);
                    if first
                        && let Some(broker) = &self.broker
                        && broker.register().is_err()
                    {
                        self.lost();
                    }
                }
                Ok(None) => return Ok(0),
                Err(_) => self.lost(),
            }
        }
    }
    /// If the picture is refused for now, `Redraw` comes and the program is asked
    /// to draw again. It needs to know nothing of the refusal.
    fn show(&mut self, paint: impl FnOnce(&mut [u32])) -> Result<()> {
        self.draw = false;
        let mut f = self.window.as_mut().and_then(Window::frame).ok_or(BUSY)?;
        paint(f.pixels());
        match f.offer() {
            Ok(_) => Ok(()),
            // The desktop is gone. `next` finds out and tells the program.
            Err(UNAVAILABLE) => {
                self.draw = true;
                Ok(())
            }
            Err(e) => Err(e),
        }
    }
    fn finish(&mut self, r: &Record) -> Result<()> {
        if self.frame.is_some() {
            return Err(BUSY);
        }
        if r.id != self.last || r.value < 0 || r.value > 2 {
            return Err(BAD_MESSAGE);
        }
        let (k, t) = self.pending.take().ok_or(BAD_MESSAGE)?;
        match (k, t) {
            (3, _) if !self.shown => self.app.quit(),
            (6, _) if !self.painted => {
                self.show(|pixels| pixels.fill(0x00e4e0d9))?;
            }
            (7 | 11, Some(t)) => {
                let vote = match r.value {
                    0 => Vote::Allow,
                    1 => Vote::Cancel,
                    _ => Vote::Defer,
                };
                if !self.app.decide(t, vote) {
                    return Err(BAD_MESSAGE);
                }
                if vote == Vote::Defer {
                    self.deferred = Some((r.id, t))
                }
            }
            (8, _) => {
                self.draw = false;
                if self.window.take().ok_or(BAD_MESSAGE)?.destroy().is_ok() {
                    self.app.destroyed()
                } else {
                    self.lost()
                }
            }
            (10, _) => self.app.default_action(&Event::LastWindowClosed),
            _ => (),
        }
        Ok(())
    }
    fn call(&mut self, op: u32, r: &mut Record) -> Result<i32> {
        match op {
            4 if self.window.is_some() && !self.shown => self.shown = true,
            5 | 6 => return self.next(r, op == 5),
            7 => self.finish(r)?,
            8 if matches!(self.pending, Some((6, _))) && self.frame.is_none() && !self.painted => {
                let mut f = self.window.as_mut().and_then(Window::frame).ok_or(BUSY)?;
                let (w, h, s) = self.size;
                self.frame_seq = self.frame_seq.checked_add(1).ok_or(BAD_MESSAGE)?;
                *r = Record {
                    kind: 6,
                    id: self.frame_seq,
                    width: w * s,
                    height: h * s,
                    scale: s,
                    pixels: f.pixels().as_mut_ptr() as usize,
                    ..Default::default()
                };
                self.frame = Some(r.id);
            }
            9 | 10 if self.frame == Some(r.id) => {
                self.frame = None;
                if op == 9 {
                    self.painted = true;
                    self.show(|_| ())?;
                }
            }
            11 if self.frame.is_none() => self.app.quit(),
            12 if matches!(r.value, 0 | 1) && self.deferred.is_some_and(|(id, _)| id == r.id) => {
                let (_, t) = self.deferred.take().ok_or(BAD_MESSAGE)?;
                if !self.app.decide(
                    t,
                    if r.value == 0 {
                        Vote::Allow
                    } else {
                        Vote::Cancel
                    },
                ) {
                    return Err(BAD_MESSAGE);
                }
            }
            _ => return Err(BAD_MESSAGE),
        }
        Ok(0)
    }
}
/// # Safety
/// Caller owns a live, unique application on its creating thread, uses
/// the v1 record layout, and supplies a valid title slice for CREATE.
/// No call may overlap another or access pixels after commit or discard.
#[cfg_attr(not(feature = "dso"), unsafe(no_mangle))]
#[cfg_attr(feature = "dso", unsafe(export_name = "__sumi_window_v1"))]
unsafe extern "C" fn sumi_window_v1(
    op: u32,
    obj: *mut Bridge,
    record: *mut Record,
    title: *const u8,
) -> i32 {
    let work = || -> Result<i32> {
        if record.is_null() {
            return Err(BAD_MESSAGE);
        }
        // SAFETY: the C wrapper owns one writable record during the call.
        let r = unsafe { &mut *record };
        if op == 1 && obj.is_null() {
            r.object = Box::into_raw(Box::new(Bridge::new()?)) as usize;
            return Ok(0);
        }
        if obj.is_null() {
            return Err(BAD_MESSAGE);
        }
        // SAFETY: opaque object returned by op 1, with exclusive access.
        let app = unsafe { &mut *obj };
        if op == 2 {
            if app.frame.is_some() || app.pending.is_some() {
                return Err(BUSY);
            }
            // SAFETY: consumes the application's sole owning reference.
            drop(unsafe { Box::from_raw(obj) });
            return Ok(0);
        }
        if op == 3 {
            if title.is_null() || r.code == 0 || r.code > 255 {
                return Err(BAD_MESSAGE);
            }
            // SAFETY: C passes the exact byte count of the live title.
            let title = unsafe { core::slice::from_raw_parts(title, r.code as usize) };
            app.create(r, core::str::from_utf8(title).map_err(|_| BAD_MESSAGE)?)?;
            return Ok(0);
        }
        app.call(op, r)
    };
    work().unwrap_or_else(|e| e)
}
