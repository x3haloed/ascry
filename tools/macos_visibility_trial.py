#!/usr/bin/env python3
"""Exercise real macOS minimization, liveness, and restoration through the viewer.

Keep a native motion fixture running on the host for the stronger production
check. The driver invokes AppKit window transitions; visibility is read by the
ordinary viewer policy. No synthetic protocol visibility state is injected.
"""
import argparse
import json
from pathlib import Path
import queue
import time
from viewer_driver import ViewerDriver


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('profile', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--binary', type=Path, default=Path('target/release/ascry'))
    parser.add_argument('--seconds', type=float, default=25)
    args = parser.parse_args()
    if not 20 <= args.seconds <= 120:
        parser.error('pause must be 20..120 seconds to exceed the normal socket timeout')
    with ViewerDriver(args.binary.resolve(), args.profile, args.output) as driver:
        before = driver.command('capture')
        minimized = driver.command('minimize', minimized=True)
        if not minimized['minimized']:
            raise AssertionError('native window did not minimize')
        print('native window minimized', flush=True)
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
                raise RuntimeError('viewer exited while minimized: ' + ''.join(driver.lines[-8:]))
            if event['event'] == 'frame':
                driver.frames.append(event)
                frames.append(dict(event, observed_after_seconds=time.monotonic() - started))
        restored = driver.command('minimize', minimized=False)
        if restored['minimized']:
            raise AssertionError('native window did not restore')
        after = driver.command('capture')
        late = [frame for frame in frames if frame['observed_after_seconds'] > 3]
        report = dict(wall_started=wall_started, wall_finished=time.time(),
                      pause_seconds=args.seconds, drained_frames=frames, late_frames=len(late),
                      before=before, after=after, minimized=minimized, restored=restored,
                      passed=not late)
    report['driver_exit_code'] = driver.process.returncode
    (args.output/'report.json').write_text(json.dumps(report, indent=2)+'\n')
    print(json.dumps(report, indent=2))
    if late or driver.process.returncode:
        raise SystemExit(1)


if __name__ == '__main__':
    main()
