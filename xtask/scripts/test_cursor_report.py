"""Offline RFB fixtures. Run with python3 xtask/scripts/test_cursor_report.py."""

from contextlib import redirect_stdout
from io import BytesIO, StringIO
import itertools
import json
import os
from pathlib import Path
import runpy
import socket
import stat
from struct import pack
from types import SimpleNamespace
import unittest
from unittest.mock import patch


report = runpy.run_path(str(Path(__file__).with_name("cursor-report.py")))["main"]
VERSION = b"RFB 003.008\n"
FORMAT = bytes.fromhex("20 18 00 01 00ff 00ff 00ff 10 08 00 000000")
INIT = VERSION + b"\x01\x01" + bytes(4) + pack(">HH", 640, 480) + FORMAT + b"\0\0\0\4QEMU"
SYSTEM = ("262624", "d8d7d2")


def rect(x, y, w, h, encoding):
    return pack(">HHHHi", x, y, w, h, encoding)


def update(*rects):
    return pack(">xxH", len(rects)) + b"".join(rects)


def arrow(ink=SYSTEM[0], paper=SYSTEM[1], hot_x=0, picking=False):
    # First 16 columns of the 64-bit rows of the two test bitmaps, MSB first.
    visible = bytes.fromhex("8000 c000 e000 f000 f800 fc00 fe00 ff00 ff80 ffc0 ffe0 "
                            "fff0 fff8 fffc ff80 f7c0 e3c0 c3e0 81e0 01c0 0080")
    inside = bytes.fromhex("0000 0000 4000 6000 7000 7800 7c00 7e00 7f00 7f80 7fc0 "
                           "7fe0 7ff0 7f00 7300 6380 4180 01c0 00c0 0000 0000")
    if picking:
        visible = bytes.fromhex("fffc fffc") + bytes.fromhex("c000") * 19
        inside = bytes.fromhex("fffc") + bytes.fromhex("8000") * 20
    mask = bytearray(512)
    pixels = bytearray(64 * 64 * 4)
    for i, bits in enumerate(visible):
        byte = i // 2 * 8 + i % 2
        mask[byte] = bits
        for n in range(8):
            bit = 128 >> n
            if bits & bit:
                # The fourth byte is padding. Only the mask gives opacity.
                color = ink if inside[i] & bit else paper
                offset = (byte * 8 + n) * 4
                pixels[offset:offset + 3] = bytes.fromhex(color)[::-1]
    return rect(hot_x, 0, 64, 64, -239) + pixels + mask


class CursorReport(unittest.TestCase):
    def run_fixture(self, data, *args, success=False, mode=0o700, late=False):
        source, output = BytesIO(data), StringIO()
        directory = SimpleNamespace(st_mode=stat.S_IFDIR | mode, st_uid=os.getuid())
        node = SimpleNamespace(st_mode=stat.S_IFSOCK, st_uid=os.getuid())
        with patch.object(socket, "socket") as create, redirect_stdout(output):
            sock = create.return_value.__enter__.return_value
            sock.recv.side_effect = lambda n: source.read(min(101, n))  # fragmented reads
            paths = [directory, FileNotFoundError(), node] if late else [directory, node]
            with patch.object(Path, "lstat", side_effect=paths):
                status = report(["/fixture/vnc", "--timeout", "2", *args])
            create.assert_called_once_with(socket.AF_UNIX, socket.SOCK_STREAM)
            if mode != 0o700:
                sock.connect.assert_not_called()
            else:
                sock.connect.assert_called_once_with("/fixture/vnc")
        requests = b"".join(call.args[0] for call in sock.sendall.call_args_list)
        events = [json.loads(line) for line in output.getvalue().splitlines()]
        self.assertEqual(events[-1]["event"], "summary")
        self.assertEqual(events[-1]["ok"], success, events)
        self.assertEqual(status, 0 if success else 1, events)
        return events, requests

    def test_arrow_pressed_position_and_hide(self):
        data = (INIT + update(rect(0, 0, 800, 600, -223))
                + update(rect(0, 0, 1, 1, 0) + b"test", arrow(), rect(799, 599, 0, 0, -232))
                + update(arrow(*reversed(SYSTEM)), rect(0, 0, 0, 0, -239))
                + update(rect(0, 0, 64, 64, -239) + bytes(16384 + 512)))
        events, requests = self.run_fixture(data, "--palette", *SYSTEM, success=True, late=True)
        self.assertEqual([e["event"] for e in events],
                         ["arrow", "position", "pressed", "hidden", "hidden", "summary"])
        self.assertEqual(events[0]["colors"], {"#262624": 91, "#d8d7d2": 55})
        self.assertEqual(events[0]["transparent"], 3950)
        self.assertEqual(events[1]["position"], [799, 599])
        self.assertEqual(events[-1]["counts"]["hidden"], 2)
        # No keyboard, pointer, clipboard or full-frame requests.
        handshake = (VERSION + b"\x01\x01" + bytes(4) + FORMAT
                     + pack(">BxH4i", 2, 4, 0, -239, -232, -223))
        request = bytes.fromhex("0000 0000 0001 0001")
        self.assertEqual(requests, handshake + b"\x03\0" + request + (b"\x03\1" + request) * 4)

    def test_first_shape_sets_palette(self):
        colors = ("123456", "abcdef")
        data = INIT + update(arrow(*colors), arrow(*reversed(colors)), arrow(*colors, picking=True),
                             arrow(*reversed(colors), picking=True))
        events, _ = self.run_fixture(data, success=True)
        self.assertEqual(events[0]["ink"], "#123456")
        self.assertEqual([e["event"] for e in events],
                         ["arrow", "pressed", "picking", "picking_pressed", "summary"])
        self.run_fixture(data, "--palette", *SYSTEM)

    def test_require_private_fixture_and_bound_a_trickling_stream(self):
        self.run_fixture(INIT, mode=0o755)
        with patch("time.monotonic", side_effect=itertools.count(step=0.025)):
            events, _ = self.run_fixture(INIT + update(arrow()))
            self.assertIn("timed out", events[-1]["error"])

    def test_exercise_requires_both_edges_in_order(self):
        up, down, hide = arrow(), arrow(*reversed(SYSTEM)), rect(0, 0, 0, 0, -239)
        options = ("--exercise", "--palette", *SYSTEM)
        data = INIT + update(up, up, hide, down, down, hide, up)
        self.run_fixture(data, *options, success=True)
        for shapes in [(up, down), (down, up, up), (up, up), (up, down, arrow(picking=True), up)]:
            self.run_fixture(INIT + update(*shapes), *options)

    def test_one_bad_pixel_or_hotspot_fails_even_alongside_a_good_arrow(self):
        extra, missing, wrong = (bytearray(arrow()) for _ in range(3))
        extra[-1] |= 1
        missing[-512] = 0
        wrong[12 + 4 * 64] ^= 1
        for bad in [extra, missing, wrong, arrow(hot_x=1), arrow("111111", "222222")]:
            events, _ = self.run_fixture(INIT + update(arrow(), bad))
            self.assertEqual(events[1]["event"], "other")

    def test_missing_shape_wrong_protocol_truncation_and_limits(self):
        for data, error in [
                (VERSION + b"\x01\x02", "unauthenticated"),
                (INIT, "no matching Sumi arrow"),
                (INIT + update(arrow())[:-1], "truncated"),
                (INIT + update(rect(0, 0, 65535, 65535, -239)), "RichCursor dimensions"),
                (INIT + update(rect(0, 0, 4096, 4096, 0)), "invalid raw rectangle"),
                (INIT + update(arrow()) + b"\x03", "expected framebuffer update")]:
            events, _ = self.run_fixture(data)
            self.assertIn(error, events[-1]["error"])


if __name__ == "__main__":
    unittest.main()
