#!/usr/bin/env python3
"""Drag a known window title bar through Ascry and record frame pacing.

Coordinates refer to a recent `drive` capture, in remote desktop pixels.
The test moves a real window and returns it to the starting position each cycle.
It reports decoded-frame pacing, not input-to-photon latency.
"""
import argparse
import json
from pathlib import Path
import statistics

from viewer_driver import ViewerDriver


def summarize(frames):
    gaps = sorted((b["elapsed_us"] - a["elapsed_us"]) / 1000
                  for a, b in zip(frames, frames[1:]))
    def p95(values):
        ordered = sorted(values)
        return ordered[int((len(ordered) - 1) * .95)] if ordered else None
    elapsed = (frames[-1]["elapsed_us"] - frames[0]["elapsed_us"]) / 1e6 if len(frames) > 1 else 0
    return {
        "frames": len(frames),
        "frame_delivery_fps": (len(frames) - 1) / elapsed if elapsed else None,
        "frame_interval_ms_p50": statistics.median(gaps) if gaps else None,
        "frame_interval_ms_p95": p95(gaps),
        "frame_interval_ms_max": max(gaps) if gaps else None,
        "capture_ms_p95": p95([f["capture_us"] / 1000 for f in frames]),
        "encode_ms_p95": p95([f["encode_us"] / 1000 for f in frames]),
    }


def changed_pixels(before, after):
    """Read the driver's fixed P6 format and reject stationary/blank trials.

    This is a guard against meaningless timing results, not proof that the
    intended window moved; retain the captures for visual verification.
    """
    images = []
    for path in [before, after]:
        magic, dimensions, maximum, pixels = Path(path).read_bytes().split(b"\n", 3)
        width, height = map(int, dimensions.split())
        if magic != b"P6" or maximum != b"255" or len(pixels) != width * height * 3:
            raise ValueError(f"invalid driver capture: {path}")
        images.append((dimensions, pixels))
    if images[0][0] != images[1][0]:
        raise ValueError("desktop dimensions changed during drag")
    a, b = images[0][1], images[1][1]
    return sum(a[i:i + 3] != b[i:i + 3] for i in range(0, len(a), 3))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("profile", type=Path)
    parser.add_argument("output_directory", type=Path, help="must not already exist")
    parser.add_argument("--binary", type=Path, default=Path("target/release/ascry"))
    parser.add_argument("--start", type=int, nargs=2, required=True, metavar=("X", "Y"))
    parser.add_argument("--end", type=int, nargs=2, required=True, metavar=("X", "Y"))
    parser.add_argument("--cycles", type=int, default=5)
    parser.add_argument("--duration", type=float, default=1)
    parser.add_argument("--steps", type=int, default=60)
    args = parser.parse_args()
    if not (1 <= args.cycles <= 100 and .1 <= args.duration <= 30 and 1 <= args.steps <= 1000):
        parser.error("cycles 1–100, duration 0.1–30 seconds, steps 1–1000 required")
    report = {"start": args.start, "end": args.end, "cycles": []}
    with ViewerDriver(args.binary, args.profile, args.output_directory) as driver:
        width, height = driver.ready["width"], driver.ready["height"]
        if any(not (0 <= x < width and 0 <= y < height) for x, y in [args.start, args.end]):
            parser.error("drag coordinates must be inside the received desktop")
        for _ in range(args.cycles):
            before = driver.command("capture")
            driver.drag(args.start, args.end, args.duration, args.steps)
            after = driver.command("capture")
            driver.drag(args.end, args.start, args.duration, args.steps)
            restored = driver.command("capture")
            frames = [f for f in driver.frames if before["elapsed_us"] < f["elapsed_us"] < after["elapsed_us"]]
            forward_changes = changed_pixels(before["path"], after["path"])
            reverse_changes = changed_pixels(after["path"], restored["path"])
            visible_change = min(forward_changes, reverse_changes) >= 500
            result = {"before": before["path"], "after": after["path"], "restored": restored["path"],
                      "forward_changed_pixels": forward_changes,
                      "reverse_changed_pixels": reverse_changes,
                      "visible_change": visible_change}
            if visible_change:
                result.update(summarize(frames))
            else:
                result["error"] = "No substantial visual change; check console lock and title-bar coordinates."
            report["cycles"].append(result)
            print(json.dumps(result), flush=True)
            if not visible_change:
                break
    report["exit_code"] = driver.process.returncode
    (args.output_directory / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    if driver.process.returncode:
        raise SystemExit(driver.process.returncode)
    if any(not cycle["visible_change"] for cycle in report["cycles"]):
        raise SystemExit(2)


if __name__ == "__main__":
    main()
