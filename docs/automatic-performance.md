# Automatic performance tuning

This campaign targets macOS host and viewer energy, latency, and useful frame
cadence without user-selected modes. All four passes have been implemented and validated within the Mac-to-Mac
envelope below.
The measured benefits below apply to the tested Mac-to-Mac configuration, not
all Macs, whole-machine battery life, or Linux/Windows performance.

## Automatic behavior

One receiver delivery controller owns the FPS and bitrate ceilings. On macOS,
ScreenCaptureKit generation changes determine whether useful content exists
beneath those ceilings. A new generation wakes capture immediately, including
host-originated changes with no remote input. A stable image receives two
quality-refinement encodes after 150 ms settling, then waits for capture changes
with a 200 ms heartbeat. Input processing is independent of this video wait.
There is no separate low-FPS idle mode to climb out of: the next changed image
can use the current resource ceiling immediately.

The host measures deliberate capture waiting, including overlap behind an earlier
request, in protocol 6's `source_wait_micros`. The viewer subtracts it only when
judging delivery congestion; raw request age remains observable. Quiet content
must not be mistaken for a slow encoder or network. See `stream-scheduling.md`
for the exact single-version wire contract; protocol 5 is rejected.

The shared controller also tests recovery from a reduced FPS ceiling after
three target-seconds of changed images (at least 32). It doubles the ceiling
within the negotiated limit, drains the bounded in-flight evidence, and evaluates
32 images. A higher ceiling is retained only if p95 service latency increases by
no more than 5 ms; a failed or severe probe restores its prior ceiling. Quiet
heartbeats do not trigger these probes. This prevents a lower ceiling's own
latency from indefinitely blocking recovery after a network constraint clears.
The live tuning evidence is macOS-only; Linux/Windows receive shared logic with
unit coverage, without runtime optimization claims.

A minimized or hidden macOS viewer stops requesting video. Two already-issued
H.264 frames drain in order, preserving decoder references. Five-second control
acknowledgments keep the session alive. The host capture ceiling becomes 1 FPS
while suspended and returns to 60 on restoration. Losing keyboard focus alone
does not suspend graphics.

The macOS viewer automatically prefers verified VideoToolbox hardware decoding.
It falls back to OpenH264 if hardware cannot decode the first access unit;
after decoding starts, failures remain explicit to avoid changing reference
streams mid-GOP. Native BGRA pixels become packed `0x00RRGGBB` in one CPU copy,
and the display takes ownership of that allocation. Metal upload still copies:
this is not zero-copy presentation.

The macOS Metal view draws on demand, with invalidation for changed images and
normal native resize/exposure behavior. Unchanged responses pump events without
resubmitting pixels. A coalesced CFRunLoop source wakes the viewer for queued
network messages and driver commands; native input remains in AppKit's ordinary
dispatch path. A monotonic wake generation preserves notifications if AppKit
services the source while checking native events. No window crosses threads.
Two outstanding H.264 requests and two transport message slots bound buffering;
inter-frame images are decoded in order rather than arbitrarily discarded.

## Platform scope

| Path | macOS | Linux and Windows |
| --- | --- | --- |
| Source freshness and quiet waiting | ScreenCaptureKit generations, condition wake, bounded refinement | Existing paths; emit zero intentional wait; not tuned here |
| Visibility suspension | Native AppKit state and ScreenCaptureKit configuration | Native visibility/capture throttling not implemented by this campaign |
| Decode and copies | Verified VideoToolbox, packed pixel transfer, initial fallback | Existing decoders/copies unchanged; energy unvalidated here |
| Presentation/event wait | On-demand Metal view and CFRunLoop wake | Existing presentation and 4 ms receive/event polling unchanged |
| Delivery adaptation and wire | Shared bounded controller and protocol 6 | Shared code/tests, without runtime validation in this campaign |

Prior platform observations in `performance.md` retain their original scope.
Shared tests do not establish Linux or Windows energy efficiency or pacing.

## Evaluation contract

Compare equal-duration, repeatable workloads at the same resolution and visual
quality: static reading, typing, scrolling, dragging, and continuous 24/30/60 Hz
motion. Include idle-to-input and autonomous changes, minimize/restore, network
jitter, bandwidth limits, and constrained endpoint resources. Record exact binary
hashes, source state, endpoint/OS, power source, display, workload, duration, and
network conditions. Alternate baseline/candidate order to expose drift.

Report host and viewer energy separately. Process CPU time is a diagnostic,
not joules. Powermetrics CPU/GPU/ANE subsystem estimates exclude display and
unreported media-engine power; they are neither per-process nor wall power.
Keep raw observations distinct from summaries. Missing power data is not zero.
Exclude compilation, startup, and unrelated workloads from comparison windows.

Request age, decode time, submission time, decoded pixels, and actual native
output answer different questions. Submission timing excludes deferred GPU work.
Driver pixel observations exclude physical input and display scanout. Readability
and reliable input are acceptance constraints, not an energy tradeoff.

## Test environment and tooling

The viewer is a MacBook on AC power; the host is a Mac mini on AC power, macOS
27.0.1 build 26A434. Raw machine metadata and binary hashes are retained under
`work/energy-trial/` and `work/energy-v6/`. Work directories and desktop captures
are local-only and excluded from Git. The installed protocol-6 host is frozen at
bundle version 2026102906 to avoid repeated ad hoc signing/TCC grants.

`tools/macos_performance_target.swift` is a disposable AppKit fixture. Its
12-second phases are idle, requested 24/30/60 FPS moving bars, then idle with no
frame timer. Transitions originate on the host. A marker alternates red/blue on
phases and clicks; JSON records phase, click/key/drag/scroll counts, geometry, and
motion progress. Optional fixed 0/24/30/60 FPS and `--cover-desktop` isolate a
steady workload. Timer settings are not measured presentation cadence.

Build with `swiftc`, place the executable in an app bundle as described for the
mouse fixture in `viewer-automation.md`, and pass an absolute JSON output path.
`tools/macos_performance_trial.py` launches it through SSH and collects five
phase captures through the authenticated viewer. `--cover-desktop` controls the
full visible desktop. Reports include binary SHA256, timing windows, encoded
image counts, changed-image decode p50/p95, submission p95 and request-age p95.

`tools/macos_idle_trial.py PROFILE NEW_OUTPUT --binary BINARY` measures 25 seconds
of steady idle after three seconds warmup; start the covering fixed-0-FPS fixture
first. It reports child process CPU separately from energy. Use
`tools/macos_visibility_trial.py PROFILE NEW_OUTPUT --binary BINARY` for actual
native minimization longer than the ordinary socket timeout, restoration and
capture. The driver waits for the asynchronous native window state, not merely
the return from the minimize call.

`tools/summarize_power.py POWER_LOG TRIAL_LOG` integrates complete sampling
intervals inside `wall_started`/`wall_finished` epoch timestamps and reports
coverage. It assumes sample timestamps denote interval ends. CPU/GPU-only
recorders were used after two per-process powermetrics collectors aborted in
Apple accounting code; crash reports confirmed the failures. The replacement
viewer collector ran for the subsequent comparison campaign.

`stream-benchmark CLIENT_KEY HOST_PUBLIC_KEY ADDRESS FRAMES BITRATE_KBPS
FINAL_BITRATE_KBPS FPS` accepts FPS 2–60 (default 60). Equal bitrate arguments
hold that target fixed. This decode-only benchmark has no presentation window;
it cannot validate minimization, native repainting, or scanout.

Test-only environment overrides are `ASCRY_MACOS_DECODE=hardware|software`,
`ASCRY_MACOS_RENDER=continuous|ondemand`, and `ASCRY_MACOS_LOW_LATENCY=1`.
Ordinary users need none of them. Default rendering is on demand; low-latency
encoder rate control remains off based on the experiment below.

## Measured decoder comparison

Four approximately 55-second idle/24/30/60/idle runs used one binary and the
continuous renderer, in software/hardware/hardware/software order. Each delivered
all five marker phases, with no compilation in comparison windows.

| Run | Changed decode p50/p95 (ms) | Encoded images | Viewer estimate (W) | Host estimate (W) |
| --- | --- | --- | --- | --- |
| Software B | 7.766 / 9.453 | 1625 | 2.314 | 0.725 |
| Hardware B | 6.440 / 6.899 | 1612 | 1.074 | 0.588 |
| Hardware C | 6.451 / 6.912 | 1583 | 1.518 | 0.601 |
| Software C | 7.791 / 9.270 | 1628 | 2.332 | 0.587 |

Power coverage was 94.6–98.8%. Both hardware runs had lower decode time and
viewer subsystem estimates. Host variation and unequal delivered-image counts
remain visible; this supports preferring hardware here, not a universal optimum.
Raw reports: `work/energy-trial/decoder-{software,hardware}-{b,c}/`.

## Measured idle renderer comparison

A fixed-0-FPS fixture covered the host desktop. Same-binary trials used three
seconds warmup, then 25 seconds measurement. Binary SHA256 was
`1f704793d04f254283c1f600bf3c20d2bb47ee1c9cb477f2ede7e41ba726d13c`.

| Drawing | Viewer CPU seconds | Viewer estimate (W) | Host estimate (W) | Encoded images |
| --- | --- | --- | --- | --- |
| Continuous A | 7.28 | 0.473 | 0.465 | 37 |
| On-demand A | 0.55 | 0.222 | 0.467 | 28 |
| On-demand B | 0.50 | 0.316 | 0.457 | 19 |
| Continuous B | 7.09 | 0.510 | 0.490 | 15 |

Viewer power coverage was 89–97%. Both pairs support avoiding continuous idle
drawing on this Mac. Small desktop changes still occurred; these are subsystem
estimates, not display or whole-machine savings. Raw reports:
`work/energy-v6/idle-render-*`. A previous motion renderer comparison drifted
from 0.940 to 2.248 W and was inconclusive; its smaller submission-call timings
do not measure total rendering cost.

## Wake, quality, and input checks

Changing the wait mechanism alone does not establish an energy win. An initial
polling/AppKit-event/AppKit-event/polling comparison used 0.72/0.49/0.44/0.77
CPU seconds but viewer estimates 0.182/0.287/0.268/0.177 W. A subsequent
CF-source/polling/polling/CF-source comparison used 0.44/0.71/0.72/0.45 CPU
seconds and estimates 0.302/0.376/0.759/0.674 W. Host estimates stayed around
0.46–0.47 W. CPU improved; drift prevents a quantified energy claim for the wait.

The atomic clicked-pixel probe starts before move/down/up and observes a later
frame with the new marker color. Six earlier idle observations were
153.204/65.638/72.466/67.583/89.482/69.712 ms. The final CF-source viewer observed
194.704/88.048/90.179/65.054/90.904/96.377 ms after three seconds idle each.
These `input_trigger` timings are distinct from earlier `request_barrier`
measurements and exclude physical input and scanout. Click away from the watched
pixel: the captured cursor can otherwise obscure the target color.

The ordinary graphical viewer delivered native click, key, scroll and drag
input to the fixture (counts independently read on the host). Native screenshots
showed legible text, the expected marker repaint, and output after window zoom.
A host-originated transition from idle to 24 FPS motion appeared without input,
with the native viewer reporting 23.7 changed updates/s. Automation must target
the viewer helper, not the separate home-window process sharing its bundle ID.

Actual 25-second native minimization passed on a static fixture and a covering
60-FPS fixture. Exactly two in-flight frames drained within 22 ms, followed by
zero late frames, successful restoration/capture, and exit 0. A CF-source repeat
also passed (two frames within 10 ms). The 60-response idle adaptation check
retained 60 FPS / 20 Mbit/s ceilings despite 4.48 responses/s in its second half.
This checks that deliberate quiet-source waiting does not itself reduce quality.

A synthetic 120-frame 1920x1080 encoder experiment compared default versus
EnableLowLatencyRateControl. Encode p50/p95 was 6.457/6.944 versus 7.790/9.347 ms
on the viewer Mac, and 6.782/7.113 versus 9.677/10.174 on the Mini. Outputs were
667005 versus 323342/323979 bytes; FFmpeg independently decoded all 120 frames.
Smaller payload and slower encoding compete. This is neither equal-quality nor
end-to-end energy/latency proof, so the setting remains off by default.

## Delivery constraints and recovery

The final viewer SHA256 was
`5781b50d9a7b8b40642f25e1f8aae6ad610f46ded65a8d7def174fc08cf3173f`.
The covering native fixture requested 60 FPS in these checks:

| Condition | Changed images / measured seconds | Result |
| --- | --- | --- |
| Downstream 80 ms pause every 20 reads of up to 4096 bytes | 758 / 25.12 | Connected; captured during/after condition; restored 60 FPS ceiling |
| Viewer SIGSTOP for 100 ms every 1.5 s, 12 times | 1147 / 25.14 | Connected; captured during/after stalls; restored 60 FPS ceiling |
| 500 kbit/s downstream, raised to 100 Mbit/s at 30 s | 1741 / 60.12 and 1677 / 60.12 | Both repetitions recovered 60 FPS ceiling and captured during/after limit |

These are ordered application-stream simulations, not a claim about packet-loss
recovery or kernel-level network emulation. The bandwidth proxy is the existing
`throttle-once LOCAL_ADDRESS DESTINATION 500 100000 30` tool. The jitter proxy
preserves every byte and leaves upstream traffic unchanged. The stall trial
pauses only its own viewer child. Raw scripts, reports, and private captures are
retained under `work/energy-v6/adverse-*` and `work/energy-v6/*trial.py`.

The first bandwidth trial exposed a real controller problem: the reduced ceiling
could prevent its ordinary latency threshold from being met after recovery.
An unconstrained proxy control delivered about 48 changed updates/s, while the
previous controller stayed capped at 30 and delivered 14.45/s during seconds
40–60. The bounded upward probe described above recovered 51.25/s and 49.20/s
in two repetitions of that window. P95 request age improved from 179.981 ms to
50.073/55.815 ms. These are viewer/driver timings, not physical input-to-photon.
The text remained visually readable in captures while the 500 kbit/s limit was
still active, as well as afterward. Teardown may report a proxy broken pipe
when the authenticated viewer closes; viewer sessions exited successfully.

The final automatic phase trial delivered all five expected marker colors,
1428 responses and 1367 encoded images, exiting normally. Changed-image decode
p95 was 7.089 ms. Approximate middle-eight-second changed-image rates were
24.125/30.125/51.25 per second for requested 24/30/60 FPS. These align viewer
elapsed time with capture observations and fixture phase timestamps; they are
not physical presentation/scanout measurements or a promise of 60 FPS at this
resolution on every host.

## Four-pass completion audit

| Pass | Delivered and checked |
| --- | --- |
| 1: Baseline | Repeatable native workload, binary/timing identity, alternating comparisons and separately aligned host/viewer power estimates |
| 2: Idle/hidden work | Capture generations and wake condition, bounded static refinement, source-wait accounting, native long minimize/restore and independent input |
| 3: Decode/presentation | Verified hardware decode, packed allocation transfer, measured on-demand idle drawing, encoder tradeoff evaluated, bounded ordered buffers and native repaint/resize checks |
| 4: Automatic policy | Source-driven work beneath one resource ceiling, immediate changed-content wake, constrained delivery/jitter/stalls, bounded recovery probe and repeated real recovery |

Workspace tests: 95 passed, two privacy-dependent native tests ignored by the
ordinary runner. Live authenticated capture/input/window checks above supply
separate runtime evidence. Strict workspace/all-target Clippy and the release
build passed. Source is synchronized to the Mini; its installed host remains
the frozen, permission-approved protocol-6 binary rather than a fresh ad hoc
replacement.

Further opportunities include GPU-native presentation/copy removal, physical
input-to-photon and scanout instrumentation, wall/display power measurements,
more Mac hardware and real network conditions, and dedicated Linux/Windows
campaigns. None of those improvements is claimed by these four passes.
