#!/usr/bin/env python3
"""Observe RichCursor on one disposable QEMU scanout. Start before QEMU.

python3 xtask/scripts/cursor-report.py "$sock" --timeout 335 --palette 262624 d8d7d2 --exercise

Use a fresh private directory and QEMU -vnc unix:$sock,display=scanout,head=0.
Without --palette, the first arrow establishes the unpressed ink and paper.
JSON lines include host receipt times. Only an explicit empty mask proves a
hide here. Check device traces separately for moves and visibility commands.
"""

import argparse
from collections import Counter
import json
import os
from pathlib import Path
import re
import socket
import stat
import struct
import time


VERSION = b"RFB 003.008\n"
RAW, CURSOR, POSITION, RESIZE = 0, -239, -232, -223
PIXEL_FORMAT = struct.pack(">BBBBHHHBBB3x", 32, 24, 0, 1, 255, 255, 255, 16, 8, 0)
EXERCISE = ("arrow", "pressed", "arrow")

# Independent 1x reference for crates/sumi-style/src/pointer.rs. Everything
# outside these marks, including the rest of the 64x64 image, must be clear.
ARROW = (
    "o", "oo", "o#o", "o##o", "o###o", "o####o", "o#####o", "o######o",
    "o#######o", "o########o", "o#########o", "o##########o", "o###########o",
    "o#######oooooo", "o###oo##o", "o##o o###o", "o#o   o##o", "oo    o###o",
    "o      o##o", "       ooo", "        o",
)
PICKING = ("#" * 14, "#" + "o" * 13) + ("#o",) * 19


def require(ok, message):
    if not ok:
        raise ValueError(message)


def remaining(deadline):
    seconds = deadline - time.monotonic()
    if seconds <= 0:
        raise TimeoutError("cursor observation timed out")
    return seconds


def connect(sock, path, deadline):
    parent = path.parent.lstat()
    require(stat.S_ISDIR(parent.st_mode) and parent.st_uid == os.getuid()
            and not parent.st_mode & 0o077, "expected a private fixture directory")
    while True:
        try:
            node = path.lstat()
            require(stat.S_ISSOCK(node.st_mode) and node.st_uid == os.getuid(),
                    "expected an owned Unix socket")
            sock.settimeout(remaining(deadline))
            sock.connect(str(path))
            return
        except (FileNotFoundError, ConnectionRefusedError):
            time.sleep(min(0.02, remaining(deadline)))


def cursor(read, x, y, w, h, palette):
    require((x == y == w == h == 0) or (x < w <= 64 and y < h <= 64),
            "invalid RichCursor dimensions or hotspot")
    pixels = read(4 * w * h)
    stride = (w + 7) // 8
    mask = read(stride * h)
    # RFB transmits BGRX and a separate, row-aligned, MSB-first alpha mask.
    visible = {}
    for row in range(h):
        for col in range(w):
            if mask[row * stride + col // 8] & (128 >> (col % 8)):
                offset = 4 * (row * w + col)
                visible[col, row] = "#" + pixels[offset:offset + 3][::-1].hex()
    details = dict(size=(w, h), hotspot=(x, y), transparent=w * h - len(visible),
                   colors=dict(Counter(visible.values()).most_common(4)))
    if not visible:
        return "hidden", details
    if (x, y, w, h) == (0, 0, 64, 64):
        ink, paper = palette or (visible.get((1, 2)), visible.get((0, 0)))
        if ink and paper and ink != paper:
            shapes = [(ARROW, "arrow", "pressed")]
            if palette:
                shapes.append((PICKING, "picking", "picking_pressed"))
            for shape, normal, pressed in shapes:
                for event, fill, border in [(normal, ink, paper), (pressed, paper, ink)]:
                    expected = {(i, j): fill if mark == "#" else border
                                for j, line in enumerate(shape)
                                for i, mark in enumerate(line) if mark != " "}
                    if visible == expected:
                        return event, dict(details, ink=ink, paper=paper)
    return "other", details


def observe(sock, deadline, palette):
    def send(data):
        sock.settimeout(remaining(deadline))
        sock.sendall(data)

    def read(n, allow_eof=False):
        data = bytearray()
        while len(data) < n:
            sock.settimeout(remaining(deadline))
            chunk = sock.recv(n - len(data))
            if not chunk and allow_eof and not data:
                break
            require(chunk, "truncated RFB message")
            data.extend(chunk)
        return data

    def dimensions(w, h):
        require(0 < w <= 4096 and 0 < h <= 2160, "invalid framebuffer size")
        return w, h

    require(read(12) == VERSION, "expected RFB 3.8")
    send(VERSION)
    require(read(2) == b"\x01\x01", "expected only unauthenticated fixture access")
    send(b"\x01")
    require(read(4) == bytes(4), "fixture access refused")
    send(b"\x01")  # shared ClientInit
    w, h, length = struct.unpack(">HH16xI", read(24))
    width, height = dimensions(w, h)
    require(0 < length <= 256 and read(length).startswith(b"QEMU"), "expected QEMU")
    send(bytes(4) + PIXEL_FORMAT)
    send(struct.pack(">BxH4i", 2, 4, RAW, CURSOR, POSITION, RESIZE))
    incremental = False
    while True:
        # A tiny request keeps updates flowing. QEMU can still send a larger
        # raw region. Discard it in chunks without capturing a framebuffer.
        send(struct.pack(">BBHHHH", 3, incremental, 0, 0, 1, 1))
        incremental = True
        kind = read(1, allow_eof=True)
        if not kind:
            return
        require(kind == b"\0", "expected framebuffer update")
        count, = struct.unpack(">xH", read(3))
        require(count <= 4096, "too many rectangles")
        budget = 4096 * 2160 * 4
        for _ in range(count):
            x, y, w, h, encoding = struct.unpack(">HHHHi", read(12))
            if encoding == RAW:
                size = w * h * 4
                require(0 < size <= budget and x + w <= width and y + h <= height,
                        "invalid raw rectangle")
                budget -= size
                while size:
                    size -= len(read(min(size, 65536)))
            elif encoding == RESIZE:
                require(x == y == 0, "invalid desktop origin")
                width, height = dimensions(w, h)
            elif encoding == POSITION:
                require(w == h == 0 and x < width and y < height, "invalid position")
                yield "position", dict(position=(x, y))
            elif encoding == CURSOR:
                event, details = cursor(read, x, y, w, h, palette)
                if event == "arrow":
                    palette = details["ink"], details["paper"]
                yield event, details
            else:
                raise ValueError(f"unrequested encoding {encoding}")


def color(value):
    if not re.fullmatch("[0-9a-fA-F]{6}", value):
        raise argparse.ArgumentTypeError("expected RRGGBB")
    return "#" + value.lower()


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("socket", type=Path)
    parser.add_argument("--timeout", type=float, default=335)
    parser.add_argument("--palette", nargs=2, type=color, metavar=("INK", "PAPER"))
    parser.add_argument("--exercise", action="store_true",
                        help="require an arrow, pressed arrow and released arrow in order")
    args = parser.parse_args(argv)
    if not 0 < args.timeout <= 3600:
        parser.error("timeout must be positive and at most one hour")
    start = time.monotonic()
    deadline = start + args.timeout

    def emit(event, **details):
        print(json.dumps(dict(event=event, time_ns=time.time_ns(),
                              elapsed_ms=int((time.monotonic() - start) * 1000), **details)),
              flush=True)

    counts = Counter()
    invalid = False
    progress = 0
    try:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
            connect(sock, args.socket, deadline)
            for event, details in observe(sock, deadline, args.palette):
                counts[event] += 1
                require(sum(counts.values()) <= 16384, "too many cursor events")
                # Some servers supply a smaller default cursor before the guest.
                if event == "other" and (counts["arrow"] or details["size"] == (64, 64)):
                    invalid = True
                if progress < len(EXERCISE):
                    if event == EXERCISE[progress]:
                        progress += 1
                    elif event in ("picking", "picking_pressed"):
                        progress = 0
                emit(event, **details)
        require(not invalid, "unexpected cursor pixels or hotspot")
        require(counts["arrow"], "no matching Sumi arrow")
        if args.exercise:
            require(progress == len(EXERCISE), "missing arrow press and release sequence")
    except (OSError, ValueError) as error:
        emit("summary", ok=False, counts=counts, error=str(error))
        return 1
    emit("summary", ok=True, counts=counts, exercised=progress == len(EXERCISE))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
