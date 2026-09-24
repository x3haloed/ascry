#!/usr/bin/env python3
"""Verify supervised Linux host shutdown without accessing a desktop.

Run on Linux with --binary pointing to a built Ascry executable. Temporary
identities and configuration are isolated from the installed host.
"""
import argparse
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time


def check(binary, directory, stalled_handshake):
    with socket.socket() as reserve:
        reserve.bind(('127.0.0.1', 0))
        port = reserve.getsockname()[1]
    config = directory / 'host.conf'
    config.write_text(f'identity = host.key\nbind = 127.0.0.1:{port}\ntarget_fps = 30\ndisplay = :65534\n')
    environment = dict(os.environ, DISPLAY=':65535')
    process = subprocess.Popen([binary, 'serve-console-session', str(config)],
                               env=environment, stdin=subprocess.PIPE,
                               stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                               text=True)
    client = None
    try:
        deadline = time.monotonic() + 5
        while True:
            try:
                client = socket.create_connection(('127.0.0.1', port), timeout=.2)
                break
            except OSError:
                if process.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError('console worker did not listen')
                time.sleep(.02)
        if not stalled_handshake:
            client.close()
            client = None
            time.sleep(.1)
        started = time.monotonic()
        process.stdin.close()
        process.wait(timeout=2)
        elapsed = time.monotonic() - started
        log = process.stdout.read()
        if process.returncode != 0:
            raise RuntimeError(f'worker exited {process.returncode}: {log}')
        print(f'{"stalled handshake" if stalled_handshake else "idle"}: clean exit in {elapsed * 1000:.1f} ms')
    finally:
        if client:
            client.close()
        if process.poll() is None:
            process.kill()
            process.wait()
        process.stdout.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix='ascry-console-lifetime-') as temporary:
        directory = Path(temporary)
        # An isolated test identity, never paired or installed.
        (directory / 'host.key').write_text(os.urandom(32).hex())
        for stalled in [False, True]:
            check(args.binary, directory, stalled)


if __name__ == '__main__':
    main()
