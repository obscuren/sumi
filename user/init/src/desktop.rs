//! One-shot fault test in the disposable Desktop image only. No job or
//! process handle leaves init. The compositor can arm only its own death.
//! A separate, authenticated display notification releases the barrier.
use super::*;
use sumi_config::Node;
use sumi_rt::supervise::{Hooks, StartError};
const DESK: u64 = 3;
const FRONT: u64 = 4;
#[derive(Default)]
pub(super) struct Fixture {
    window: Option<(usize, Handle)>,
    display: Option<(usize, Handle)>,
    armed: Option<(usize, u64)>,
    fail_start: bool,
    samples: [(u64, u64); 5],
}
impl Hooks for Fixture {
    fn before_start(
        &mut self,
        ctx: &Ctx,
        i: usize,
        node: &Node,
    ) -> Result<Vec<(&'static str, Handle)>, StartError> {
        let (key, slot) = match node.name.as_str() {
            "windowd" if self.fail_start => {
                return Err(StartError {
                    step: "desktop startup fault",
                    status: UNAVAILABLE,
                    unbound: None,
                });
            }
            "windowd" => (DESK, &mut self.window),
            "dispd" => (FRONT, &mut self.display),
            _ => return Ok(Vec::new()),
        };
        let failed = |e| StartError {
            step: "desktop fixture",
            status: sumi_proto::from_error(e),
            unbound: None,
        };
        let (a, b) = channel_create().map_err(failed)?;
        if let Err(e) = wait_async(a, SIG_READABLE, ctx.port, key) {
            close(&[a, b]);
            return Err(failed(e));
        }
        *slot = Some((i, a));
        Ok(alloc::vec![("desk_check", b)])
    }
    fn ended(&mut self, _: &Ctx, i: usize, node: &Node) {
        // Indices are local to each stage. The two fault endpoints are
        // both in the early set, never in the sealed system stage.
        if !matches!(node.name.as_str(), "windowd" | "dispd") {
            return;
        }
        for slot in [&mut self.window, &mut self.display] {
            if slot.is_some_and(|p| p.0 == i) {
                if let Some((_, h)) = slot.take() {
                    close(&[h]);
                }
                self.armed = None;
            }
        }
    }
}
impl Fixture {
    /// Only sample at the existing root usage deadline. No additional
    /// timer, observer job or client-accessible process handle is needed.
    pub fn sample(&mut self, log: Handle, children: &Children) {
        for i in 0..children.len() {
            let Some(node) = children.node(i) else {
                continue;
            };
            let slot = match node.name.as_str() {
                "windowd" => 0,
                "windowtest" => 1,
                "dispd" => 2,
                "devd" => 3,
                "appd" => 4,
                _ => continue,
            };
            let Some(u) = children.usage(i) else { continue };
            let prev = self.samples[slot];
            let high = (prev.0.max(u.frames), prev.1.max(u.kernel_bytes));
            if high != prev {
                self.samples[slot] = high;
                let _ = debug_format(
                    log,
                    format_args!(
                        "desktop sample {} frames={} bytes={} high_frames={} high_bytes={}",
                        node.name, u.frames, u.kernel_bytes, high.0, high.1
                    ),
                );
            }
        }
    }

    pub fn handle(&mut self, ctx: &Ctx, k: u64, children: &mut Children) -> bool {
        let source = match k {
            DESK => self.window,
            FRONT => self.display,
            _ => return false,
        };
        let Some((i, h)) = source else { return true };
        let mut b = [0];
        let mut info = MsgInfo::default();
        if sumi_rt::channel_read(h, &mut b, &mut [], &mut info).is_err() {
            return true;
        }
        let _ = wait_async(h, SIG_READABLE, ctx.port, k);
        if info.bytes != 1 || children.pid(i) != Some(info.stamp.pid) {
            return true;
        }
        match (k, b[0]) {
            (DESK, 1) if self.armed.is_none() => {
                self.armed = Some((i, info.stamp.pid));
                let _ = debug_format(
                    ctx.log,
                    format_args!("desktop hang armed pid {}", info.stamp.pid),
                );
            }
            (FRONT, 2) => {
                if let Some((slot, pid)) = self.armed.take() {
                    if children.pid(slot) == Some(pid) && children.kill(slot) {
                        let _ =
                            debug_format(ctx.log, format_args!("desktop hang stopped pid {pid}"));
                    }
                }
            }
            (DESK, 2) if self.armed.is_none() => {
                self.fail_start = true;
                let _ = children.kill(i);
            }
            _ => {}
        }
        true
    }
}
