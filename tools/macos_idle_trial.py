#!/usr/bin/env python3
"""Measure a macOS viewer's steady idle CPU time and timed power-log window.

Start the desktop-covering fixed-0-FPS fixture on the host first. CPU time is a
per-process diagnostic, not energy. Analyze the separate power logs using the
recorded measurement window, after excluding startup and compilation.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import queue
import subprocess
import time
from viewer_driver import ViewerDriver


def cpu_seconds(pid):
    value = subprocess.check_output(['ps', '-p', str(pid), '-o', 'time='], text=True).strip()
    days = 0
    if '-' in value:
        day, value = value.split('-', 1)
        days = int(day)
    total = 0.0
    for component in value.split(':'):
        total = total * 60 + float(component)
    return total + days * 86400


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('profile', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--seconds', type=float, default=25)
    parser.add_argument('--renderer', choices=['continuous', 'ondemand'], default='ondemand')
    args = parser.parse_args()
    if not 10 <= args.seconds <= 120:
        parser.error('use a 10..120 second measurement window')
    binary = args.binary.resolve()
    digest = hashlib.sha256(binary.read_bytes()).hexdigest()
    os.environ['ASCRY_MACOS_RENDER'] = args.renderer
    with ViewerDriver(binary, args.profile, args.output) as driver:
        time.sleep(3)
        while True:
            try:
                event = driver.events.get_nowait()
            except queue.Empty:
                break
            if event['event'] == 'eof':
                raise RuntimeError('viewer exited during warmup')
        cpu_start = cpu_seconds(driver.process.pid)
        started = time.monotonic()
        wall_started = time.time()
        frames = []
        while time.monotonic() - started < args.seconds:
            remaining = args.seconds - (time.monotonic() - started)
            if remaining <= 0:
                break
            try:
                event = driver.events.get(timeout=min(.5, remaining))
            except queue.Empty:
                continue
            if event['event'] == 'eof':
                raise RuntimeError('viewer exited: '+''.join(driver.lines[-8:]))
            if event['event'] == 'frame':
                frames.append(event)
        elapsed = time.monotonic() - started
        wall_finished = time.time()
        cpu = cpu_seconds(driver.process.pid) - cpu_start
        report = dict(binary_sha256=digest, renderer=args.renderer,
                      wall_started=wall_started, wall_finished=wall_finished,
                      elapsed_seconds=elapsed, cpu_seconds=cpu,
                      cpu_percent_one_core=cpu / elapsed * 100,
                      responses=len(frames), encoded_images=sum(f['payload_bytes'] > 0 for f in frames),
                      scope='steady idle viewer process CPU; energy requires separate power log')
    report['driver_exit_code'] = driver.process.returncode
    (args.output/'report.json').write_text(json.dumps(report, indent=2)+'\n')
    (args.output/'trial.txt').write_text(f'wall_started={wall_started}\nwall_finished={wall_finished}\n')
    print(json.dumps(report, indent=2), flush=True)
    if driver.process.returncode:
        raise SystemExit(driver.process.returncode)


if __name__ == '__main__':
    main()
