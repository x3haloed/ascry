#!/usr/bin/env python3
"""Summarize macOS powermetrics CPU/GPU/ANE estimates within a timed trial.

Only complete sampling intervals inside the requested epoch-time window count.
This excludes boundary mixtures; callers must separately exclude compilation,
other workloads, and warmup. These are subsystem estimates, not wall power or
per-process joules. No third-party Python dependencies are required.
"""
import argparse
from datetime import datetime
import json
from pathlib import Path
import re

HEADER = re.compile(r"\*\*\* Sampled system activity \((.*?)\) \(([\d.]+)ms elapsed\)")
POWER = re.compile(r"^Combined Power \(CPU \+ GPU \+ ANE\): ([\d.]+) mW$", re.M)


def samples(text):
    headers = list(HEADER.finditer(text))
    for index, header in enumerate(headers):
        end = datetime.strptime(header[1], "%a %b %d %H:%M:%S %Y %z").timestamp()
        duration = float(header[2]) / 1000
        block = text[header.end():headers[index + 1].start() if index + 1 < len(headers) else len(text)]
        power = POWER.search(block)
        if power and duration > 0:
            yield end - duration, end, float(power[1]) / 1000


def summarize(text, start, end):
    if end <= start:
        raise ValueError("trial end must follow start")
    selected = [(a, b, w) for a, b, w in samples(text) if a >= start and b <= end]
    seconds = sum(b - a for a, b, _ in selected)
    joules = sum((b - a) * w for a, b, w in selected)
    return dict(samples=len(selected), covered_seconds=seconds,
                requested_seconds=end - start, coverage_fraction=seconds / (end - start),
                estimated_subsystem_joules=joules if selected else None,
                estimated_subsystem_watts=joules / seconds if seconds else None,
                scope="CPU + GPU + ANE estimates; excludes unreported subsystems and display",
                timing="sample timestamp treated as interval end; complete intervals only")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("power_log", type=Path)
    parser.add_argument("trial_log", type=Path, help="benchmark log with wall_started/wall_finished epoch timestamps")
    args = parser.parse_args()
    trial = args.trial_log.read_text()
    def stamp(name):
        match = re.search(r"^" + name + r"=([\d.]+)$", trial, re.M)
        if not match:
            parser.error("trial log lacks " + name)
        return float(match[1])
    result = summarize(args.power_log.read_text(), stamp("wall_started"), stamp("wall_finished"))
    result.update(power_log=str(args.power_log), trial_log=str(args.trial_log))
    print(json.dumps(result, indent=2))
    if result["samples"] == 0:
        raise SystemExit(2)


if __name__ == "__main__":
    main()
