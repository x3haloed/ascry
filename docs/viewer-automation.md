# Driving the viewer locally

## Native macOS mouse regression target

`tools/macos_mouse_target.swift` is a disposable native window with a draggable
square and a standard selectable text view. Build it on a Mac and launch its
app bundle on the host, passing an absolute path for its observation JSON.
The target needs no capture or input-injection permissions. It retains at most
128 event observations and overwrites its state file; it does not record the
rest of the desktop.

For example, on the host from the repository root:

```sh
mouse_trial_root=$(mktemp -d "${TMPDIR:-/tmp}/ascry-mouse.XXXXXX")
mkdir -p "$mouse_trial_root/MouseTarget.app/Contents/MacOS"
swiftc tools/macos_mouse_target.swift \
  -o "$mouse_trial_root/MouseTarget.app/Contents/MacOS/mouse-target"
python3 - "$mouse_trial_root/MouseTarget.app/Contents/Info.plist" <<'PY'
import plistlib, sys
with open(sys.argv[1], 'wb') as output:
    plistlib.dump(dict(CFBundleExecutable='mouse-target',
                      CFBundleIdentifier='dev.ascry.mouse-test',
                      CFBundleName='Ascry Mouse Test',
                      CFBundlePackageType='APPL'), output)
PY
codesign --force --sign - "$mouse_trial_root/MouseTarget.app"
open -n "$mouse_trial_root/MouseTarget.app" --args "$mouse_trial_root/state.json"
printf '%s\n' "$mouse_trial_root/state.json"
```

With that window in front and other Ascry viewers disconnected, run on the client:

```sh
python3 tools/macos_mouse_trial.py CLIENT_PROFILE NEW_OUTPUT_DIRECTORY \
  --state-ssh user@host --state-path ABSOLUTE_HOST_STATE_JSON
```

The trial sends real pointer input to the host and tests native double-click
word selection, ReleaseAll resetting click counts, and a burst content drag.
It also reports one-, two-, and eight-movement native title-bar drags as
characterization, not pass/fail gates. The directly driven local control also
loses the first title-bar movement, so treating that observation alone as a
remote-input regression gives a false positive. Only the disposable target
window is moved; close it after the trial. `report.json` and the ordinary driver
log are retained in the new output directory.

## Viewer driver

`ascry drive CLIENT_CONFIG_PATH NEW_OUTPUT_DIRECTORY` opens the real native
viewer with an explicit stdin automation driver. Use it for repeatable input,
frame, and recovery tests when OS desktop automation cannot drive the window.
It loads the same pinned identity/profile and optional managed SSH tunnel as
`connect`, and uses the ordinary authenticated session, decoder, frame buffers,
pointer normalization, and input-message sender. It adds no host protocol,
network listener, or separate authorization path.

This mode deliberately replaces local mouse/keyboard sampling with ordered
commands. It does not establish that a macOS event, accessibility action, or
computer-use plugin gesture reaches the ordinary viewer. Native input pickup,
focus behavior, and OS-to-viewer coordinate conversion still need their own
integration coverage. The normal `connect` UI retains its focus rules.

## Protocol

Send one JSON object per stdin line, at most 4096 bytes. Every command needs a
strictly increasing unsigned `id`. Wait for the `ready` event before sending
input. Coordinates are integer pixels of the received desktop, as shown in
captures; the `ready` event supplies its width and height.

```json
{"id":1,"action":"move","x":400,"y":106}
{"id":2,"action":"button","button":"left","pressed":true}
{"id":3,"action":"move","x":520,"y":166}
{"id":4,"action":"button","button":"left","pressed":false}
{"id":5,"action":"capture"}
{"id":6,"action":"key","usage":225,"pressed":true}
{"id":7,"action":"key","usage":225,"pressed":false}
{"id":8,"action":"scroll","horizontal":0,"vertical":1}
{"id":9,"action":"paste","text":"hello — café λ"}
{"id":10,"action":"release"}
{"id":11,"action":"watch_pixel","x":800,"y":500,"r":255,"g":0,"b":0,"tolerance":20}
{"id":12,"action":"close"}
```

`paste` sends UTF-8 through
the existing clipboard-paste path. It replaces the host clipboard and invokes
the host paste shortcut in the focused application.
The 4096-byte command-line limit also applies to JSON containing pasted text.

Buttons are `left`, `middle`, or `right`; keyboard usages are USB HID page 0x07
values, matching the existing Ascry input protocol. The example coordinates
are illustrative: inspect a recent capture before choosing an interaction.
Unknown fields/actions, invalid coordinates, duplicate IDs, malformed JSON,
and oversized lines terminate the run. `close` or stdin EOF releases held
input and disconnects. A failed session exits instead of replaying a stale
gesture after reconnection; start a new driver to reconnect.

Machine-readable stdout records begin with `ASCRY_DRIVER `, followed by JSON.
Other stdout lines remain normal viewer diagnostics. Continuously drain stdout
while driving the viewer. Events include:

- `ready`: desktop `width` and `height`.
- `input_sent`: command `id`; indicates the authenticated send completed.
- `frame`: sequence number, capture/encode microseconds, payload bytes.
- `capture`: command `id`, frame sequence, and output path.
- `pixel_observed`: command `id`, frame sequence, actual RGB value, and elapsed
  microseconds from starting a `watch_pixel` command to decoding the first
  matching frame. The watch begins after preceding input and ignores frames
  already in flight; it fails after five seconds without a match.
- `closing`: acknowledgment of an explicit close command.

Every record includes monotonic `elapsed_us` since driver startup. Input send
acknowledgments are not host input acknowledgments or input-to-photon timings.
Frame events describe decoded viewer content, not the physical monitor's
scanout. Hardware input and output latency are outside these measurements.
With a visual target that changes color in response to remote input,
`watch_pixel` measures authenticated input-send to decoded-image latency.
Its frame barrier conservatively includes queued frames and its result still
excludes viewer display scanout and physical monitor latency.

A capture waits for a frame request issued after preceding commands; frames
already in flight cannot satisfy it. Later commands wait behind the capture.
Application/compositor redraw can require additional frames. Captures use the
same pixels submitted to the viewer, written as P6 RGB PPM files. The output
directory must be new. On Unix it is created with mode 0700 and snapshot files
with mode 0600; existing files are never overwritten.

## Python driver and drag trial

`tools/viewer_driver.py` provides a standard-library Python context manager for
commands, clicks, key presses, captures, timed drags, and EOF cleanup:

```python
from viewer_driver import ViewerDriver

with ViewerDriver("target/release/ascry", "client.conf", "/tmp/ascry-new-run") as viewer:
    print(viewer.ready)
    print(viewer.command("capture"))
```

Put `tools` on Python's import path when importing that helper. To measure a
known window title bar, first obtain a capture and choose visible coordinates:

```sh
python3 tools/drag_trial.py client.conf /tmp/ascry-new-drag-trial \
  --start 400 106 --end 520 166 --cycles 5
```

Each cycle drags forward and back, saves before/after/restore captures, and
reports frame pacing plus host capture/encode timing. `report.json` and
`driver.log` retain the results. The script validates coordinates and bounded
trial parameters. It requires at least 500 changed pixels in each direction;
otherwise it retains the captures, omits performance statistics, and exits 2.
This rejects a locked black desktop and stationary captures, but cannot know
whether the selected pixels are a title bar;
inspect the images or independently query the host window position. It moves
the real physical-console window through Ascry's input channel.

## Live verification, 2026-09-05

A macOS driver controlled the resident Debian X11 desktop at 1024×768 through
the established SSH tunnel. Five cycles (ten drags, 60 movement steps per drag)
produced five verified image sets: the terminal's horizontal black-content span
moved from `[61, 863)` to `[180, 982)` and returned to `[61, 863)` every time.
An independent X11 window query also verified the move and restoration. The
one-pixel difference from the requested 120-pixel horizontal move is the
existing normalized-coordinate quantization in the Linux input backend.

Separate physical-console queries observed Shift down during a driver command
and released after both normal EOF (exit 0) and rejected out-of-bounds input
(exit 1). Subsequent sessions authenticated and captured successfully. These
checks establish repeatable driving and cleanup; they do not establish native
computer-use-plugin compatibility.

The text-paste check found that the Linux host process had started before the
graphical login and lacked `DISPLAY`, even though capture had an explicit
`display` setting. The Linux service renderer now exports that configured
display for the clipboard library as well. The resident unit was corrected and
restarted; Unicode paste into a new Mousepad document then succeeded. The
sample text was undone and its test document closed. Existing restored editor
documents were preserved.

## macOS visibility trial

The driver accepts `{"id":1,"action":"minimize","minimized":true}` (and
`false` to restore). It invokes the actual AppKit window transition. The
`window_state` event is emitted only after native state matches the request;
subsequent commands wait for that transition. This handles asynchronous Dock
animation rather than treating the method return as completed minimization.
This window automation is macOS-only.

`tools/macos_visibility_trial.py PROFILE NEW_OUTPUT_DIRECTORY` keeps the real
window minimized for 25 seconds, beyond the normal 15-second socket timeout.
It allows three seconds for already-requested frames to drain, rejects later
frame delivery, restores the window, and captures again. Run the native fixture
with `60 --cover-desktop` on the host for the stronger moving-content case.
The fixture supports fixed 0/24/30/60 FPS and a desktop-covering window; its state
JSON reports marker coordinates and screen size for resolution-aware probes.
