//! Direct Hello in delegate and explicit-loop form. Both write a compact
//! lifecycle trace to stdout for comparison with the C application.
use sumi_app::{Delegate, Dispatcher, Event, Launch, Token, Vote};
use sumi_window::{Event as Wire, Window};
#[derive(Default)]
struct Hello {
    create: bool,
    close: bool,
}
impl Delegate<()> for Hello {
    fn will_finish_launching(&mut self, _: Launch) {
        println!("1")
    }
    fn did_finish_launching(&mut self, _: Launch) {
        println!("2");
        self.create = true;
    }
    fn should_close(&mut self, _: Token) -> Vote {
        println!("7");
        Vote::Allow
    }
    fn should_terminate(&mut self, _: Token) -> Vote {
        println!("11");
        Vote::Allow
    }
    fn notify(&mut self, e: Event<()>) {
        match e {
            Event::Ready => println!("3"),
            Event::DidOpen(_) => println!("4"),
            Event::WillClose => {
                println!("8");
                self.close = true;
            }
            Event::DidClose(_) => println!("9"),
            Event::LastWindowClosed => println!("10"),
            Event::WillTerminate => println!("12"),
            Event::DesktopLost => println!("lost"),
            _ => (),
        }
    }
}
fn run(explicit: bool) -> Result<(), i32> {
    let mut app = Dispatcher::new(Launch {
        reason: sumi_proto::app::Intent::Direct,
        instance: None,
        window: 0,
        generation: 0,
    });
    let mut delegate = Hello::default();
    let mut win: Option<Window> = None;
    let mut dirty = None;
    loop {
        loop {
            if explicit {
                let Some(e) = app.poll() else { break };
                app.default_action(&e);
                match &e {
                    Event::WillFinishLaunching(_) => println!("1"),
                    Event::DidFinishLaunching(_) => {
                        delegate.create = true;
                        println!("2")
                    }
                    Event::ShouldClose(_) => println!("7"),
                    Event::ShouldTerminate(_) => println!("11"),
                    _ => {
                        delegate.notify(e);
                        if !delegate.close {
                            continue;
                        }
                    }
                }
            } else if !app.dispatch(&mut delegate) {
                break;
            }
            if core::mem::take(&mut delegate.create) {
                let w = Window::direct("Hello", 400, 200)?;
                let (g, id) = w.identity();
                if !app.attach_direct(g, id) {
                    return Err(sumi_proto::BAD_MESSAGE);
                }
                win = Some(w);
            }
            if core::mem::take(&mut delegate.close) {
                win.take().ok_or(sumi_proto::BAD_MESSAGE)?.destroy()?;
                app.destroyed()
            }
        }
        if app.ended() {
            return Ok(());
        }
        let w = win.as_mut().ok_or(sumi_proto::UNAVAILABLE)?;
        if let Some(serial) = dirty
            && w.prepare_single(serial)?
            && let Some(mut f) = w.frame()
        {
            f.pixels().fill(0x375364);
            // A refused picture stays owed until the next event.
            if f.offer()?.is_some() {
                dirty = None;
            }
        }
        match w.wait() {
            Ok(Wire::Configure(c)) => {
                dirty = Some(c.serial);
                app.configured(&c)
            }
            Ok(Wire::FrameDone(_)) => app.opened(),
            Ok(Wire::Activity(a)) => {
                app.activity(&a);
            }
            Ok(Wire::Close) => app.close(),
            Err(_) => app.lost(),
            _ => (),
        }
    }
}
fn main() -> std::process::ExitCode {
    if std::env::args().nth(1).as_deref() == Some("kami") {
        use kami::prelude::*;
        let result = App::new("Hello")
            .window("Hello", |_| {
                Button::new("Welcome to Sumi", || {})
                    .context_menu(|m| m.command(Command::Find))
                    .on_command(Command::Find, |_| true, |_| println!("kami menu"))
            })
            .run();
        return if result.is_ok() {
            std::process::ExitCode::SUCCESS
        } else {
            std::process::ExitCode::FAILURE
        };
    }
    if run(std::env::args().nth(1).as_deref() == Some("loop")).is_ok() {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}
