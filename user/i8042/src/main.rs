//! The PS/2 keyboard and mouse driver (`i8042`, spec §13.4), started by `devd` for
//! `isa:i8042`.
//!
//! Bootstrap: `debug_log`; `outgoing` (its nodes are opened through it); `device` (the
//! `DeviceInfo` message: interrupts 1 and 12, in that order, then the I/O port objects for
//! 0x60 and 0x64, in that order).
//!
//! 1. **Bring-up**, every controller byte with a 100 ms deadline: disable both ports; flush;
//!    set the configuration byte (both interrupts on, scancode translation on, so the
//!    keyboard speaks set 1); controller self-test (0xAA → 0x55), then the configuration byte
//!    again; enable both ports; keyboard: enable scanning; mouse: defaults, the IntelliMouse
//!    sequence (sample rates 200, 100, 80, then "get id": 3 means a wheel; ID 4 is never
//!    asked for), enable reporting. A controller that does not answer ends the driver with
//!    exit code 2 (its policy restarts it). A keyboard or mouse that does not answer is left
//!    out (logged); the other still works. Every byte of the bring-up is consumed by it: no
//!    controller reply (0xAA, 0xFA, 0xFE) reaches a decoder.
//! 2. **Serving:** raises its thread to its job's ceiling, watches both interrupts on its
//!    port, and only then adds `outgoing` (`InputServer`, nodes `kbd` and `mouse`), so an open
//!    that came early waited instead of meeting a half-configured controller.
//! 3. **The loop** (spec §6.3): an interrupt's packet → acknowledge → read the data port
//!    while the status register's bit 0 is set, routing each byte by bit 5 to the mouse's or
//!    the keyboard's decoder (`sumi-ps2`) → the events (`sumi-input`) to the readers →
//!    re-arm. A key's make while it is down is value 2 (autorepeat). The wheel is passed on
//!    with the device's sign (positive: rolled toward the user, scrolling down, like y).
//!    If the keyboard had no room for more keys before they were read, the reader is told that
//!    input was lost instead of getting the rest of a line (`KeyReading`).
//!
//! Exit codes: 1 a bootstrap handle is missing (or an `ns` one is there: a driver must have
//! none) or the device is not a PS/2 controller; 2 the
//! controller does not answer; 3 no port or server; 4 the port failed.
#![no_std]
#![no_main]

extern crate alloc;

use sumi_input::{Keys, Mouse};
use sumi_proto::device::Bus;
use sumi_ps2::{KeyDecoder, KeyReading, MouseDecoder, MousePacket};
use sumi_rt::driver::{InputServer, IoPorts, Irq, holds_no_namespace, raise_priority, take_device};
use sumi_rt::{
    Handle, PACKET_USER, Packet, WAIT_FOREVER, bootstrap, clock_get, debug_format, debug_write,
    exit, lifecycle, port_create, port_queue, port_wait,
};

const MS: u64 = 1_000_000;
/// How long the controller may take for one byte.
const BYTE_NS: u64 = 100 * MS;

const DATA: u16 = 0x60;
const COMMAND: u16 = 0x64;

/// Status register bits.
const OUTPUT_FULL: u8 = 0x01;
const INPUT_FULL: u8 = 0x02;
/// The byte in the output buffer is the mouse's.
const FROM_MOUSE: u8 = 0x20;

/// Controller commands.
const DISABLE_KEYBOARD: u8 = 0xAD;
const DISABLE_MOUSE: u8 = 0xA7;
const ENABLE_KEYBOARD: u8 = 0xAE;
const ENABLE_MOUSE: u8 = 0xA8;
const READ_CONFIG: u8 = 0x20;
const WRITE_CONFIG: u8 = 0x60;
const SELF_TEST: u8 = 0xAA;
const SELF_TEST_PASSED: u8 = 0x55;
const TO_MOUSE: u8 = 0xD4;

/// Configuration byte bits.
const CONFIG_KEYBOARD_IRQ: u8 = 0x01;
const CONFIG_MOUSE_IRQ: u8 = 0x02;
const CONFIG_KEYBOARD_OFF: u8 = 0x10;
const CONFIG_MOUSE_OFF: u8 = 0x20;
const CONFIG_TRANSLATE: u8 = 0x40;

/// Device commands and replies.
const ENABLE: u8 = 0xF4;
const DEFAULTS: u8 = 0xF6;
const SAMPLE_RATE: u8 = 0xF3;
const GET_ID: u8 = 0xF2;
const ACK: u8 = 0xFA;
const RESEND: u8 = 0xFE;
/// How often a device command is sent again after a `RESEND`.
const RESENDS: usize = 3;
/// The mouse id that means an IntelliMouse wheel (4-byte packets).
const WHEEL_ID: u8 = 3;

/// Port keys: the two interrupts, and "keep draining" (a packet the driver queues itself).
const KEY_KEYBOARD: u64 = 1;
const KEY_MOUSE: u64 = 12;
const KEY_MORE: u64 = 2;
/// Its lifecycle channel's key (shutdown spec §6.5): above the lines', below the server's.
const KEY_LIFECYCLE: u64 = 1 << 61;
/// The most bytes one drain reads before it lets the loop serve opens (and queues
/// [`KEY_MORE`] to come back).
const DRAIN_MAX: usize = 512;
/// How many more drain rounds run in place when [`KEY_MORE`] cannot be queued.
const INLINE_ROUNDS: usize = 8;

/// The input nodes, by index.
const NODES: [&str; 2] = ["kbd", "mouse"];
const KBD: usize = 0;
const MOUSE: usize = 1;

/// The controller stopped answering.
#[derive(Debug)]
struct Dead(&'static str);

/// The controller's two ports.
struct Controller {
    data: IoPorts,
    command: IoPorts,
}

impl Controller {
    fn status(&self) -> Result<u8, Dead> {
        self.command.read8(COMMAND).map_err(|_| Dead("status"))
    }

    /// Waits up to [`BYTE_NS`] until the status register says `bit` is `set`.
    fn wait(&self, bit: u8, set: bool, what: &'static str) -> Result<u8, Dead> {
        let deadline = clock_get().saturating_add(BYTE_NS);
        loop {
            let status = self.status()?;
            if (status & bit != 0) == set {
                return Ok(status);
            }
            if clock_get() >= deadline {
                return Err(Dead(what));
            }
        }
    }

    fn command(&self, byte: u8) -> Result<(), Dead> {
        self.wait(INPUT_FULL, false, "command")?;
        self.command
            .write8(COMMAND, byte)
            .map_err(|_| Dead("command"))
    }

    fn write(&self, byte: u8) -> Result<(), Dead> {
        self.wait(INPUT_FULL, false, "write")?;
        self.data.write8(DATA, byte).map_err(|_| Dead("write"))
    }

    /// The next byte and whether the mouse sent it.
    fn read(&self) -> Result<(u8, bool), Dead> {
        let status = self.wait(OUTPUT_FULL, true, "read")?;
        let byte = self.data.read8(DATA).map_err(|_| Dead("read"))?;
        Ok((byte, status & FROM_MOUSE != 0))
    }

    /// Drops whatever the output buffer holds (bounded: a controller that never runs dry is
    /// caught by the next deadline).
    fn flush(&self) -> Result<(), Dead> {
        for _ in 0..64 {
            if self.status()? & OUTPUT_FULL == 0 {
                break;
            }
            let _ = self.data.read8(DATA);
        }
        Ok(())
    }

    /// The next byte from the keyboard (`mouse` false) or the mouse; bytes from the other are
    /// dropped (nothing is enabled to send them during the bring-up but stray input).
    fn read_from(&self, mouse: bool) -> Result<u8, Dead> {
        let deadline = clock_get().saturating_add(BYTE_NS);
        loop {
            let (byte, from_mouse) = self.read()?;
            if from_mouse == mouse {
                return Ok(byte);
            }
            if clock_get() >= deadline {
                return Err(Dead("reply"));
            }
        }
    }

    /// Sends `byte` to the keyboard or the mouse and waits for its `ACK`, sending again on
    /// `RESEND`.
    fn device(&self, mouse: bool, byte: u8) -> Result<(), Dead> {
        for _ in 0..RESENDS {
            if mouse {
                self.command(TO_MOUSE)?;
            }
            self.write(byte)?;
            // A device answers each byte with one reply; skip anything else (a stray
            // keystroke's code) until the deadline.
            let deadline = clock_get().saturating_add(BYTE_NS);
            loop {
                match self.read_from(mouse)? {
                    ACK => return Ok(()),
                    RESEND => break,
                    _ if clock_get() >= deadline => return Err(Dead("ack")),
                    _ => {}
                }
            }
        }
        Err(Dead("resend"))
    }

    /// The controller part of the bring-up: everything but the devices.
    fn bring_up(&self) -> Result<(), Dead> {
        self.command(DISABLE_KEYBOARD)?;
        self.command(DISABLE_MOUSE)?;
        self.flush()?;
        self.command(READ_CONFIG)?;
        let (config, _) = self.read()?;
        // Both interrupts on, translation on; the ports stay off until enabled below.
        let config = config
            | CONFIG_KEYBOARD_IRQ
            | CONFIG_MOUSE_IRQ
            | CONFIG_TRANSLATE
            | CONFIG_KEYBOARD_OFF
            | CONFIG_MOUSE_OFF;
        self.command(WRITE_CONFIG)?;
        self.write(config)?;
        self.command(SELF_TEST)?;
        let (answer, _) = self.read()?;
        if answer != SELF_TEST_PASSED {
            return Err(Dead("self-test"));
        }
        // A self-test may reset the configuration byte.
        self.command(WRITE_CONFIG)?;
        self.write(config)?;
        self.command(ENABLE_KEYBOARD)?;
        self.command(ENABLE_MOUSE)
    }

    /// The mouse part of the bring-up: whether it has a wheel.
    fn mouse_up(&self) -> Result<bool, Dead> {
        self.device(true, DEFAULTS)?;
        for rate in [200, 100, 80] {
            self.device(true, SAMPLE_RATE)?;
            self.device(true, rate)?;
        }
        self.device(true, GET_ID)?;
        let id = self.read_from(true)?;
        self.device(true, ENABLE)?;
        Ok(id == WHEEL_ID)
    }
}

/// The driver's state while it serves.
struct Driver {
    controller: Controller,
    keys: KeyDecoder,
    /// `None` without a mouse.
    mouse: Option<MouseDecoder>,
    /// The keys held down (for autorepeat) and the mouse's buttons (`sumi-input`).
    down: Keys,
    /// The keyboard's bytes since the controller was empty.
    reading: KeyReading,
    buttons: Mouse,
    server: InputServer,
    port: Handle,
    log: Handle,
}

impl Driver {
    /// A keyboard byte.
    fn key_byte(&mut self, byte: u8, time_ns: u64) {
        // No command is sent once the driver serves, so an `ACK` or `RESEND` here is stray:
        // never a decoder's (0xFA and 0xFE are no set 1 key's code).
        if byte == ACK || byte == RESEND {
            return;
        }
        if let Some((usage, down)) = self.keys.feed(byte) {
            let event = self.down.event(usage, down, time_ns);
            self.server.push(KBD, event);
        }
    }

    /// A mouse byte.
    fn mouse_byte(&mut self, byte: u8, time_ns: u64) {
        let Some(packet) = self.mouse.as_mut().and_then(|m| m.feed(byte)) else {
            return;
        };
        let MousePacket {
            dx,
            dy,
            wheel,
            buttons,
        } = packet;
        let events = self.buttons.events(
            i32::from(dx),
            i32::from(dy),
            i32::from(wheel),
            buttons,
            time_ns,
        );
        for event in events {
            self.server.push(MOUSE, event);
        }
    }

    /// Keys may be missing, so what the decoder and the keys that are down say is worth
    /// nothing: the byte after a prefix can be gone, or the one that lets a key go. A key that
    /// still seemed down would do nothing when it is pressed again.
    fn keys_lost(&mut self) {
        self.keys = KeyDecoder::new();
        self.down = Keys::new();
        self.server.lost(KBD);
    }

    /// Reads the data port while the controller has a byte, routing each by the status
    /// register's bit 5; then writes the events. At most [`DRAIN_MAX`] bytes, then a
    /// [`KEY_MORE`] packet brings the loop back. If that packet cannot be queued (the port is
    /// full or cannot be paid for), the failure is logged and the drain goes on here, at most
    /// [`INLINE_ROUNDS`] more rounds: bytes left in the controller raise no new interrupt, so
    /// waiting for one would lose them.
    fn drain(&mut self) {
        for _ in 0..=INLINE_ROUNDS {
            if !self.drain_round() {
                return;
            }
            let packet = Packet {
                key: KEY_MORE,
                kind: PACKET_USER,
                ..Packet::default()
            };
            match port_queue(self.port, &packet) {
                Ok(()) => return,
                Err(e) => {
                    let _ = debug_format(
                        self.log,
                        format_args!("cannot queue a drain ({e:?}); draining on"),
                    );
                }
            }
        }
        let _ = debug_write(
            self.log,
            "still more after the inline rounds; the rest waits for the next interrupt",
        );
    }

    /// One drain round: at most [`DRAIN_MAX`] bytes, then the events written. Whether the
    /// controller may have more.
    fn drain_round(&mut self) -> bool {
        let mut more = true;
        for _ in 0..DRAIN_MAX {
            // Its own objects, with their rights: a read cannot fail, but if one did, the
            // next interrupt tries again (no `KEY_MORE`, which would spin).
            let Ok(status) = self.controller.command.read8(COMMAND) else {
                more = false;
                break;
            };
            if status & OUTPUT_FULL == 0 {
                more = false;
                break;
            }
            let Ok(byte) = self.controller.data.read8(DATA) else {
                more = false;
                break;
            };
            let now = clock_get();
            if status & FROM_MOUSE != 0 {
                self.mouse_byte(byte, now);
            } else {
                self.reading.take(byte);
                self.key_byte(byte, now);
            }
        }
        if self.reading.pause(more) {
            self.keys_lost();
        }
        self.server.flush();
        more
    }
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return 1;
    };
    if !holds_no_namespace(&mut boot) {
        let _ = debug_write(
            log,
            "started with an ns connection: a driver must have none",
        );
        return 1;
    }
    let Some(outgoing) = boot.take("outgoing") else {
        let _ = debug_write(log, "missing outgoing");
        return 1;
    };
    let (info, handles) = match take_device(&mut boot) {
        Ok(d) => d,
        Err(e) => {
            let _ = debug_format(log, format_args!("no device: {e:?}"));
            return 1;
        }
    };
    let is_i8042 = matches!(info.bus, Bus::Isa { name } if name.as_str() == "i8042");
    let mut irqs = handles.irqs.into_iter();
    let mut io = handles.io.into_iter();
    let (true, Some(keyboard_irq), Some(mouse_irq), Some(data), Some(command), None, None) = (
        is_i8042,
        irqs.next(),
        irqs.next(),
        io.next(),
        io.next(),
        irqs.next(),
        io.next(),
    ) else {
        let _ = debug_write(log, "not a PS/2 controller's objects");
        return 1;
    };
    let controller = Controller { data, command };
    if let Err(Dead(what)) = controller.bring_up() {
        let _ = debug_format(log, format_args!("controller does not answer ({what})"));
        return 2;
    }
    let keyboard = controller.device(false, ENABLE);
    // A fresh decoder for every mouse bring-up: it has no reset.
    let mouse = controller.mouse_up();
    match (&keyboard, &mouse) {
        (Ok(()), Ok(wheel)) => {
            let _ = debug_format(
                log,
                format_args!(
                    "keyboard and mouse up{}",
                    if *wheel { " (wheel)" } else { "" }
                ),
            );
        }
        _ => {
            let _ = debug_format(
                log,
                format_args!(
                    "keyboard {:?}, mouse {:?}",
                    keyboard.as_ref().err(),
                    mouse.as_ref().err()
                ),
            );
        }
    }
    if let Err(e) = raise_priority() {
        let _ = debug_format(log, format_args!("cannot raise priority: {e:?}"));
    }

    let own = lifecycle::take();
    let Ok(port) = port_create() else {
        let _ = debug_write(log, "no port");
        return 3;
    };
    let armed = keyboard_irq
        .arm(port, KEY_KEYBOARD)
        .and_then(|()| mouse_irq.arm(port, KEY_MOUSE));
    let server = armed.and_then(|()| InputServer::new(port, outgoing, &NODES, log));
    let server = match server {
        Ok(s) => s,
        Err(e) => {
            let _ = debug_format(log, format_args!("cannot serve: {e:?}"));
            return 3;
        }
    };
    let mut driver = Driver {
        controller,
        keys: KeyDecoder::new(),
        mouse: mouse.ok().map(MouseDecoder::new),
        down: Keys::new(),
        reading: KeyReading::new(),
        buttons: Mouse::new(),
        server,
        port,
        log,
    };
    let irq = |key: u64| -> &Irq {
        if key == KEY_KEYBOARD {
            &keyboard_irq
        } else {
            &mouse_irq
        }
    };
    // A `STOP` on its `lifecycle` (shutdown spec §6.5): it exits at once (a failed watch
    // leaves it to be killed at its deadline).
    if let Some(own) = own
        && let Err(e) = lifecycle::watch(own, port, KEY_LIFECYCLE)
    {
        let _ = debug_format(log, format_args!("cannot watch lifecycle: {e:?}"));
    }
    loop {
        let deadline = driver.server.retry_at().unwrap_or(WAIT_FOREVER);
        if deadline != WAIT_FOREVER && clock_get() >= deadline {
            driver.server.flush();
            continue;
        }
        let packet = match port_wait(port, deadline) {
            Err(sumi_rt::Error::TimedOut) => continue,
            Ok(p) => p,
            Err(e) => {
                let _ = debug_format(log, format_args!("port_wait failed: {e:?}"));
                return 4;
            }
        };
        match packet.key {
            KEY_KEYBOARD | KEY_MOUSE => {
                // Acknowledge, service, re-arm (spec §6.3).
                let _ = irq(packet.key).ack();
                driver.drain();
                if let Err(e) = irq(packet.key).arm(port, packet.key) {
                    let _ = debug_format(log, format_args!("cannot re-arm: {e:?}"));
                    return 4;
                }
            }
            KEY_MORE => driver.drain(),
            KEY_LIFECYCLE => {
                if let Some(own) = own {
                    if lifecycle::read_stop(own).is_some() {
                        exit(0);
                    }
                    // Not a `STOP`: dropped; watch for the next message.
                    let _ = lifecycle::watch(own, port, KEY_LIFECYCLE);
                }
            }
            key if driver.server.owns(key) => driver.server.dispatch(&packet),
            _ => {}
        }
    }
}
