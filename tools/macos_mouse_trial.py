#!/usr/bin/env python3
"""Exercise a disposable macos_mouse_target.swift window through Ascry's real driver.

SSH reads only the target's bounded observation file. Input uses the existing
pinned profile and authenticated Ascry session. This controls the physical
pointer and selection in the target; bring that window forward before running.
"""
import argparse
import json
from pathlib import Path
import shlex
import subprocess
import time

from viewer_driver import ViewerDriver


def batch(driver, commands):
    lines = []
    for action, fields in commands:
        driver.next_id += 1
        lines.append(json.dumps(dict(id=driver.next_id, action=action, **fields)))
    driver.process.stdin.write("\n".join(lines) + "\n")
    driver.process.stdin.flush()
    driver.wait_for("input_sent", driver.next_id)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("profile", type=Path)
    parser.add_argument("output_directory", type=Path, help="must not exist")
    parser.add_argument("--binary", type=Path, default=Path("target/release/ascry"))
    parser.add_argument("--state-ssh", required=True, help="SSH destination for test observations")
    parser.add_argument("--state-path", required=True, help="absolute path to the target's state JSON")
    args = parser.parse_args()
    if not args.state_path.startswith("/") or args.state_ssh.startswith("-"):
        parser.error("use an absolute state path and an SSH destination, not an option")

    def state():
        return json.loads(subprocess.check_output(
            ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=5", args.state_ssh,
             "cat -- " + shlex.quote(args.state_path)], text=True, timeout=10))

    def observe_after(before):
        previous = before["events"][-1]["timestamp"] if before["events"] else 0
        deadline = time.monotonic() + 3
        while time.monotonic() < deadline:
            observed = state()
            if observed["events"] and observed["events"][-1]["timestamp"] > previous:
                # The fixture flushes on a 50 ms timer; allow the event batch to settle.
                time.sleep(.1)
                return state()
            time.sleep(.05)
        raise TimeoutError("target did not observe new mouse input")

    def point(c, x, y):
        return round(c["x"] + x), round(c["y"] + c["height"] - y)

    results = []
    with ViewerDriver(args.binary.resolve(), args.profile, args.output_directory) as driver:
        before = state()
        x, y = point(before["content"], 425, 190)
        driver.click(x, y)
        time.sleep(before["doubleClickInterval"] + .15)
        before = state()
        driver.click(x, y)
        time.sleep(.1)
        driver.click(x, y)
        after = observe_after(before)
        counts = [event["clicks"] for event in after["events"][-4:]]
        results.append(dict(test="native_double_click", selected_text=after["selectedText"],
                            counts=counts, passed=after["selectedText"] == "double"
                            and counts == [1, 1, 2, 2]))

        before = state()
        driver.command("release")
        driver.click(x, y)
        after = observe_after(before)
        counts = [event["clicks"] for event in after["events"][-2:]]
        results.append(dict(test="release_resets_click_sequence", counts=counts,
                            passed=counts == [1, 1]))

        before = state()
        c, square = before["content"], before["square"]
        x, y = point(c, square["x"] + 50, square["y"] + 50)
        driver.command("move", x=x, y=y)
        batch(driver, [("button", dict(button="left", pressed=True)),
                       ("move", dict(x=x + 120, y=y)),
                       ("button", dict(button="left", pressed=False))])
        after = observe_after(before)
        delta = after["square"]["x"] - square["x"]
        results.append(dict(test="burst_content_drag", displacement=delta,
                            passed=abs(delta - 120) < 1))
        if abs(delta) > 1:
            driver.command("move", x=round(x + delta), y=y)
            batch(driver, [("button", dict(button="left", pressed=True)),
                           ("move", dict(x=x, y=y)),
                           ("button", dict(button="left", pressed=False))])
            restored = observe_after(after)
            results.append(dict(test="burst_content_drag_restore",
                                passed=abs(restored["square"]["x"] - square["x"]) < 1))

        for steps in [1, 2, 8]:
            before = state()
            w = before["window"]
            x, y = round(w["x"] + w["width"] / 2), round(w["y"] + 16)
            driver.command("move", x=x, y=y)
            commands = [("button", dict(button="left", pressed=True))]
            commands += [("move", dict(x=x + round(120 * i / steps), y=y))
                         for i in range(1, steps + 1)]
            commands += [("button", dict(button="left", pressed=False))]
            batch(driver, commands)
            after = observe_after(before)
            results.append(dict(test="native_title_drag_characterization", steps=steps,
                                displacement=after["window"]["x"] - w["x"]))

    report = dict(results=results, driver_exit_code=driver.process.returncode)
    (args.output_directory / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))
    if driver.process.returncode or any(not item.get("passed", True) for item in results):
        raise SystemExit(2)


if __name__ == "__main__":
    main()
