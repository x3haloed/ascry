#!/usr/bin/env python3
"""Run the macOS-only native phase workload through the authenticated viewer.

Build/install macos_performance_target.swift as an app before running. This
controls only that disposable fixture. Captures include the physical desktop;
outputs are private through ViewerDriver. Source timer rates are not measured
presentation rates. Power log analysis is a separate timestamp-aligned step.
"""
import argparse
import hashlib
import json
import os
import re
from pathlib import Path
import shlex
import subprocess
import time
from viewer_driver import ViewerDriver


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('profile', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--binary', type=Path, default=Path('target/release/ascry'))
    parser.add_argument('--host', required=True)
    parser.add_argument('--fixture-app', required=True)
    parser.add_argument('--state-path', required=True)
    parser.add_argument('--decoder', choices=['software', 'hardware'], required=True)
    parser.add_argument('--renderer', choices=['continuous', 'ondemand'], default='continuous')
    parser.add_argument('--cover-desktop', action='store_true')
    args = parser.parse_args()
    if args.host.startswith('-') or not all(p.startswith('/') for p in (args.fixture_app, args.state_path)):
        parser.error('use a host destination and absolute remote paths')
    binary = args.binary.resolve()
    def ssh(command):
        return subprocess.check_output(['ssh', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=5', args.host, command], text=True, timeout=15)
    # Terminate only a previous instance of this exact fixture executable.
    fixture_exe = args.fixture_app + '/Contents/MacOS/performance-target'
    ssh('pkill -f ' + shlex.quote('^' + re.escape(fixture_exe) + '([[:space:]]|$)') + ' || true')
    os.environ['ASCRY_MACOS_DECODE'] = args.decoder
    os.environ['ASCRY_MACOS_RENDER'] = args.renderer
    started = time.time()
    observations = []
    with ViewerDriver(binary, args.profile, args.output) as driver:
        ssh('open -n ' + shlex.quote(args.fixture_app) + ' --args ' + shlex.quote(args.state_path)
            + (' --cover-desktop' if args.cover_desktop else ''))
        # Sample the middle of each phase; the last idle sample follows motion.
        deadline = time.monotonic() + 6
        for expected_phase in range(5):
            time.sleep(max(0, deadline - time.monotonic()))
            state = json.loads(ssh('cat ' + shlex.quote(args.state_path)))
            if state['phase'] != expected_phase:
                raise RuntimeError(f'expected phase {expected_phase}, got {state}')
            capture = driver.command('capture')
            observations.append(dict(state=state, capture=capture, wall_time=time.time()))
            print('captured phase', expected_phase, flush=True)
            deadline += 12
        frames = list(driver.frames)
    # Preserve exact binary identity and timing; git HEAD alone misses local edits.
    def percentile(values, percent):
        values = sorted(values)
        return values[(len(values)-1)*percent//100] if values else None
    encoded = [frame for frame in frames if frame['payload_bytes'] > 0]
    report = dict(decode_changed_p50_us=percentile([f['decode_us'] for f in encoded if 'decode_us' in f], 50),
                  decode_changed_p95_us=percentile([f['decode_us'] for f in encoded if 'decode_us' in f], 95),
                  submit_p95_us=percentile([f['submit_us'] for f in frames if 'submit_us' in f], 95),
                  request_age_p95_us=percentile([f['request_age_us'] for f in frames if 'request_age_us' in f], 95),
                  decoder=args.decoder, renderer=args.renderer, binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
                  wall_started=started, wall_finished=time.time(), phases=observations,
                  driver_exit_code=driver.process.returncode,
                  response_count=len(frames), encoded_images=sum(f['payload_bytes'] > 0 for f in frames),
                  scope='macOS native fixture, driver input, decoded captures; excludes physical scanout')
    (args.output/'report.json').write_text(json.dumps(report, indent=2)+'\n')
    (args.output/'trial.txt').write_text(f"wall_started={report['wall_started']}\nwall_finished={report['wall_finished']}\n")
    if driver.process.returncode:
        raise SystemExit(driver.process.returncode)


if __name__ == '__main__':
    main()
