# Stream scheduling (protocol 6)

Peers upgrade together. Protocol 6 replaces protocol 5; older wire formats are
rejected. Media codec selection still describes the current endpoints' supported
codecs. There is no negotiation of older protocol versions.

## Intentional source waiting

The frame header is 36 bytes. The first 32 bytes retain their field ordering;
the final network-order u32 is `source_wait_micros`. This is deliberate waiting
for capture changes after the host received that frame request, including any
such wait behind an earlier queued request. It excludes capture/encode work.
The host records completed wait intervals and intersects them with the request's
receipt time. The receiver subtracts this duration for delivery adaptation only;
raw request age remains observable and is not called physical input latency.

On the macOS ScreenCaptureKit/VideoToolbox path, a fresh capture generation is
encoded promptly. A stable image gets two quality-refinement frames after
150 ms settling, then capture-change waits of up to 200 ms. New screen changes
signal the native condition immediately; a remote input action is handled by
an independent control loop and does not wait for this video condition.
This lets source cadence drive useful encoding without a user-selected mode.
The existing receiver delivery controller remains the resource ceiling.
These thresholds are macOS choices validated in the live checks documented
in `automatic-performance.md`; Linux/Windows do not use this capture policy.

## Visibility and liveness

An exact 8-byte message with type 8 and byte 7 equal to 0/1 reports hidden/visible
state. The video worker echoes it as a liveness acknowledgment. The viewer sends
it on visibility changes and at five-second intervals, independent of frame
requests. Acknowledgments never consume a frame-request slot.

A hidden/minimized macOS viewer stops issuing frame requests. Already requested
updates are decoded and applied in order so inter-frame state remains valid.
Their native buffer pointers are kept current even while hidden. Restoration
refills the bounded request window. Focus loss alone does not suspend graphics.
The macOS capture ceiling drops to 1 FPS while suspended and returns to 60 on
restoration; no new images are encoded without requests.

Control notifications are coalesced around the latest visibility state. A burst
of visibility changes cannot occupy all queue slots needed for the two bounded
H.264 requests. Native configuration updates run on the video worker, outside
the host input loop.

## Platform scope and evidence

The wire fields, bounded queue, and wait-aware adaptation are shared code.
Linux and Windows emit zero intentional source wait. Their native visibility
observation and capture throttling have not been implemented or tuned in this
campaign; their current capture and presentation paths remain supported.
macOS uses native window visibility and ScreenCaptureKit generation/condition
signaling. Live checks cover protocol 6, long minimization, restoration,
autonomous changes, and triggered-image response. Native mouse/key/scroll/drag
input and actual window repainting also have Mac-to-Mac checks.
Unit checks cover exact framing, malformed states, rejection of version 5,
queued-wait overlap, bounded static refinement, and visibility notification bursts.
See `automatic-performance.md` for the measured decoder/renderer experiments.
