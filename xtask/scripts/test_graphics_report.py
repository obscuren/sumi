"""Offline fixtures. Run with python3 xtask/scripts/test_graphics_report.py."""

import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).with_name("graphics-report.py")
BOOT = """xtask: graphics device=virtio accel=hvf
  0.020  dispd    claimed the screen 1280x800
  0.030  dispd    virtio GPU bound 1280x800 caps 0x7
"""


def sample(tick, tag, event):
    line = f"{tick / 100:.3f}  {tag}  {event}"
    return (f"xtask: QEMU CPU 0:{tick // 100:02}.{tick % 100:02} at {line}\n"
            f"\x1b[90m  {line}\x1b[0m\n")


def raw():
    return (BOOT + sample(100, "dispd", "scanout bench frame begin")
            + sample(122, "dispd", "scanout bench frame end count=120 us=210000")
            + sample(122, "dispd", "scanout bench patch begin")
            + sample(122, "dispd", "scanout bench patch end count=1024 us=7600")
            + "  2.441  dispd  GPU present failed Invalid, using boot display\n"
            + "  3.543  dispd  scanout check passed\n")


def desktop(new=True, stress=False):
    log = BOOT
    if new:
        log += "  0.230  dispd    direct generation=1 read=0 wrote=0 presented=true\n"
    tick = 100
    for mode in (["stress"] if stress else ["full", "incremental"]):
        bench = "stress" if stress else "bench"
        for size in (["mixed"] if stress else ["0x0", "480x300", "800x600"]):
            log += sample(tick, "windowd", f"{bench} {size} begin")
            tick += 45 if new else 40
            if stress:
                body = ("frames=1000 fps=200 seat_bytes=302317520 source_bytes=233687600 "
                        "reads=690 over_16ms667=2")
            else:
                source = {"0x0": 0, "480x300": 576000, "800x600": 1920000}[size]
                seat = 4096000 if mode == "full" else source + 1848
                body = f"frames=60 fps={90 if new else 100} seat_bytes={seat} source_bytes={source}"
            log += sample(tick, "windowd", f"{bench} {size} {body}")
            phases = ["read", "compose", "submit", "input"]
            if new:
                phases.extend(["backend", "input_to_backend"])
            for phase in phases:
                tail = "111 p99=200 max=19000" if stress else "111 p99=200 max=200"
                log += f"  2.333  windowd  {bench} {phase} us p50=60 p95={tail if new else 100}\n"
        if stress:
            log += ("  2.540  gpu  presented 1024 bytes 708854088 queue_us 623711 "
                    "transfer_us 267363 flush_us 183574 select_us 161706\n"
                    "  2.541  gpu  frames=1024 direct=817 switches=817 imports=1 pins=3 live=3 "
                    "kicks=2872 irq=1898 barriers=0 cancelled=0\n"
                    "  2.550  windowd  seat totals offered=1005 admitted=1005 completed=1005 "
                    "skipped=0 released=1005 high=2 epochs=2 inputs=2 generation=1 stale=0\n")
        log += f"  2.551  windowd  {bench} complete\n"
    return log


class ReportTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def run_log(self, name, second, log, kind="bench"):
        def date(offset):
            minutes, seconds = divmod(second + offset, 60)
            return f"Wed Dec 16 19:{22 + minutes:02}:{seconds:02} CET 2026"

        folder = self.root / name / "1"
        folder.mkdir(parents=True, exist_ok=True)
        args = "gpu-check" if kind == "raw" else "desktop --headless"
        env = "" if kind == "raw" else f"SUMI_GRAPHICS_STRESS={kind} "
        meta = (f"{date(0)}\n" + "a" * 40 + "\n"
                "QEMU emulator version 11.1.4\n"
                f"{env}SUMI_ARM_ACCEL=hvf cargo xtask {args} --arch aarch64 --gpu virtio\n"
                f"PASS\n{date(1)}\n")
        (folder / "meta").write_text(meta)
        (folder / "run.log").write_text(log)
        return folder

    def pairs(self, n=5, kind="pair", start=0):
        for i in range(1, n + 1):
            for j, side in enumerate(("ref", "new")):
                log = desktop(side == "new") if kind == "pair" else raw()
                folder = self.run_log(f"{kind}-{side}-hvf-virtio-{i}", start + i * 4 + j * 2, log,
                                      "bench" if kind == "pair" else "raw")
        return folder

    def report(self, *args, valid=True):
        p = subprocess.run([sys.executable, SCRIPT, *(args or [self.root])],
                           capture_output=True, text=True)
        if valid:
            self.assertEqual(p.returncode, 0, p.stderr)
            return json.loads(p.stdout)
        self.assertEqual(p.returncode, 2, p.stderr)
        self.assertFalse(p.stdout)
        self.assertNotIn("Traceback", p.stderr)

    def test_separate_pointer_credit_and_zero_seat_bytes(self):
        log = desktop().replace(BOOT, BOOT + "  0.235  dispd  cursor plane upload generation=1\n")
        before, tail = log.split("  2.551  windowd  bench complete\n", 1)
        tail = tail.replace("frames=60 fps=90 seat_bytes=1848 ", "pointers=60 pps=430 seat_bytes=0 ")
        tail = tail.replace("  2.333  windowd  bench read us p50=60 p95=111 p99=200 max=200\n", "", 1)
        tail = tail.replace("bench compose", "bench route", 1)
        log = before + "  2.551  windowd  bench complete\n" + tail
        folder = self.run_log("plane", 0, log)
        row = self.report("--single", folder)[str(folder)]["cases"]["incremental-0x0"]
        self.assertEqual(row["pointer_completions"], 60)
        self.assertEqual(row["pointer_updates_per_s"], 430)
        self.assertAlmostEqual(row["completions_per_s"], 60 / 0.45)
        self.assertNotIn("fps", row)
        for old, new in (("seat_bytes=0", "seat_bytes=100"), ("pointers=60", "pointers=59"),
                         ("plane upload", "plane fallback"), ("bench route", "bench compose")):
            (folder / "run.log").write_text(log.replace(old, new))
            self.report("--single", folder, valid=False)

    def test_plane_mixed_requires_both_lifetimes(self):
        log = desktop(stress=True).replace(
            BOOT, BOOT + "  0.235  dispd  cursor plane upload generation=1\n").replace(
            "frames=1000 fps=200", "updates=1000 ups=200 frames=700 pointers=300").replace(
            "1005", "701").replace("  2.551  windowd  stress complete",
            "  2.551  windowd  pointer totals offered=1005 completed=1005 declined=0 stale=0\n"
            "  2.552  windowd  stress complete")
        folder = self.run_log("mixed", 0, log, "mixed")
        run = self.report("--single", folder)[str(folder)]
        self.assertEqual(run["cases"]["mixed"]["pointer_only"], 300)
        self.assertEqual(run["pointer_totals"]["completed"], 1005)
        for old, new in (("pointers=300", "pointers=301"), ("declined=0", "declined=1"),
                         ("released=701", "released=700"), ("completed=1005", "completed=1004")):
            (folder / "run.log").write_text(log.replace(old, new))
            self.report("--single", folder, valid=False)

    def test_six_cases_and_threshold(self):
        self.pairs()
        group = self.report()["pair-hvf-virtio"]
        self.assertEqual(group["input_clock"], {"ref": "copy_ns", "new": "ready_ns"})
        cases = group["cases"]
        self.assertEqual(len(cases), 6)
        case = cases["incremental-480x300"]
        self.assertEqual(case["ref"]["fps"], 100)
        self.assertAlmostEqual(case["ref"]["completions_per_s"], 60 / 0.40)
        self.assertAlmostEqual(case["new"]["completions_per_s"], 60 / 0.45)
        self.assertEqual(case["new"]["cpu_us_per_completion"], 7500)
        self.assertEqual(case["new"]["input_p99_us"], 200)
        self.assertNotIn("input_p99_us", case["ref"])
        self.assertCountEqual(case["investigate"],
                              ["completions_per_s", "cpu_us_per_completion", "input_p95_us"])

    def test_preserve_candidate_identity_and_reject_mixed_paths(self):
        for i in range(1, 6):
            for j, side in enumerate(("ref", "new")):
                folder = self.run_log(f"mixed-{side}-trial-{i}", i * 4 + j * 2,
                                      desktop(stress=True), "mixed")
                meta = folder / "meta"
                tree = ("b" if side == "ref" else "c") * 40
                meta.write_text(meta.read_text().replace("QEMU emulator", tree + "\nQEMU emulator"))
        inputs = self.report()["mixed-trial"]["inputs"]
        self.assertEqual(inputs["new"]["tree"], "c" * 40)
        text = meta.read_text()
        meta.write_text(text.replace("c" * 40, "d" * 40))
        self.report(valid=False)
        meta.write_text(text.replace("cargo xtask", "SUMI_CURSOR=hardware cargo xtask"))
        self.report("--single", folder, valid=False)

    def test_nearest_rank_belongs_to_runs(self):
        self.pairs(n=20)
        for i in range(1, 21):
            path = self.root / f"pair-new-hvf-virtio-{i}" / "1" / "run.log"
            path.write_text(desktop().replace("fps=90", f"fps={i + 60}"))
        case = self.report()["pair-hvf-virtio"]["cases"]["full-0x0"]
        self.assertIn("fps", case["investigate"])
        self.assertEqual(case["new"]["fps"], 70.5)
        self.assertEqual(case["new"]["fps_run_p95"], 79)
        self.assertEqual(case["new"]["fps_run_p99"], 80)

    def test_raw_deliberate_recovery_after_measurement_and_sub_tick_cpu(self):
        folder = self.pairs(kind="raw")
        cases = self.report()["raw-hvf-virtio"]["cases"]
        self.assertEqual(cases["frame"]["ref"]["guest_us_per_completion"], 1750)
        self.assertIsNone(cases["patch"]["new"]["cpu_us_per_completion"])
        (folder / "run.log").write_text(raw().replace("count=1024", "count=1"))
        self.report(valid=False)
        (folder / "run.log").write_text(raw().replace("CPU 0:01.00", "CPU 0:01.23"))
        self.report(valid=False)
        recovery = "  1.220  dispd  GPU present failed Invalid, using boot display\n"
        (folder / "run.log").write_text(raw().replace(BOOT, BOOT + recovery))
        self.report(valid=False)

    def test_fence_correlates_with_current_generation_and_release(self):
        sample = (
            "  0.194  windowd  scene clock=monotonic_ns generation=1 epoch=2 submission=1 slot=0 snapshot=2 sent=6 refresh=unknown\n"
            "  0.198  gpu  fence pool=7 epoch=2 submission=1 start_ns=8 transferred_ns=9 selected_ns=0 flushed_ns=12\n"
            "  0.228  dispd  direct generation=1 epoch=2 submission=1 slot=0 read=0 wrote=0 ready_ns=5 done_ns=16 presented=true\n"
            "  0.229  windowd  lease generation=1 epoch=2 submission=1 slot=0 release_received_ns=19\n"
            "  0.240  windowd  oldest submission_to_backend_ns=17000000\n")
        source = desktop(stress=True).replace(BOOT, BOOT + sample)
        folder = self.run_log("trace", 0, source, "mixed")
        run = self.report("--single", folder)[str(folder)]
        self.assertEqual(run["fences"][0]["flushed_ns"], 12)
        self.assertEqual(run["oldest_submission_to_backend_ns"], 17000000)
        for old, new in [("flushed_ns=12", "flushed_ns=17"), ("selected_ns=0", "selected_ns=4"),
                         ("lease generation=1", "lease generation=2"), ("pool=7 epoch=2", "pool=7 epoch=4")]:
            (folder / "run.log").write_text(source.replace(old, new))
            self.report("--single", folder, valid=False)
        self.assertNotIn("driver_wake", run["fences"][0]["stages_ns"])
        split = source.replace(
            "  0.229  windowd  lease",
            "  0.228  dispd  returned epoch=2 submission=1 woke_ns=14 replied_ns=18\n  0.229  windowd  lease")
        (folder / "run.log").write_text(split)
        stages = self.report("--single", folder)[str(folder)]["fences"][0]["stages_ns"]
        self.assertEqual((stages["driver_wake"], stages["dispd_handle"], stages["dispd_reply"]), (2, 2, 2))
        self.assertEqual(stages["driver_return"], 4)
        # A stale wake stamp leaves the return unsplit but the run valid.
        (folder / "run.log").write_text(split.replace("woke_ns=14", "woke_ns=11"))
        stages = self.report("--single", folder)[str(folder)]["fences"][0]["stages_ns"]
        self.assertNotIn("driver_wake", stages)

    def test_copy_matches_scene_backend_and_release(self):
        sample = (
            "  0.194  windowd  scene clock=monotonic_ns generation=1 epoch=2 submission=1 slot=0 snapshot=2 sent=6 refresh=unknown\n"
            "  0.198  dispd  copy generation=1 epoch=2 submission=1 slot=0 start_ns=5 copy_ns=12 reads=3 read=24 wrote=24\n"
            "  0.228  windowd  seat generation=1 epoch=2 submission=1 slot=0 copy_ns=12 backend_ns=14\n"
            "  0.229  windowd  lease generation=1 epoch=2 submission=1 slot=0 release_received_ns=19\n"
            "  0.240  windowd  oldest submission_to_backend_ns=17000000\n")
        source = desktop(stress=True).replace(BOOT, BOOT.split("  0.030")[0] + sample)
        folder = self.run_log("copy", 0, source.replace("device=virtio", "device=bochs"), "mixed")
        meta = folder / "meta"
        meta.write_text(meta.read_text().replace("--gpu virtio", "--gpu bochs"))
        run = self.report("--single", folder)[str(folder)]
        self.assertEqual(run["copies"][0]["reads"], 3)
        source = (folder / "run.log").read_text()
        for old, new in [("backend_ns=14", "backend_ns=10"), ("copy_ns=12 reads", "copy_ns=11 reads"),
                         ("lease generation=1", "lease generation=2"), ("wrote=24", "wrote=23"),
                         ("start_ns=5", "start_ns=1"), ("reads=3", "reads=0")]:
            (folder / "run.log").write_text(source.replace(old, new))
            self.report("--single", folder, valid=False)

    def test_stress_deadlines_and_releases(self):
        folder = self.run_log("smoke", 0, desktop(stress=True), "mixed")
        run = self.report("--single", folder)[str(folder)]
        self.assertEqual(run["cases"]["mixed"]["over_16ms667"], 2)
        self.assertEqual(run["seat_totals"]["released"], 1005)
        self.assertEqual(run["last_cumulative_gpu_sample"]["queue_us"], 623711)
        for old, new in [("released=1005", "released=1004"), ("switches=", "lost="),
                         ("frames=1000", "frames=999")]:
            (folder / "run.log").write_text(desktop(stress=True).replace(old, new))
            self.report("--single", folder, valid=False)

    def test_reject_bad_evidence(self):
        folder = self.pairs()
        for old, new in [
            ("accel=hvf", "accel=tcg"), ("device=virtio", "device=vga"),
            ("virtio GPU bound", "using boot display"), ("read=0", "using boot display"),
            ("read=0", "read=320"),
            ("frames=60", "frames=58"), ("bench complete", "interrupted"),
            ("p99=200", "p99=99"), ("backend us", "broken us"),
            ("CPU 0:01.00", "CPU 0:09.00"), ("QEMU CPU", "missing"),
            ("seat_bytes=4096000", "seat_bytes=16"),
        ]:
            with self.subTest(old=old):
                (folder / "run.log").write_text(desktop().replace(old, new))
                self.report(valid=False)

    def test_reject_incomplete_failed_or_overlapping_runs(self):
        self.pairs(n=4)
        self.report(valid=False)
        folder = self.pairs()
        meta = folder / "meta"
        original = meta.read_text()
        for old, new in [("PASS", "FAIL"), ("11.1.4", "11.1.3"), ("19:22:22", "19:22:20"),
                         ("a" * 40, "b" * 40)]:
            meta.write_text(original.replace(old, new))
            self.report(valid=False)
        meta.unlink()
        self.report(valid=False)

    def test_select_independent_group_during_collection(self):
        self.pairs()
        self.pairs(n=1, kind="raw")
        self.report(valid=False)
        self.report("--group", "pair-hvf-virtio", self.root)
        self.report("--group", "raw-hvf-virtio", self.root, valid=False)
        self.pairs(kind="raw")
        self.report(valid=False)  # Desktop and raw fixtures ran concurrently.
        self.pairs(kind="raw", start=30)
        self.assertEqual(len(self.report()), 2)


if __name__ == "__main__":
    unittest.main()
