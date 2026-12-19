#!/usr/bin/env python3
"""Summarize serial Stage 1 measurements as JSON, without starting guests.

python3 xtask/scripts/graphics-report.py target/graphics-evidence/stage1
python3 xtask/scripts/graphics-report.py --group pair-hvf-virtio target/graphics-evidence/stage1
python3 xtask/scripts/graphics-report.py --single path/to/case/1 [...]

The root contains pair-{ref,new}-NAME-N/1 (desktop) or raw-{ref,new}-NAME-N/1
(gpu-check) or mixed-{ref,new}-NAME-N/1 (sustained updates), each with
meta and run.log. Run at least five serial pairs.
--single also reads historical and mixed stress runs. Missing instrumentation
in historical runs stays explicit. A CPU delta below one ps tick is censored.

Desktop latency percentiles come from the guest's individual completions.
The report takes the median of each run statistic, retaining the worst max.
The separate run_p95 and run_p99 fields are nearest ranks across whole runs.
For desktop comparisons completions_per_s uses the guest log stamps on
the CPU sampling boundaries (begin through receipt of the final result).
This includes the return path at millisecond resolution. Keep the guest
fps (through ready or copy), pointer and mixed backend rates distinct.
Uncapped synthetic rates and backend acknowledgements do not measure refresh.
"""

import argparse
from collections import defaultdict, deque
from datetime import datetime
import json
from pathlib import Path
import re
from statistics import median


CPU_TICK_US = 10_000  # Darwin ps -o time= prints hundredths.
SERIAL = r"(\d+\.\d+)\s+(dispd|windowd|gpu)\s+(.+)"
SIZES = {"0x0": 0, "480x300": 576000, "800x600": 1920000}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def date(line):
    # The runner records local date(1) with a timezone abbreviation.
    prefix, zone, year = line.rsplit(" ", 2)
    return datetime.strptime(prefix + " " + year, "%a %b %d %H:%M:%S %Y"), zone


def metadata(meta):
    lines = meta.splitlines()
    require(len(lines) >= 5 and lines[-2] == "PASS" and "FAIL" not in lines,
            "failed or incomplete run")
    start, zone = date(lines[0])
    stop, end_zone = date(lines[-1])
    require(zone == end_zone and start < stop, "invalid time interval")
    require(re.fullmatch(r"[a-f0-9]{40}", lines[1]), "missing revision")
    cmd = lines[-3]

    def option(pattern, default=None):
        found = re.findall(r"(?:^|\s)" + pattern + r"(\S+)", cmd)
        require(len(found) == 1 or (not found and default is not None), f"expected {pattern}")
        return found[0] if found else default

    arch = option(r"--arch(?:=|\s+)")
    gpu = option(r"--gpu(?:=|\s+)")
    accel = option("SUMI_ARM_ACCEL=", "tcg") if arch == "aarch64" else "tcg"
    require(arch in ("aarch64", "x86_64") and gpu in ("virtio", "vga", "bochs")
            and accel in ("tcg", "hvf") and (arch != "aarch64" or gpu != "vga"),
            "unsupported configuration")
    task = option(r"cargo xtask\s+")
    require(task in ("gpu-check", "desktop"), "expected desktop or gpu-check")
    kind = "raw" if task == "gpu-check" else option("SUMI_GRAPHICS_STRESS=", "bench")
    require(task == "gpu-check" or kind in ("bench", "mixed", "smoke"), "unsupported workload")
    versions = re.findall(r"^QEMU emulator version (.+)$", meta, re.M)
    require(versions, "missing QEMU version")
    config = dict(arch=arch, gpu=gpu, accel=accel, qemu=versions, zone=zone,
                  memory_mib=option("SUMI_DESKTOP_MEMORY_MIB=", "default"),
                  display="1920x1200" if "--large" in cmd.split() else "1280x800")
    trees = [line for line in lines[2:-3] if re.fullmatch(r"[a-f0-9]{40}", line)]
    require(len(trees) <= 1, "ambiguous candidate tree")
    cursor = option("SUMI_CURSOR=", "auto")
    require(cursor in ("auto", "software", "hardware"), "unknown cursor selection")
    return config, kind, lines[1], start, stop, dict(
        tree=trees[0] if trees else None, cursor=cursor)


def events(log, config, paired):
    expected = f"xtask: graphics device={config['gpu']} accel={config['accel']}"
    launch = False
    timings, markers, ticks, window, boundaries = deque(), [], [], [], []
    for line in log.splitlines():
        if line.startswith("xtask: graphics device="):
            require(line == expected, "mismatched QEMU device/accelerator")
            if not timings:
                launch = True
        if line.startswith("xtask: QEMU CPU "):
            m = re.fullmatch(r"xtask: QEMU CPU (\d+):([0-5]\d)\.(\d\d) at " + SERIAL, line)
            require(m, "bad QEMU CPU sample")
            minutes, seconds, hundredths = map(int, m.groups()[:3])
            ticks.append((60 * minutes + seconds) * 100 + hundredths)
            markers.append(m.groups()[3:])
        m = re.fullmatch(SERIAL, line.strip())
        if not m:
            continue
        _, tag, message = m.groups()
        window.append((tag, message))
        if ((tag == "dispd" and message.startswith("scanout bench ")) or
                (tag == "windowd" and message.startswith(("bench ", "stress ")))):
            timings.append(message)
            if message.endswith(" begin") or any(key in message for key in
                                                  (" frames=", " pointers=", " end count=")):
                boundaries.append(m.groups())
            end = len(window)
    require(timings, "missing benchmark events")
    require(launch or not paired, "missing QEMU device/accelerator")
    config["verified_launch"] = launch
    # Both walkthrough and gpu-check deliberately exercise fallback afterwards.
    if timings[0].startswith("scanout bench "):
        require(("dispd", "scanout check passed") in window[end:], "missing scanout check")
    window = window[:end]
    display = config["display"]
    require(("dispd", f"claimed the screen {display}") in window, "screen mode mismatch")
    bound = any(msg.startswith(f"virtio GPU bound {display} ") for _, msg in window)
    require(bound == (config["gpu"] == "virtio"), "VirtIO binding mismatch")
    require(not any(re.search(r"using boot display|fallback|GPU reopened|GPU import unsupported",
                              msg) for _, msg in window), "recovery during benchmark")
    require((not launch and not markers) or (markers == boundaries and ticks == sorted(ticks)),
            "missing or unordered QEMU CPU samples")
    return timings, deque(ticks), window, deque(row[0] for row in boundaries)


def take(lines, pattern):
    match = lines and re.fullmatch(pattern, lines.popleft())
    require(match, f"expected {pattern}")
    return match.groups()


def cases(lines, ticks, config, kind, side, stamps):
    measured = bool(ticks)
    stress = kind in ("mixed", "smoke")
    results = {}
    if kind == "raw":
        for name, count in (("frame", 120), ("patch", 1024)):
            take(lines, f"scanout bench {name} begin")
            elapsed, = take(lines, rf"scanout bench {name} end count={count} us=([1-9]\d*)")
            results[name] = dict(completions=count, guest_us_per_completion=int(elapsed) / count,
                                 completions_per_s=count * 1_000_000 / int(elapsed))
    else:
        label = "stress" if stress else "bench"
        full = 4 * (1920 * 1200 if config["display"] == "1920x1200" else 1280 * 800)
        starts = measured or lines[0].endswith(" begin")
        for mode in (["mixed"] if stress else ["full", "incremental"]):
            for size in (["mixed"] if stress else SIZES):
                if starts:
                    take(lines, f"{label} {size} begin")
                pointer = bool(lines and mode == "incremental" and size == "0x0"
                               and lines[0].startswith("bench 0x0 pointers="))
                split = bool(lines and stress and lines[0].startswith("stress mixed updates="))
                rate = r"frames=(\d+) fps=([1-9]\d*)"
                if pointer:
                    rate = r"pointers=(\d+) pps=([1-9]\d*)"
                if split:
                    rate = r"updates=(\d+) ups=([1-9]\d*) frames=700 pointers=300"
                pattern = rf"{label} {size} {rate} seat_bytes=(\d+) source_bytes=(\d+)"
                if stress:
                    pattern += r" reads=(\d+) over_16ms667=(\d+)"
                n, fps, seat, source, *extra = map(int, take(lines, pattern))
                row = dict(completions=n)
                if pointer:
                    row["pointer_updates_per_s"] = fps
                elif split:
                    row["mixed_updates_per_s"] = fps
                else:
                    row["fps"] = fps
                if pointer:
                    require(n == 60 and seat == source == 0, "pointer transferred desktop pixels")
                    row.update(pointer_completions=n, seat_bytes=seat, source_bytes=source)
                elif stress:
                    if split:
                        row.update(frames=700, pointer_only=300)
                    # workload::update has 69 reads per hundred completions.
                    require(n == 1000 and extra[0] == 690 and extra[1] <= n
                            and seat > 0 and source > 0, "bad mixed counters")
                    row.update(seat_bytes=seat, source_bytes=source, reads=extra[0],
                               over_16ms667=extra[1])
                else:
                    require(n == 60 and source == SIZES[size] and
                            (seat == full if mode == "full" else 0 < seat < full), "wrong workload")
                    row.update(seat_bytes_per_frame=seat, source_bytes_per_frame=source)
                modern = stress or side == "new" or bool(lines and " p99=" in lines[0])
                phases = ["route", "submit", "input"] if pointer else ["read", "compose", "submit", "input"]
                if modern:
                    phases.extend(["backend", "input_to_backend"])
                for phase in phases:
                    pattern = rf"{label} {phase} us p50=(\d+) p95=(\d+)"
                    if modern:
                        pattern += r" p99=(\d+) max=(\d+)"
                    values = list(map(int, take(lines, pattern)))
                    require(values == sorted(values) and
                            (stress or not modern or values[2] == values[3]),
                            "invalid latency percentiles")
                    for key, value in zip(("p50", "p95", "p99", "max"), values):
                        row[f"{phase}_{key}_us"] = value
                results["mixed" if stress else f"{mode}-{size}"] = row
            take(lines, f"{label} complete")
    require(not lines and (not measured or len(ticks) == 2 * len(results)),
            "extra or partial samples")
    for row in results.values():
        delta = None
        if measured:
            begin = ticks.popleft()
            delta = ticks.popleft() - begin
            if kind != "raw":
                # Both log markers are emitted in windowd. Use identical
                # endpoints across seat versions and pointer-only runs.
                start, stop = float(stamps.popleft()), float(stamps.popleft())
                elapsed_ms = round((stop - start) * 1000)
                require(elapsed_ms > 0, "missing or reversed acknowledgement interval")
                row["completions_per_s"] = row["completions"] * 1000 / elapsed_ms
        row["cpu_us_per_completion"] = delta * CPU_TICK_US / row["completions"] if delta else None
        row["cpu_ticks"] = delta
    return results


def trace_rows(window, sources):
    rows = {}
    for tag, msg in window:
        prefix = msg.split(" ", 1)[0]
        if (tag, prefix) not in sources:
            continue
        data = {k: int(v) for k, v in re.findall(r"(\w+)=(\d+)", msg)}
        if prefix == "seat" and "copy_ns" not in data:
            continue
        key = (data.get("epoch"), data.get("submission"))
        row = rows.setdefault(key, {})
        require(prefix not in row, "duplicate trace stage")
        row[prefix] = data
    return rows


def copy_samples(window, generation):
    rows = trace_rows(window, {("windowd", "scene"), ("dispd", "copy"),
                               ("windowd", "seat"), ("windowd", "lease")})
    samples = []
    for (epoch, submission), stages in rows.items():
        if "copy" not in stages:
            continue  # Historical runs lack per-strip counters.
        require(epoch and submission and len(stages) == 4, "incomplete copy trace")
        scene, copy, seat, lease = [stages[k] for k in ("scene", "copy", "seat", "lease")]
        require(scene.get("slot") in (0, 1)
                and all(part.get("slot") == scene["slot"] and part.get("generation") == generation
                        for part in stages.values()), "stale copy trace")
        require(copy.get("read") and copy["read"] == copy.get("wrote") and copy.get("reads")
                and copy.get("copy_ns") == seat.get("copy_ns"), "bad copy counters")
        # A concurrent reader can start before the send syscall returns.
        stamps = [scene.get("snapshot"), copy.get("start_ns"), copy.get("copy_ns"),
                  seat.get("backend_ns"), lease.get("release_received_ns")]
        require(all(stamps) and stamps == sorted(stamps), "inconsistent copy timestamps")
        samples.append({**scene, **copy, **seat, **lease})
    return samples


def fence_samples(window, generation):
    # The driver has a private pool generation. Only the authenticated
    # bridge can relate it to the desktop epoch and submission.
    rows = trace_rows(window, {("windowd", "scene"), ("dispd", "direct"),
                               ("gpu", "fence"), ("windowd", "lease"), ("dispd", "returned")})
    samples = []
    for (epoch, submission), stages in rows.items():
        if "fence" not in stages:
            continue
        returned = stages.pop("returned", {})
        require(epoch and submission and len(stages) == 4, "incomplete fence trace")
        scene, direct, fence, lease = [stages[k] for k in ("scene", "direct", "fence", "lease")]
        require(scene.get("slot") in (0, 1) and fence.get("pool")
                and all(part.get("slot") == scene["slot"] and part.get("generation") == generation
                        for part in (scene, direct, lease)), "stale fence trace")
        stamps = [scene.get("snapshot"), direct.get("ready_ns"), fence.get("start_ns"),
                  fence.get("transferred_ns"), fence.get("selected_ns"), fence.get("flushed_ns"),
                  direct.get("done_ns"), lease.get("release_received_ns")]
        if stamps[4] == 0:
            del stamps[4]
        require(all(stamps) and stamps == sorted(stamps), "inconsistent fence timestamps")
        moved = fence.get("moved_ns", 0)
        require(not moved or fence["start_ns"] <= moved <= direct["done_ns"],
                "move completed outside the joined job")
        # Dispatch includes IPC, kernel scheduling and receiver-side work.
        # sent is sampled after publication, so it may race an early read.
        stages_ns = {
            "producer_to_ready": direct["ready_ns"] - scene["snapshot"],
            "driver_dispatch": fence["start_ns"] - direct["ready_ns"],
            "transfer": fence["transferred_ns"] - fence["start_ns"],
            "device": max(moved, fence["flushed_ns"]) - fence["start_ns"],
            "driver_return": direct["done_ns"] - max(moved, fence["flushed_ns"]),
            "credit_return": lease["release_received_ns"] - direct["done_ns"],
        }
        # Newer dispd runs add a returned line: the wake that delivered the
        # driver's reply and the end of dispd's own replies. replied_ns is
        # taken after the send, so windowd may already hold the credit;
        # split only when the stamps are ordered.
        woke, replied = returned.get("woke_ns"), returned.get("replied_ns")
        finished = max(moved, fence["flushed_ns"])
        if woke and replied and finished <= woke <= direct["done_ns"] <= replied:
            stages_ns["driver_wake"] = woke - finished
            stages_ns["dispd_handle"] = direct["done_ns"] - woke
            stages_ns["dispd_reply"] = replied - direct["done_ns"]
        samples.append({**scene, **direct, **fence, **lease, "stages_ns": stages_ns})
    return samples


def run(folder, side=None):
    config, kind, revision, start, stop, inputs = metadata((folder / "meta").read_text())
    log = re.sub(r"\x1b\[[\d;]*m", "", (folder / "run.log").read_text(errors="replace"))
    lines, ticks, window, stamps = events(log, config, side is not None)
    result = dict(config=config, cpu_tick_us=CPU_TICK_US, kind=kind, base=revision, inputs=inputs,
                  cases=cases(lines, ticks, config, kind, side, stamps))
    stress = kind in ("smoke", "mixed")
    if config["gpu"] == "virtio" and (stress or (side == "new" and kind == "bench")):
        direct = [msg for tag, msg in window if tag == "dispd" and msg.startswith("direct ")]
        require(direct and all("read=0 wrote=0 " in msg and msg.endswith("presented=true")
                               for msg in direct), "missing direct scanout")
    if kind != "raw":
        # The historical input metric stops before the backend clock.
        # Direct frames have a readiness point, never a CPU copy.
        result["input_clock"] = "ready_ns" if any(
            tag == "dispd" and msg.startswith("direct ") for tag, msg in window
        ) else "copy_ns"
    plane = any("pointer_only" in row or "pointer_completions" in row
                for row in result["cases"].values())
    if kind != "raw":
        inputs["plane"] = plane
        require(inputs["cursor"] == "auto" or (inputs["cursor"] == "hardware") == plane,
                "requested and measured cursor paths differ")
    if plane:
        require(config["gpu"] == "virtio" and any(tag == "dispd" and
                msg.startswith("cursor plane upload generation=") for tag, msg in window),
                "missing cursor upload")
    if stress:
        totals = [msg for tag, msg in window if tag == "windowd" and msg.startswith("seat totals ")]
        require(totals, "missing stress totals")
        seat = {k: int(v) for k, v in re.findall(r"(\w+)=(\d+)", totals[-1])}
        if plane:
            counts = [msg for tag, msg in window if tag == "windowd"
                      and msg.startswith("pointer totals ")]
            require(counts, "missing pointer totals")
            ptr = {k: int(v) for k, v in re.findall(r"(\w+)=(\d+)", counts[-1])}
            require(ptr.get("offered", 0) >= 1004 and ptr["offered"] == ptr.get("completed")
                    and ptr.get("declined") == ptr.get("stale") == 0, "lost pointer credit")
            result["pointer_totals"] = ptr
        require(seat.get("completed", 0) >= (701 if plane else 1004)
                and seat.get("stale") == seat.get("skipped") == 0
                and seat.get("high") in (1, 2)
                and all(seat.get(k) == seat["completed"]
                        for k in ("offered", "admitted", "released")),
                "inconsistent stress totals")
        result["seat_totals"] = seat
        oldest = [m for tag, m in window if tag == "windowd" and m.startswith("oldest ")]
        if oldest:
            stamp = re.fullmatch(r"oldest submission_to_backend_ns=(\d+)", oldest[0])
            require(len(oldest) == 1 and stamp and int(stamp[1]) > 0, "bad oldest job")
            result["oldest_submission_to_backend_ns"] = int(stamp[1])
            if config["gpu"] == "virtio":
                samples = fence_samples(window, seat.get("generation"))
                require(samples, "missing driver trace")
                result["fences"] = samples
            else:
                result["copies"] = copy_samples(window, seat.get("generation"))
        # Driver snapshots include pre-benchmark activity and occur every 256
        # completions, independently of windowd's last measured frame.
        snapshots = [msg for tag, msg in window if tag == "gpu" and
                     msg.startswith(("presented ", "frames="))]
        if config["gpu"] == "virtio":
            require(len(snapshots) >= 2, "missing GPU counters")
            timing = re.fullmatch(r"presented (\d+) bytes (\d+) queue_us (\d+) "
                                  r"transfer_us (\d+) flush_us (\d+) select_us (\d+)",
                                  snapshots[-2])
            gpu = {k: int(v) for k, v in re.findall(r"(\w+)=(\d+)", snapshots[-1])}
            require(timing and int(timing[1]) == gpu.get("frames")
                    and {"direct", "switches", "imports", "pins", "live", "kicks",
                         "irq", "barriers", "cancelled"} <= gpu.keys(),
                    "partial GPU counters")
            keys = ("bytes", "queue_us", "transfer_us", "flush_us", "select_us")
            gpu.update(zip(keys, map(int, timing.groups()[1:])))
            cursor = [msg for tag, msg in window if tag == "gpu" and msg.startswith("cursor moves=")]
            if cursor:
                counts = {k: int(v) for k, v in re.findall(r"(\w+)=(\d+)", cursor[-1])}
                require({"moves", "move_us", "posts", "sparse", "avoided_bytes"} <= counts.keys()
                        and counts["posts"] <= counts["moves"] + gpu["cancelled"]
                        and counts["avoided_bytes"] >= 65536 * 4 * counts["sparse"],
                        "bad cursor or sparse counters")
                result["last_cumulative_cursor_sample"] = counts
            result["last_cumulative_gpu_sample"] = gpu
    return start, stop, result


def summarize(rows):
    result = {}
    require(all(row.keys() == rows[0].keys() for row in rows), "inconsistent latency fields")
    for key in rows[0]:
        values = sorted(row[key] or 0 for row in rows)
        value = max(values) if key.endswith("_max_us") else median(values)
        cpu = key == "cpu_us_per_completion"
        # With an even number of runs, either middle sample can be below
        # resolution. Do not invent a numeric median for that interval.
        censored = cpu and values[(len(values) - 1) // 2] == 0
        result[key] = None if censored else value
        if key in ("fps", "completions_per_s", "guest_us_per_completion") or cpu:
            for rank in (95, 99):
                q = values[(rank * len(values) + 99) // 100 - 1]
                result[f"{key}_run_p{rank}"] = None if cpu and q == 0 else q
    return result


def compare(ref, new):
    before, after = summarize(ref), summarize(new)
    changes, investigate = {}, []
    for key in ("fps", "completions_per_s", "cpu_us_per_completion", "input_p95_us",
                "input_to_backend_p95_us"):
        if before.get(key) and after.get(key) is not None:
            change = 100 * (after[key] - before[key]) / before[key]
            changes[key] = round(change, 3)
            if (-change if key in ("fps", "completions_per_s") else change) > 10:
                investigate.append(key)
    return dict(ref=before, new=after, change_percent=changes, investigate=investigate)


def groups(root, selected):
    found = defaultdict(dict)
    for path in sorted(root.iterdir()):
        m = re.fullmatch(r"(pair|raw|mixed)-(ref|new)-(.+)-([1-9]\d*)", path.name)
        if m:
            kind, side, name, number = m.groups()
            group = f"{kind}-{name}"
            if selected is None or group == selected:
                found[group][int(number), side] = path / "1"
    require(found, "no paired evidence directories")
    output, intervals = {}, []
    for name, paths in found.items():
        count = len(paths) // 2
        expected = [(i, s) for i in range(1, count + 1) for s in ("ref", "new")]
        require(count >= 5 and set(paths) == set(expected),
                f"{name} needs at least five complete pairs")
        ref, new, bases, clocks = [], [], {}, {}
        inputs = {}
        end = config = None
        for key in expected:
            path = paths[key]
            try:
                start, stop, item = run(path, key[1])
            except ValueError as exc:
                raise ValueError(f"{path}: {exc}") from exc
            require(end is None or end <= start, f"{path} overlaps or is out of order")
            end = stop
            intervals.append((start, stop, path))
            expected_kind = {"raw": "raw", "pair": "bench", "mixed": "mixed"}
            require(item["kind"] == expected_kind[name.split("-", 1)[0]], f"{path} wrong command")
            require(inputs.setdefault(key[1], item["inputs"]) == item["inputs"],
                    f"{path} changed candidate or cursor mode")
            require(config is None or config == item["config"], f"{path} configuration mismatch")
            config = item["config"]
            require(bases.setdefault(key[1], item["base"]) == item["base"],
                    f"{path} base revision changed")
            if "input_clock" in item:
                require(clocks.setdefault(key[1], item["input_clock"]) == item["input_clock"],
                        f"{path} input clock changed")
            (ref if key[1] == "ref" else new).append(item["cases"])
        cases = {
            k: compare([r[k] for r in ref], [r[k] for r in new]) for k in ref[0]
        }
        output[name] = dict(config=config, cpu_tick_us=CPU_TICK_US, pairs=count,
                            bases=bases, inputs=inputs, cases=cases)
        if clocks:
            output[name]["input_clock"] = clocks
    intervals.sort()
    for (_, stop, previous), (start, _, current) in zip(intervals, intervals[1:]):
        require(stop <= start, f"{previous} and {current} overlap")
    return output


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__,
                                  formatter_class=argparse.RawDescriptionHelpFormatter)
    mode = cli.add_mutually_exclusive_group()
    mode.add_argument("--single", action="store_true", help="inspect unpaired run directories")
    mode.add_argument("--group", help="select one comparison, e.g. pair-hvf-virtio")
    cli.add_argument("paths", type=Path, nargs="+")
    args = cli.parse_args()
    try:
        if args.single:
            report = {str(folder): run(folder)[2] for folder in args.paths}
        else:
            require(len(args.paths) == 1, "expected one evidence root")
            report = groups(args.paths[0], args.group)
        print(json.dumps(report, indent=2, allow_nan=False))
    except (OSError, ValueError, OverflowError) as error:
        cli.error(str(error))
