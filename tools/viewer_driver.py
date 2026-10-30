#!/usr/bin/env python3
"""Small stdio client for `ascry drive`; uses no OS input injection."""
import json
from pathlib import Path
import queue
import subprocess
import threading
import time


class ViewerDriver:
    def __init__(self, binary, profile, output_directory):
        self.directory = Path(output_directory)
        if self.directory.exists():
            raise FileExistsError(f"output directory already exists: {self.directory}")
        self.events = queue.Queue()
        self.frames = []
        self.next_id = 0
        self.process = subprocess.Popen(
            [str(binary), "drive", str(profile), str(self.directory)],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            text=True, bufsize=1,
        )
        self.lines = []
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.reader.start()
        try:
            self.ready = self.wait_for("ready", timeout=25)
        except BaseException:
            self.close()
            raise

    def _read(self):
        for line in self.process.stdout:
            self.lines.append(line)
            if line.startswith("ASCRY_DRIVER "):
                self.events.put(json.loads(line[len("ASCRY_DRIVER "):]))
        self.events.put({"event": "eof"})

    def wait_for(self, event, command_id=None, timeout=10):
        deadline = time.monotonic() + timeout
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError(f"waiting for {event} {command_id}")
            item = self.events.get(timeout=remaining)
            if item["event"] == "frame":
                self.frames.append(item)
            if item["event"] == "eof":
                raise RuntimeError("viewer exited: " + "".join(self.lines[-8:]))
            if item["event"] == event and (command_id is None or item.get("id") == command_id):
                return item

    def command(self, action, **fields):
        self.next_id += 1
        request = {"id": self.next_id, "action": action, **fields}
        self.process.stdin.write(json.dumps(request, ensure_ascii=False) + "\n")
        self.process.stdin.flush()
        return self.wait_for({"capture": "capture", "watch_pixel": "pixel_observed", "minimize": "window_state",
                              "close": "closing"}.get(action, "input_sent"), self.next_id)

    def click(self, x, y):
        self.command("move", x=x, y=y)
        self.command("button", button="left", pressed=True)
        self.command("button", button="left", pressed=False)

    def key(self, usage):
        self.command("key", usage=usage, pressed=True)
        self.command("key", usage=usage, pressed=False)

    def drag(self, start, end, duration=1, steps=60):
        self.command("move", x=start[0], y=start[1])
        self.command("button", button="left", pressed=True)
        started = time.monotonic()
        for step in range(1, steps + 1):
            deadline = started + duration * step / steps
            time.sleep(max(0, deadline - time.monotonic()))
            self.command("move", x=round(start[0] + (end[0] - start[0]) * step / steps),
                         y=round(start[1] + (end[1] - start[1]) * step / steps))
        self.command("button", button="left", pressed=False)

    def close(self):
        if self.process.poll() is None:
            try:
                self.process.stdin.close()  # EOF must release held input and exit.
                self.process.wait(timeout=5)
            except (BrokenPipeError, subprocess.TimeoutExpired):
                self.process.terminate()
                try:
                    self.process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    self.process.kill()
                    self.process.wait()
        self.reader.join(timeout=2)
        if getattr(self, "ready", None) is not None and self.directory.is_dir():
            log = self.directory / "driver.log"
            if not log.exists():
                with log.open("x") as output:
                    output.writelines(self.lines)
        self.process.stdout.close()

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()
