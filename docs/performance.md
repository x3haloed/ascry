# Performance observations

## 2026-10-29: Mac host recovery and input verification

The installed Mac mini host was unavailable despite `host-agent-status`
reporting `enabled`. Its managed launch agent had attempted nearly 200,000
starts and was failing with exit 78; launchd reported it could not find or
execute the registered `BundleProgram`. The installed app itself executed its
platform probe and passed signature verification. Opening that same app and
unregistering/re-registering its agent restored service without replacing its
binary. This proves a registration repair for this incident, not its underlying
cause or durability across future OS updates.

After repair, launchd restarted the host after SIGKILL, and an existing normal
viewer resumed authenticated rendering in the same window. An H.264 180-frame
run delivered 48.23 fps with 26.34 ms frame-interval p95. A subsequent 1,200-frame
run delivered 40.08 fps with 37.17 ms p95 and 217.91 ms maximum interval;
capture p95 was 0.03 ms, encode p95 17.21 ms, and decode p95 10.95 ms.
These are uncontrolled live-desktop measurements, not a NoMachine comparison.

The supervised process exposed a separate health-check defect: its command was
`Contents/MacOS/ascry-host`, while the installed-host check expected an absolute
command string. The check now queries the process executable through
`proc_pidpath` and compares it with the canonical installed executable. A native
regression test launches a real child with relative `argv[0]` and verifies its
actual executable, including rejection of invalid process IDs.

The pending macOS viewer and host input changes were then built and installed
for a controlled trial. Updating the ad-hoc-signed host required the owner to
remove and re-add its privacy permissions. The previous app is retained on the
mini at `~/Repos/ascry/work/input-trial-20261029/Ascry Host.previous.app`.
The updated host remains at `~/Applications/Ascry Host.app`; its agent was
running and listening on port 4949 after the trial.

Through the normal native viewer, Command-F opened Finder search, separate
physical key presses produced `aB7`, and Escape plus Command-[ returned to the
original folder. This verifies shortcut delivery, shifted typing, and modifier
release for those cases. Two authenticated driver drag-and-return cycles moved
the Finder window 160 remote pixels left and restored it. Decoded before/after
images independently showed the window movement. Dragging used 60 movement
steps over one second; delivery was 37.99 and 30.02 fps, with interval p95 of
37.29 and 61.55 ms respectively.

A native computer-use instantaneous drag initially remained unresolved. Temporary,
bounded pointer tracing showed button-down, a single position jump, and
button-up dequeued together; the window did not move. The trace was removed.
The paced driver test proved the host's drag path, not the ordinary viewer's
reliability for fast gestures. The follow-up below adds an independent native
control and separates this result from Ascry-specific failures.

Next acceptance work: repeated ordinary viewer dragging, rapid clicks and double
clicks, held modifiers across focus loss and reconnect, and a controlled motion
workload for end-to-end latency and pacing. Registration success alone must not
stand in for a running, capturing, controllable host.

### Follow-up: native click recognition and fractional scrolling

A disposable native AppKit target now records its last 128 mouse events,
window position, draggable-square position, and native text selection. Its
observation file is replaced atomically rather than appended. The source is
`tools/macos_mouse_target.swift`; `tools/macos_mouse_trial.py` sends input through
the actual authenticated viewer driver and reads only this target's observations
over SSH.

Twenty initial remote trials varied the pause before and after a single drag
movement from zero to 100 ms. All ten content-square trials moved the expected
120 pixels; all ten one-movement native-title drags moved zero pixels. Two
movement steps moved a native window 60 pixels and eight moved it 105 pixels.
A local copy of the same target, driven directly by computer use without Ascry,
also received down/drag/up and moved zero pixels for the single-jump title drag.
Its movement deltas were also zero. This invalidates the earlier inference that
the instantaneous title-bar result established an Ascry defect; no artificial
production delays were added to compensate for it.

The target exposed a separate real defect: the old Mac injector delivered
click counts `1,0,1,0` for two quick down/up pairs. A standard native text view
selected no word. The updated injector maintains a session-owned sequence per
button, uses `NSEvent.doubleClickInterval`, allows four points of positional
tolerance, and stamps the same count on each down/up pair. A drag, distant
press, timeout, or ReleaseAll breaks the sequence. Counts are inferred from
host receipt time under protocol v5, so extreme network jitter can still affect
multi-click grouping; source-side timing/count transport is not claimed.

After one controlled host update and owner regrant of macOS privacy permissions,
the authenticated remote trial observed counts `1,1,2,2` and selected the word
`double` in the native text view. ReleaseAll followed by another click produced
`1,1`. A burst content drag moved 120.04 pixels, within normalized-coordinate
rounding. All three acceptance checks passed. The ordinary native viewer was
then independently driven through its local AppKit input path: double-clicking
selected the same word in the returned image, and an instantaneous drag visibly
moved the square by 80 remote pixels. This covers the viewer path as well as the
host injection boundary.

Three further independent sessions passed native word selection, click-sequence
reset, burst content dragging, and return dragging (12 acceptance checks).
The repeatable fixture places the square on a separate row from the text view
and restores it after each drag, preventing the target itself from becoming
occluded by another control during repeated runs.

The Mac viewer also previously rounded every small wheel delta independently,
discarding slow precise-trackpad motion. It now retains fractional remainders
per axis, sends only whole accumulated steps, and clears remainders on focus
loss or queue-overflow release. Focused tests cover accumulation, direction
changes, and non-finite input. This mathematical path is verified; a physical
trackpad slow-scroll trial remains outstanding. Simultaneously held buttons now
select their Quartz drag type and button together.

Workspace tests, strict Clippy, formatting, and the release build passed. The
updated Mac mini host remains at `~/Applications/Ascry Host.app`; the previous
working build is retained at
`~/Repos/ascry/work/mouse-reliability/Ascry Host.before-clicks.app`.

These are dated observations from real hardware, not release targets. Repeat
the documented commands after changes to capture, representation, transport,
or rendering.

## 2026-08-13: AC-powered Windows full-motion production path

`tools/motion-benchmark.html` is a deterministic browser workload whose entire
visible 1920×1080 surface changes at 60 fps. It was launched on the Windows
physical console using authenticated Ascry keyboard input. An authenticated
remote capture independently confirmed the workload and its 60.0 fps local
presentation before measurement.

Two sequential 600-frame H.264 sessions exposed a hardware rate-control error.
Although the receiver requested 2,000 and 500 kbit/s, both produced about
4.8 Mbit/s and delivered 46–47 fps; hardware encode p95 exceeded 21 ms.
`CODECAPI_AVEncCommonMeanBitRate` only governs CBR/VBR modes, but Ascry had left
the AMD transform's mode implicit. The backend now selects CBR before setting
its media type.

| Target | Delivered | Wire rate | Capture p50/p95 | Encode p50/p95 | Decode p50/p95 | Receive p50/p95 |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 2,000 kbit/s | 54.94 fps | 1.91 Mbit/s | 0.18/0.27 ms | 6.58/7.90 ms | 6.17/7.35 ms | 27.87/38.32 ms |
| 500 kbit/s | 55.03 fps | 1.68 Mbit/s | 0.18/0.30 ms | 6.51/8.37 ms | 6.09/7.06 ms | 28.29/40.15 ms |

The 2 Mbit/s path now sustains roughly 55 decoded full-motion frames/s through
capture, GPU conversion and encode, authenticated transport, portable decode,
and receiver pacing. This is a credible high-performance alpha path, though not
yet a 60 fps Moonlight-class presentation. The 500 kbit/s target still cannot
constrain this deliberately high-entropy workload to its requested rate;
adaptation must account for the encoder's achievable floor rather than treating
a requested target as guaranteed delivery.

This synthetic workload is intentionally more entropic than ordinary game
content and does not exercise rendering contention. Two complementary gates are
therefore required before claiming Moonlight-class performance: a looped,
versioned gameplay clip for repeatable visual quality, bitrate, and frame-pacing
comparisons; and a live game on the host to measure capture/encode behavior while
the same GPU is rendering the workload. Keep those results distinct so codec
behavior is not confused with GPU contention.

After the Windows handheld returned to AC power without thermal throttling, the
installed `0982bbc` host and stable installed macOS client completed a fresh
120-frame authenticated Adaptive-QOI session at the normal 30 fps cap. It
delivered 27.94 fps at 0.37 Mbit/s on the mostly static 1920×1080 desktop;
capture was 1.41/5.68 ms, encode 1.32/2.72 ms, and request-to-receive
34.23/41.79 ms p50/p95. This is the current unthrottled compatibility baseline,
not a full-motion or high-performance codec measurement.

A subsequent live-viewer check restarted that Windows Task Scheduler host under
an authenticated macOS session. The existing client process observed the TCP
reset, retained its window during the retry period, renegotiated Adaptive QOI,
and resumed at 28–29 polls/s without being relaunched. This exercises the same
window-preserving recovery path used after Wi-Fi, VPN, and host-reboot
interruptions.

The complementary cold-start case was then exercised by stopping the Windows
host before launching the macOS client. The client created its status window,
reported bounded retries after the initial three-second connection timeout,
and remained alive. Starting the scheduled host underneath that same process
caused it to authenticate, negotiate Adaptive QOI, and render at its adaptive
cadence without relaunch. This distinguishes startup recovery from the already
verified interruption of an established session.

## 2026-08-13: AC-powered Windows encoder boundary

The Windows handheld was placed on AC power with normal thermals and its Turbo
power plan active. The current release passed the native workspace tests,
strict Clippy, and release build before measurement.

An authenticated 1920×1080 Desktop Duplication session delivered 120 frames at
27.77 fps. Capture p50/p95 was 1.37/5.39 ms, encode p50/p95 was 1.31/4.81 ms,
and request-to-receive p50/p95 was 34.81/43.66 ms on a mostly static console.
This confirms that retained GPU capture is comfortably inside a 60 fps capture
budget.

The deterministic full-motion workload then separated the codec choices:

| Codec | Pipeline fps | Decoded updates/s | Encode p50/p95 | Projected 60 fps wire rate |
|---|---:|---:|---:|---:|
| Adaptive QOI | 40.22 | 40.22 | 15.08/15.95 ms | 1492.56 Mbit/s |
| Software OpenH264 | 14.29 | 7.39 | 61.94/142.22 ms | 25.04 Mbit/s |

The Windows Media Foundation capability probe found two matching activations of
`AMDh264Encoder` (CLSID `ADC9BC80-0F41-46C6-AB75-D693D793597D`), both explicitly
D3D11-aware. The duplicate activations are retained as observed runtime evidence;
selection must tolerate duplicates. This proves a hardware H.264 MFT is available
and can share the D3D11 device, while the timing data proves that CPU readback and
software H.264 cannot be the intended high-performance endpoint.

The next probe activated that AMD asynchronous MFT, associated a D3D11 device
through `IMFDXGIDeviceManager`, and supplied a four-surface low-latency queue of
NV12 `ID3D11Texture2D` samples. It encoded all 120 deterministic 1920×1080
surfaces in 241.66 ms, or 496.56 frames/s through the complete GPU-surface MFT
pipeline. A clean rebuild and rerun produced 510.71 frames/s in 234.97 ms. The
deliberately incompressible pattern produced roughly 387–398 Mbit/s and is
not a quality or rate-control benchmark. It proves surface ingestion and encoder
throughput with over eight times the 60 fps budget. Desktop Duplication still
requires GPU BGRA-to-NV12 conversion before this path can carry live sessions.

Desktop Duplication was then changed to retain a GPU-native frame on the same
D3D11 device while preserving its staged RGB compatibility output. After an
atomic interactive-host upgrade, a 30-frame authenticated macOS client session
delivered 25.58 fps with capture p50/p95 of 1.89/6.63 ms and request-to-receive
p50/p95 of 33.54/45.79 ms. This verifies the native-frame ownership refactor did
not regress the existing session before GPU color conversion is enabled.

With the handheld still on AC power and free of thermal throttling, the
interactive installed host then passed 120 live 1920×1080 Desktop Duplication
textures through the D3D11 video processor from BGRA to NV12 in 55.53 ms, or
2160.86 conversions/s. Three acquisitions contained fresh desktop content; the
remaining requests intentionally exercised the retained latest surface. The
conversion output is a default-usage NV12 texture carrying both render-target
and video-encoder bind flags, so the measured path requires neither CPU mapping
nor a second graphics device. This removed color conversion as a plausible
60 fps bottleneck and cleared the way for the following live integration.

The production Windows H.264 backend now retains this same-device conversion
path and an asynchronous AMD Media Foundation transform across every frame in a
session. It uses a rotating eight-surface NV12 pool, bounds the GOP to two
seconds, and primes each fresh connection until the bitstream contains SPS,
PPS, and an IDR. AMD's valid Main-profile output exposed an interoperability
limit in the bundled OpenH264 decoder: FFmpeg decoded the captured seven-frame
Annex-B stream without errors while OpenH264 rejected frame six. Selecting
Baseline profile resolved that mismatch without leaving hardware encode.

Three consecutive fresh authenticated macOS-to-Windows sessions then decoded
all 30 frames. Median hardware encode was 5.55–5.85 ms and p95 was
7.57–11.13 ms. A longer 120-frame run delivered 24.22 responses/s under the
current 30 fps receiver-paced transport, with 0.02/0.17 ms capture p50/p95,
5.64/8.38 ms encode, 25.10/50.20 ms request-to-receive, and 16.15 Mbit/s. The
encoder is comfortably inside a 1080p60 compute budget, while transport cadence
and the then-fixed high bitrate identified the next performance/adaptation work,
addressed by the later concurrency and protocol-v4 measurements below.
The installed host was restored to Adaptive QOI after the bounded experiment;
a 30-frame confirmation delivered 26.66 fps and 1.19 Mbit/s on the mostly
static console.

For independent decoder diagnosis, set `ASCRY_MEDIA_DUMP` to a new local path
when running `stream-benchmark`. The client appends the decrypted encoded access
units it receives, allowing tools such as FFmpeg to validate the elementary
stream. The dump contains screen content and must be protected or deleted like
a recording; the variable is intentionally opt-in and is ignored by viewers.

Raising the same installed host to 60 fps initially delivered only 26.69 fps:
capture remained 0.02/0.18 ms and hardware encode 5.88/7.73 ms p50/p95, proving
that the codec was no longer the ceiling. Instrumentation separated portable
decode at 8.23/11.62 ms from a 15.27/49.87 ms socket wait. A bounded two-request
H.264 window then overlapped client decode with production and reached 45.50 fps
when replenished immediately. The interactive latency policy replenishes after
decode and input handling; the equivalent benchmark delivered 35.15 fps rather
than queueing another video request ahead of control. The first real viewer run
then revealed that raw request age includes the intentional two-frame window:
cadence collapsed from 60 to 2 fps. Normalizing that signal to per-frame service
latency and ignoring the initial window fill fixed the policy interaction. The
actual macOS window, decoder, presentation, and input loop subsequently held its
60 fps target and presented sustained 44–50 fps intervals at 1080p.

Adaptive QOI retains a one-request window and, after the host was restored to
its normal 30 fps mode, delivered 28.47 fps at 0.32 Mbit/s in a 120-frame run
and 28.36 fps at 0.63 Mbit/s in a 60-frame confirmation on the mostly static
console. This establishes the next high-end boundary precisely: concurrent
media/control flow is needed to approach 60 fps without buying throughput with
queued input latency.

### Concurrent authenticated control and media

The host now receives and validates session messages independently from its
bounded video worker. On the AC-powered Windows host, an authenticated probe
queued both allowed H.264 requests and then sent a pointer event. The host
selected its GPU backend at Unix millisecond `1786660154761` and observed the
physical-console pointer at `(960,540)` at `1786660154783` while reporting
`video_requests_in_flight=2`. The complete two-response probe took 394.95 ms
because a fresh hardware encoder session must prime SPS/PPS/IDR output; input
was no longer serialized behind that work.

A following 240-frame H.264 run delivered 42.35 fps. Capture measured
0.02/0.09 ms, hardware encode 5.68/6.91 ms, socket wait 12.49/37.57 ms, and
portable decode 7.08/8.54 ms p50/p95 at 28.23 Mbit/s. This is higher than the
35.15 fps latency-conscious serialized-host benchmark while preserving its
two-request ceiling. After restoring the normal 30 fps Adaptive QOI
configuration, a 120-frame confirmation delivered 26.36 fps with
34.49/49.57 ms request-to-receive and 0.31 Mbit/s on the mostly static console.

### Receiver-controlled H.264 bitrate

Protocol v4 adds a validated bitrate target to the existing receiver-paced
frame request. The host clamps requests to 20 Mbit/s; the adaptive controller
uses multiplicative decrease and additive recovery between 0.5 and 20 Mbit/s
alongside its cadence policy. The AMD Media Foundation transform accepted
`CODECAPI_AVEncCommonMeanBitRate` changes after streaming had started, so the
Windows path does not rebuild GPU capture, conversion, or encoder ownership.

Authenticated 1920×1080 sessions against the same AC-powered Windows console
demonstrated that the control affects actual encrypted wire output:

| Requested target | Frames | Delivered | Wire rate | Encode p50/p95 | Decode p50/p95 |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 20,000 kbit/s | 60 | 33.66 fps | 22.44 Mbit/s | 5.67/6.80 ms | 7.43/10.09 ms |
| 2,000 kbit/s | 60 | 42.15 fps | 2.81 Mbit/s | 5.54/6.28 ms | 6.71/8.79 ms |
| 500 kbit/s | 120 | 48.21 fps | 0.81 Mbit/s | 5.57/7.95 ms | 6.05/8.51 ms |

The short sessions include random-access priming, so wire rates exceed the
steady-state target and are not visual-quality scores. They establish an
order-of-magnitude controllable range without sacrificing the hardware path.
Real impaired-link viewing remains the acceptance test for tuning the current
latency thresholds and 500 kbit/s floor.

A single 120-frame diagnostic then requested 20,000 kbit/s for frames 0–59 and
500 kbit/s for frames 60–119. It completed without reconnecting or resetting
the decoder at 45.00 fps; encoded payload fell from 666.72 to 16.71 kbit/frame
between halves. Encode remained 5.59/6.85 ms and decode 6.09/7.63 ms p50/p95.
This proves the running AMD transform accepts a consequential mid-stream rate
change while preserving the negotiated H.264 stream.

### Reproducible constrained-link adaptation

`throttle-once` is a loopback-only, one-connection TCP proxy that treats the
encrypted session as opaque bytes and schedules downstream writes to a chosen
rate. `stream-adaptation-benchmark` uses the same decoder and delivery
controller as the windowed viewer. Together they make link-policy experiments
reproducible without root access or a second security boundary.

The first 2 Mbit/s run exposed two policy errors: fixed 75/120 ms tolerance
floors classified a smooth saturated link as responsive, and both cadence and
bitrate reacted repeatedly to the two frames already queued at the previous
target. Target-relative thresholds, bitrate-first non-severe reduction, and a
one-window hold-down after each change corrected those causes.

The corrected 300-frame Windows hardware run stepped from 20,000 through
10,000, 5,000, 2,500, 1,250 to 625 kbit/s while retaining a 60 fps target. It
delivered 37.61 fps at 1.57 Mbit/s, with request-to-receive p50/p95 of
28.78/87.13 ms, encode 5.55/6.56 ms, and decode 5.96/9.94 ms. It neither fell to
the 500 kbit/s floor nor entered the earlier sawtooth.

A 900-frame run began at 2 Mbit/s and raised the proxy ceiling to 20 Mbit/s
after eight seconds without reconnecting. The controller reached 500 kbit/s
and one severe sample reduced cadence to 30 fps; after capacity returned it
recovered bitrate to 1,500 kbit/s while holding cadence. Overall delivery was
28.74 fps with 58.04/74.26 ms request latency. A brief 500↔1,000 kbit/s
transition remains useful tuning evidence, but recovery is bounded and does not
restore load blindly.

## 2026-08-13: deterministic full-motion compatibility-codec baseline

`benchmark-media` generates a deterministic frame whose entire 24-bit RGB
surface changes each iteration, then runs the same adaptive QOI encoder and QOI
decoder used by a session. It makes the worst-case motion cost reproducible
without relying on what happened to be visible on a physical console:

```sh
target/release/ascry benchmark-media 1920 1080 60
```

On the Apple M1 development machine, the optimized build measured 41.19
frames/s overall, 17.06 ms median and 17.63 ms p95 encode time, 4.01 ms median
and 4.63 ms p95 decode time, and a projected 1492.56 Mbit/s at 1080p60. Decode
fits a 16.67 ms frame budget; encode does not, and the wire rate is unsuitable
even on a fast local network.

This deliberately high-change workload is not a perceptual video-quality
comparison. It establishes a hard architectural boundary: changed-region QOI
remains valuable for static and ordinary desktop use, but cannot be the
high-motion path. A negotiated, lossy inter-frame codec with platform hardware
capture/encode/decode is required for the Moonlight-class outcome. Future fast
paths must rerun this command (or a codec-specific equivalent) and report p95
encode/decode time and projected 60 fps bandwidth rather than only visual
smoothness.

The identical optimized benchmark was then run on both real remote hosts:

| Host | Overall | Encode p50 / p95 | Decode p50 / p95 | Projected 1080p60 wire rate |
| --- | ---: | ---: | ---: | ---: |
| Windows handheld, AMD Radeon | 31.92 fps | 17.73 / 20.66 ms | 6.82 / 7.21 ms | 1492.56 Mbit/s |
| Debian host, ASPEED framebuffer | 15.84 fps | 34.65 / 35.95 ms | 11.05 / 14.82 ms | 1492.56 Mbit/s |

All three machines independently show the same conclusion: the QOI decode
fallback is viable, while full-motion encode and bandwidth require a video
fast path. The Windows AMD host is the first practical hardware capture/encode
target; the ASPEED Linux host has no render node or VA-API encoder and must
retain a CPU compatibility path.

### Negotiated-media deployment follow-up

Protocol v3 added an authenticated receiver offer and host selection for
adaptive QOI, H.264, HEVC, and AV1 families plus resolution and cadence limits.
Only QOI is advertised by current implementations. Native workspace tests,
strict Clippy, release builds, and atomic host upgrades passed on Linux and
Windows. Safe authenticated key probes from macOS then produced
`media_mode=AdaptiveQoi maximum_fps=30`; both physical-console hosts logged the
same selection and a graceful disconnect. This proves the negotiation boundary
on both deployed host platforms before a hardware codec occupies it.

### Reusable capture and Windows Desktop Duplication follow-up

The host now opens one long-lived capture source per authenticated session.
`stream-benchmark` requests and decodes a fixed frame count without a visible
viewer, reporting host capture/encode and request-to-receive percentiles through
the real encrypted path. On the static Debian console, retaining the X11
connection measured 52.81 capture-only fps versus the earlier 52.22 fps, showing
that X11 connection setup was not a material bottleneck.

On Windows, a 120-frame authenticated benchmark compared the retained GDI
fallback with DXGI Desktop Duplication at 1280×720. The handheld was running on
battery and thermally throttled during these measurements. They isolate relative
software-path behavior on that machine, but do not characterize its AMD GPU's
performance ceiling and must not be used as an AC-powered Moonlight comparison:

| Backend | Delivered | Capture p50 / p95 | Encode p50 / p95 | Receive p50 / p95 |
| --- | ---: | ---: | ---: | ---: |
| Retained GDI | 25.06 fps | 17.79 / 34.03 ms | 0.65 / 3.30 ms | 35.55 / 56.15 ms |
| DXGI, 16 ms acquisition wait | 23.03 fps | 18.06 / 33.00 ms | 1.43 / 5.59 ms | 37.26 / 56.97 ms |
| DXGI, nonblocking after first frame | 27.24 fps | 1.60 / 7.87 ms | 1.44 / 6.07 ms | 34.16 / 43.77 ms |

The first DXGI result falsified the assumption that selecting Desktop
Duplication alone would lower capture latency. The follow-up isolated frame
acquisition waiting as the dominant tail. Nonblocking polling resolved it and
left GPU-to-CPU staging, BGRA conversion, and owned RGB cloning visible as the
remaining compatibility costs. Direct D3D11-texture input to the hardware video
encoder is therefore required; optimizing the readback path cannot establish
the intended performance ceiling.

## 2026-08-13: software H.264 reference path

The negotiated H.264 family now has an end-to-end-capable software reference
implementation based on the BSD-2-Clause `openh264` crate, built from source.
It converts owned RGB to I420, produces Annex-B inter-frame access units, and
decodes them back to RGB. Encoder-skipped frames are represented as unchanged
updates, preserving receiver-paced request/response semantics while allowing
rate control to shed work.

The deterministic 1920×1080, 120-frame motion workload at a 20 Mbit/s target
measured 46.08 protocol responses/s on the Apple M1 development machine, but
only 23.81 decoded motion updates/s because rate control skipped 58 of 120
frames. Encode was 21.43 ms median / 23.05 ms p95, decode was 8.08 / 9.98 ms,
and projected 60-request/s wire rate was 25.04 Mbit/s. The same QOI workload
projected 1492.56 Mbit/s. Benchmarks report response and decoded-update rates
separately so codec skips cannot be mistaken for presented motion performance.

This is the first evidence that Ascry's negotiated stream can approach a
practical game-streaming bitrate, and it independently validates H.264 framing,
keyframe state, lossy color conversion, decoding, and skipped-frame behavior.
Software encode still misses the 16.67 ms 60 fps budget, so this result does not
satisfy the Moonlight-class performance invariant. The reference path is an
explicit host opt-in; weak hosts retain adaptive QOI by default, and native
hardware encoders should implement the same H.264 media family.

The software path was then deployed to the real Debian host and selected in an
authenticated macOS-client session. At its 1024×768 console, 120 frames
delivered at 17.46 fps with capture at 18.18 / 18.94 ms p50/p95, encode at
23.00 / 23.91 ms, request-to-receive at 50.51 / 63.70 ms, and 0.02 Mbit/s on
the mostly static screen. The same host restored to adaptive QOI delivered
27.36 fps in a 30-frame confirmation run. H.264 therefore works across the real
wire and dramatically suppresses redundant bandwidth, but is the wrong routine
default on this CPU-only host. Its installed configuration was restored to
`media = adaptive-qoi` after the bounded experiment.

## 2026-08-13: Live session recovery

An existing macOS managed-SSH profile connected to the installed Debian host
and rendered at roughly 29 polls/s. Restarting `ascry-host.service` terminated
the authenticated stream. The client detected EOF, began its bounded retry
window, performed a fresh Noise handshake and host-key verification, then
resumed rendering at roughly 29 polls/s. The host log independently records the
same named `macbook` authorization before and after restart. The pre-existing
profile had no `reconnect_seconds` field, also verifying the 60-second backward-
compatible default. Forced client termination subsequently removed both the
viewer and its managed SSH process.

## 2026-08-13: Linux X11 host to macOS viewer

### Environment

- Host: Debian 13 (`x86_64`), Xorg 21.1.16, 1024×768 at 60 Hz
- Host graphics: ASPEED `1a03:2000`, framebuffer only, no render node
- Client: macOS development machine
- Path: TCP over an SSH tunnel on the local network
- Build: optimized Rust 1.97.1 host and stable Rust client
- Stream: 30 fps ceiling, RGB24 capture, QOI keyframes, unchanged-frame
  suppression, receiver-driven backpressure. The initial measurements used an
  SSH tunnel before application-layer encryption was added.

### Reproduction

```sh
# Host
DISPLAY=:0 target/release/ascry serve 127.0.0.1:4949 30

# Client, with an SSH tunnel already forwarding port 4949
target/release/ascry view 127.0.0.1:4949
```

Capture-only baseline:

```text
frames: 120
elapsed_ms: 2297.80
frames_per_second: 52.22
raw_megabits_per_second: 985.69
```

### Observations

| Scenario | Poll rate | Update rate | Bandwidth | Request to render |
| --- | ---: | ---: | ---: | ---: |
| Repeated whole-frame QOI before suppression | 13–30 fps | Same as poll | 24–55 Mbit/s | Typically 35–112 ms, with larger stalls |
| Static desktop with suppression | 25–30 fps | 0 fps | ~0.01 Mbit/s | Typically 28–44 ms |
| Two-second X11 message appearing/disappearing | 14–23 fps | 1–3 fps | 1.8–5.4 Mbit/s | Typically 52–128 ms |
| Changed-region QOI, X11 message and pointer activity | 27–30 fps | 5–13 fps while changing | 0.10–0.28 Mbit/s | Typically 32–37 ms |

Representative process samples during the suppressed stream:

| Endpoint | CPU | RSS |
| --- | ---: | ---: |
| Linux host | 43.9% | 10.5 MiB |
| macOS viewer | 3.4% | 87.5 MiB |

Linux CPU percentage is approximately a fraction of one logical core, not of
the 32-core machine as a whole.

### Decision-relevant learning

- Basic X11 `GetImage` full-frame capture is fast enough to remain the initial
  compatibility fallback on this weak graphics device.
- Receiver-driven requests prevent stale-frame accumulation and naturally
  lower delivered frame rate when the viewer or link cannot keep up.
- Suppressing identical frames makes a static desktop inexpensive on the wire,
  but capture still consumes significant host CPU because every poll reads and
  compares the whole screen.
- Whole-frame QOI is not a constrained-link solution while the screen changes.
  The next representation experiment should preserve receiver backpressure and
  compare changed-region delivery against a lossy inter-frame video codec.

### Encrypted-session follow-up

After adding pinned mutual X25519 identities and Noise XX transport encryption,
the static stream remained at approximately 28–30 polls/s, 0.01 Mbit/s, and
28–40 ms request-to-render. No material regression was visible at this scale.

### Changed-region follow-up

The host now finds the bounding rectangle containing changed pixels and QOI
encodes both that region and the complete frame. It sends the smaller result,
so high-change content still falls back to a complete independently decodable
frame. A zero-length payload remains the unchanged marker.

In a real encrypted session, a three-second centered X11 message plus pointer
activity produced 0.10–0.28 Mbit/s changing intervals after the initial
keyframe. Polling remained about 27–30 fps and request-to-render latency was
typically 32–37 ms. This is a substantial improvement over whole-frame QOI for
small desktop changes, but it is not a substitute for inter-frame hardware
video encoding during games or full-screen motion.

## 2026-08-13: macOS host to Linux X11 viewer

The reverse cross-platform path was exercised from the 2560×1440 macOS
physical console to the real Debian X11 session through an SSH reverse tunnel.
The authenticated viewer rendered live updates and the macOS host accepted the
shared input channel.

The Core Graphics compatibility capture path delivered approximately 4.8–5.3
fps at 187–201 ms request-to-render during ordinary desktop activity. Changed
regions were commonly 0.17–0.51 Mbit/s after a 26.6 Mbit/s initial-keyframe
interval. This establishes compatibility evidence, not acceptable high-end
performance; ScreenCaptureKit, native dirty-region metadata, and hardware video
remain the intended macOS fast path.

### Receiver-controlled cadence follow-up

A transport-independent receiver policy now sends its current cadence ceiling
in each receiver-paced frame request. The host applies the lower of that value
and its configured maximum. Sustained slow changed frames halve the ceiling;
one transient does not. Responsive samples recover one frame per second of
ceiling after roughly three seconds at the current target, bounded to 2–60 fps.

On the real macOS-host/Linux-viewer path, the controller observed approximately
190–212 ms request-to-render and automatically transitioned from 60 to 30, 15,
then 7 requested fps. Delivery stabilized around 4.7–5.2 fps—the compatibility
capture path's actual capacity—at mostly 0.16–0.47 Mbit/s after the initial
26.01 Mbit/s keyframe interval. Sustained responsive samples then cautiously
raised the ceiling to 8 without oscillating back to the maximum. This controls
work and bandwidth under constrained delivery; codec quality/bitrate adaptation
remains future inter-frame video work.

## 2026-08-13: Windows host to macOS viewer

The Windows x64 application was built natively with the MSVC toolchain on the
test machine. Its complete workspace tests, strict Clippy run, and optimized
build passed. The host was then installed as a least-privilege interactive
logon task and connected directly from the authenticated macOS viewer.

The streamed image visibly matched the Windows physical console at 1920×1080.
During a mostly static console session, polling was typically 25–28 fps,
bandwidth approximately 0.01 Mbit/s, capture 9–30 ms, encode about 0.6 ms, and
request-to-render 26–56 ms. The first changing interval was 17.7 fps at
1.32 Mbit/s and 32.6 ms request-to-render. These measurements establish the
GDI compatibility path and authenticated Windows interoperability; they do
not characterize full-screen motion or the future GPU capture/video path.

Launching capture from OpenSSH correctly failed with access denied because
that process was outside the interactive desktop. The installed Task Scheduler
host ran in session 2 as the logged-in owner and captured successfully, which
validates the intended Windows session boundary.

An authenticated headless input probe then requested normalized center and
three-quarter pointer positions. The interactive host queried Windows after
`SendInput` and recorded physical-console positions `(640,360)` and `(959,539)`
on its 1280×720 desktop. This independently proves live Windows host-side
pointer injection through the same authenticated session boundary. A separate
authenticated probe injected USB HID usage 225 (Left Shift); the host's
interactive process observed `pressed=true` after `SendInput` and
`pressed=false` after `ReleaseAll`. This proves the Windows keyboard path and
its stuck-modifier safety behavior without typing into the owner's active
application. Buttons, scrolling, character entry across layouts, and
elevated-window behavior remain broader acceptance work.

Later testing found this handheld's idle display returning an initial uniform
black Desktop Duplication surface even though the interactive host remained
healthy. A session-scoped Windows display execution request restored the real
1920×1080 console without changing its power plan; DWM redrew after the first
stale frame, so the authenticated capture diagnostic now observes up to 60
receiver-paced frames and applies incremental updates. The resulting image
showed the desktop and Start menu.

The same session boundary then launched Notepad using authenticated HID events,
created a new untitled tab with `Ctrl+N`, and entered the 24-character phrase
`ascry remote input works`. A separate authenticated remote capture visibly
confirmed the exact text and caret on the physical console. The pre-existing
Notepad files were left unchanged; the diagnostic text remained unsaved. This
advances keyboard evidence from modifier-state observation to ordinary
application control, including a real two-key shortcut and text entry.

The first forced-termination probe showed that `RestartOnFailure` alone did
not relaunch a killed task, and a repeating logon trigger registered mid-session
did not begin until a future logon. Adding a matching registration-trigger
repetition resolved the gap: PID 22508 was force-terminated at 13:12:30 and
Task Scheduler launched replacement PID 10216 in interactive session 2 at
13:13:01, without user action.

### Windows viewer to Linux host

The native Windows viewer subsequently authenticated as the explicitly
authorized `windows-handheld` identity to the Linux X11 host through an
automatically managed SSH loopback tunnel. The viewer and tunnel both ran in
the Windows owner's interactive session while the Linux systemd user host
reported the named authorization and retained the active encrypted stream.
With the viewer focused, a touch drag moved the independently observed Linux
physical-console pointer from `(765,273)` to `(763,248)`. This proves Windows
client session interoperability for both viewing and remote pointer input.


## 2026-09-05: Linux desktop recovery and viewer input scheduling

The resident Linux host was reachable and authenticated the saved Mac identity,
but capture failed with X11 authorization errors. The host service runs as
`ascry`; that account had no graphical console session. Logging into its physical
X11 desktop restored authenticated 1024×768 capture without changing identities
or disabling X11 access control. This does not establish pre-login access.

An installed-client baseline over the direct LAN path delivered 180 polls at
29.24 fps on a mostly static desktop. Capture p50/p95 was 18.64/26.98 ms;
request-to-receive p50/p95 was 33.38/44.80 ms. These measure video delivery,
not input-to-photon latency or window-drag performance.

Source inspection exposed a client-side scheduling dependency: the viewer
received and decoded a full video message before pumping desktop events and
forwarding input. The revised viewer receives ordered encrypted messages on a
separate reader with bounded delivery, while its main thread checks events during
four-millisecond video-wait intervals. It preserves incremental-frame ordering,
releases held input on focus loss, and shuts down the reader when the viewer
closes. The window library's internal update limiter is disabled so it does not
add a sleep to each input-only event pump. The viewer log now reports the maximum
input-poll gap within each reporting interval; this is scheduling telemetry,
not measured end-to-end input latency.

The revised Mac viewer displayed the live Linux desktop through the existing
SSH loopback path. Initial steady-state reporting intervals showed maximum
input-poll gaps of roughly 8–12 ms while video requests still took roughly
31–57 ms. Direct-LAN baseline and SSH candidate measurements are not a controlled
throughput comparison. Authenticated regression tests separately verify that
control progresses while a peer withholds video and that closing the receiver
interrupts a silent socket read.

Native computer-use input remained unreliable in the initial tool version;
after the Codex update, this session exposed browser control only. The new
explicit stdin viewer driver removes that dependency for application-level
integration testing; see [viewer automation](viewer-automation.md) for its
coverage and limits.

A five-cycle trial used the real Mac viewer, 1024×768 Linux console, Adaptive QOI,
and the existing SSH tunnel, with builds finished before the trial. Each
one-second forward drag delivered 60 ordered movement commands; the return drag
restored the window. All five image sets and an independent final X11 query
confirmed movement and restoration. The first forward drag delivered 23.86
frames/s. Later forward drags delivered 14.10–14.65 frames/s after the current
cadence controller reduced its target to 15 fps. Their frame-interval p95 ranged
from 86.19 to 109.31 ms, with a maximum observed interval of 119.73 ms. Host
capture p95 ranged from 25.26 to 46.60 ms across cycles; encode p95 ranged from
8.03 to 11.04 ms. NoMachine remained connected to the console, so this is the
current shared-console workload rather than an isolated capture benchmark.

The test now makes the drag-performance gap reproducible. These are decoded
frame-delivery measurements; they do not measure hardware input-to-photon
latency. Capture-time variability and the cadence drop remain the next
performance questions to isolate. Native event pickup is not exercised by the
stdin driver.

### X11 conversion optimization and locked-console trial guard

The standard 32-bit XRGB capture layout now uses a direct byte shuffle rather
than three dynamic mask/scaling operations per pixel. Other layouts retain the
generic conversion. Linux tests check both byte orders, unused-byte handling,
RGB565 fallback, and incomplete-pixel rejection.

Alternating installed-baseline/candidate raw capture runs of 240 frames at
1024×768 measured 58.71/118.36 and 58.87/123.81 captures/s respectively: average
capture cost fell from approximately 17.0 ms to 8.1–8.4 ms. The console had
locked and these images were black. This demonstrates capture-path cost only;
it does not establish window-drag throughput or improvement under desktop
motion. The cadence policy is unchanged.

The locked desktop initially produced a misleading 29 fps drag result, despite
zero visual movement. `drag_trial.py` now requires at least 500 changed pixels
in both directions and exits 2 without performance statistics if this guard
fails. The live black-desktop run failed correctly; all five previously verified
drag image sets passed with approximately 298,000 changed pixels per direction.
Image inspection or independent window geometry remains necessary to establish
that the intended window moved. Locked-console access remains unresolved:
the per-user host captures its inactive X11 desktop, not the login greeter.

## 2026-09-24: Mac mini capture and sleeping display

An authenticated LAN benchmark from an Apple Silicon Mac client to the installed
M1 Mac mini host requested 30 fps at 2560×1440 using Adaptive QOI. With the
mini's display asleep, 240 frames arrived at 18.71 fps. Capture p50/p95 was
31.55/32.79 ms and encode p50/p95 was 8.44/8.59 ms. An authenticated capture
contained 3,686,368 black pixels out of 3,686,400, so this is not a usable
desktop-performance result. The console was locked and `system_profiler`
reported `Display Asleep: Yes`.

Temporarily declaring user activity woke the display without unlocking the
console. The next authenticated capture had 249,688 distinct colors and only
2,329 black pixels. With the display awake, a 240-frame run delivered 17.45
fps; capture p50/p95 was 31.30/34.97 ms, encode was 8.46/8.63 ms, and
request-to-receive was 52.49/72.73 ms. A later 120-frame run varied to 10.34
fps with frame-interval p50/p95/max of 63.14/146.35/274.73 ms. It had 40
changed frames and 3.45 changed frames/s. These runs used a locked console,
not a controlled motion workload, and do not establish interactive latency.
With a single live `caffeinate -u -d` assertion held throughout a separate
240-frame run, delivery was 15.89 fps with 60 changed frames (3.97 changed
frames/s). Frame-interval p50/p95/max was 55.37/75.90/138.93 ms; capture
p50/p95 was 33.87/36.07 ms and encode p50/p95 was 8.55/28.97 ms. This removes
display sleep during the run as one confound but still reflects only the locked
Mac desktop and its animation.

An authenticated pointer probe did not wake the sleeping display. The probe
also exposed that it queued two requests for Adaptive QOI, whose negotiated
window permits one; it now uses the negotiated request depth and completed
successfully with one request. Apple's remote-user IOKit activity assertion
woke the display in a separate process, and the same code in a temporary
Ascry host woke it immediately after authentication. That temporary host could
not capture because its distinct executable lacks Accessibility permission;
the permission-bearing installed host has not yet been replaced.

A 12-second sample of the installed host during a stream found the capture
thread spending substantial time in `CGContextDrawImage` and Core Graphics'
vImage color conversion. Sampling perturbed that run's throughput, so its fps
is excluded from the baseline. The current macOS capture backend uses
`CGDisplayCreateImage`, which the macOS 27 SDK marks obsolete in favor of
ScreenCaptureKit. Native capture modernization and controlled motion trials
remain necessary to establish a game-capable path.

With the owner's approval, an arm64 release candidate containing the display
wake change was copied into the installed `Ascry Host.app` on the Mac mini. The
bundle passed `codesign --verify --deep --strict`, but the host exited at its
permission gate with `Ascry Host needs Screen Recording and Remote Control
permission`. Re-signing the updated ad-hoc bundle did not retain the old
binary's macOS privacy grants. The original app bundle was restored from a
verified backup, then its listener and an authenticated 10-frame stream were
verified. Installed-host wake behavior remains unverified until the owner can
regrant both permissions to the updated app on the Mac mini.

The owner removed and re-added the updated `Ascry Host.app` in macOS Screen &
System Audio Recording and Accessibility. The system privacy database then
showed both grants attached to the candidate's code hash, and the installed
host started and listened on port 4949. After `pmset displaysleepnow`,
`system_profiler` confirmed `Display Asleep: Yes`; an authenticated connection
then returned a visually inspected, legible 2560×1440 desktop image with only
444 black pixels and 211,484 distinct colors. An authenticated pointer/video
probe also completed, and the host remained listening after disconnect. This
verifies display wake, capture, and pointer control for the updated installed
Mac mini host. The broader frame-pacing and performance goals remain open.

With the updated host installed and the desktop awake, a fresh 240-frame LAN
benchmark delivered 15.06 fps at 2560×1440. Frame interval p50/p95/max was
62.97/76.13/158.68 ms; capture p50/p95 was 41.89/47.96 ms and encode p50/p95
was 8.27/20.25 ms. Only 15 frames changed, so this is a mostly static desktop
measurement, not a controlled interactive-motion result.

A local 3024×1964 Core Graphics experiment on one captured image compared
copying its BGRA provider bytes directly with the current color-managed
`CGContextDrawImage` path. Direct conversion took about 4–6 ms versus roughly
32–61 ms for the draw, but it did not reproduce the current pixels: mean
absolute channel difference was about 0.6–0.7, with some channels differing
by more than 100. The image was 8-bit, 32-bit little-endian premultiplied-first
with padded rows. Bypassing the draw without preserving color conversion would
trade away visual fidelity; this experiment was not deployed. The installed
host still uses Core Graphics. The local SDK exposes ScreenCaptureKit display
streaming from macOS 12.3, so a future stream backend needs a fallback for the
app's declared macOS 12.0 minimum.

A retained ScreenCaptureKit display backend now requests full physical pixel
resolution, BGRA output, and sRGB conversion, then copies the latest frame to
Ascry's RGB24 format. It is selected on macOS 12.3+ when available; the prior
Core Graphics backend remains the fallback and can be selected explicitly with
`ASCRY_MACOS_CAPTURE=core-graphics`. On a local 3024×1964 Retina Mac, a native
prototype received 173 full-resolution callbacks in three seconds. The
integrated backend returned 120 frame reads in about 0.45 seconds versus 30
Core Graphics captures in about 1.78 seconds. ScreenCaptureKit can return the
same retained frame more than once, so these read rates are not delivered or
unique display fps. A captured image was visually legible; two captures taken
sequentially through ScreenCaptureKit and Core Graphics differed by 0.814 per
channel on average, with 0.053% of channels differing by more than 10, which
includes desktop changes between captures. The linked framework is weak in the
release Mach-O, preserving startup on macOS 12.0–12.2. End-to-end pacing and
visual fidelity still need verification on the installed Mac mini host after
its updated binary is granted macOS privacy access.
The release build passed the full macOS workspace tests and strict Clippy,
compiled for both Apple Silicon and Intel, and produced a signed universal
archive that passed bundle and ZIP verification. A permission-bearing local
Mac completed ten consecutive ScreenCaptureKit open/capture/close cycles.

An authenticated loopback stream on that same 3024×1964 Mac compared the two
backends in separate host processes against the same client and 30 fps limit.
All 240 frames changed in each run while the desktop contained animation.
ScreenCaptureKit delivered 27.29 fps with 36.37/37.79 ms frame-interval
p50/p95 and 1.22/2.23 ms capture p50/p95. Core Graphics delivered 12.59 fps
with 78.80/85.42 ms frame-interval p50/p95 and 59.45/65.39 ms capture
p50/p95. This measures encrypted delivery and encoding, not just repeated
reads of a retained image. It is still not a deterministic motion or input
latency workload.

In a second 120-frame run, ScreenCaptureKit delivered 26.67 fps and Core
Graphics 12.76 fps. The host consumed 0.548 versus 0.644 CPU cores on average
during those runs. Sampled peak resident memory was 206.5 versus 899.2 MiB,
respectively; the separate host processes and differing prior session history
make that memory comparison preliminary. Ten further authenticated 20-frame
ScreenCaptureKit sessions all completed at about 24–26 fps, and host resident
memory stabilized near 199 MiB after the first few reconnects. The temporary
loopback identities and host were removed after testing.

The current macOS H.264 route uses software OpenH264. On the local 3024×1964
Mac, a 30-frame deterministic full-motion codec benchmark reached 22.98
benchmark fps, skipped 16 decoded updates, and had 50.55 ms encode and 20.00
ms decode p95. A separate VideoToolbox probe explicitly required hardware
H.264 and succeeded on both the local Mac and the M1 Mac mini at 3024×1964.
With a static synthetic BGRA frame paced at 60 Hz, the Mac mini submitted and
received 60 encoded frames in 1.002 seconds; callback latency was 17.47 ms
p50 and 41.60 ms p95. Flushing each frame before the next submission delivered
55.31 fps with 17.46/18.28 ms latency p50/p95. These synthetic results prove
hardware availability and motivate a native capture-to-VideoToolbox path, but
do not establish its throughput or visual quality under real full-motion
content. `probe-hardware-codecs` now reports tested H.264 hardware resolutions
on macOS so the capability can be checked on each host without a temporary
program.

An initial authenticated local 3024×1964 H.264 loopback session used a
ScreenCaptureKit pixel buffer directly in the VideoToolbox hardware encoder.
The existing viewer decoded all 120 delivered updates; the host selected
`macos-screencapturekit-videotoolbox-h264`. It delivered 46.08 fps with
18.37/20.29 ms frame-interval p50/p95 and 18.33/20.14 ms encode p50/p95.
This was an animated desktop under a 60 fps cap, not a deterministic full
motion or LAN test. The installed Mac mini host has not been changed to this
candidate. Strict Clippy and the workspace unit tests passed with this path.
Ten further authenticated 20-frame H.264 loopback sessions completed. After
the first session, measured delivery stayed between 38.17 and 39.90 fps;
host resident memory rose from about 35.7 to 36.7 MiB across all ten. The
hardware encoder now recreates its session when captured dimensions change,
though a live display-resolution change has not yet been exercised.

A repeat LAN benchmark against the still-installed Mac mini Core Graphics
host delivered 14.61 fps at 2560×1440. Capture p50/p95 was 41.99/46.77 ms;
frame interval p50/p95 was 65.19/78.71 ms. The staged native candidate's
SHA-256 matched the local arm64 build, and its hardware H.264 capability probe
passed at 1080p, 1440p, 3024×1964, and 4K. An isolated port-4950 candidate
session authenticated but macOS denied Accessibility; direct capture was also
denied Screen Recording. The installed port-4949 host remained running. The
candidate therefore still needs installation into the trusted app bundle and
the owner's macOS privacy regrant before an on-host performance comparison.

The owner regranted Screen Recording and Accessibility after the native
candidate replaced the Mac mini's installed host bundle. With the same
2560×1440 desktop and authenticated LAN client, Adaptive QOI over
ScreenCaptureKit delivered 26.75 fps at the configured 30 fps limit; capture
p50/p95 fell to 1.27/1.57 ms and frame interval p50/p95 to 34.89/41.55 ms.
The earlier Core Graphics run delivered 14.61 fps with 41.99/46.77 ms capture
p50/p95. These were separate mostly static desktop runs.

Changing only the host configuration to H.264 and 60 fps selected
`macos-screencapturekit-videotoolbox-h264`. An authenticated 240-frame LAN run
delivered and decoded 43.37 fps, with frame interval p50/p95 20.41/33.60 ms,
encode p50/p95 12.29/19.57 ms, request-to-receive p50/p95 32.95/47.14 ms,
and 5.24 Mbit/s. An authenticated pointer/video probe completed. After
`pmset displaysleepnow`, `system_profiler` reported `Display Asleep: Yes`;
a new H.264 session returned 60 decoded frames and the display was awake.
Ten subsequent 20-frame authenticated reconnects all completed, with sampled
host resident memory staying around 39–40 MiB.

A temporary 1280×720 AppKit window moved high-contrast stripes at about 60
timer ticks per second over the live desktop and closed itself after 30
seconds. During that motion, a 300-frame authenticated H.264 LAN run delivered
and decoded 42.22 fps; frame interval p50/p95 was 21.63/35.46 ms and
request-to-receive p50/p95 was 35.27/51.81 ms. A captured decoded frame
visually showed legible text, distinct stripes, and the underlying desktop.
This controlled motion covered a window, not the full display, and did not
measure input-to-photon latency or long-duration thermal behavior. The
temporary window and captured image were removed. The installed Mac mini
host remains on the new H.264 configuration with its prior configuration and
app bundle backed up for rollback.

To measure authenticated input-to-decoded-image latency, the real viewer
driver gained a `watch_pixel` command. A temporary AppKit window on the Mac
mini changed its solid red or green content on each remotely sent Space key.
The driver waited for a frame requested after the input, decoded it, and
reported when a center pixel reached the expected color. Ten alternating
cycles succeeded on each media mode at 2560×1440 over the same LAN path.
For hardware H.264 at 60 fps, send-to-decoded-image latency was 69.99–129.56
ms, median 81.49 ms. For ScreenCaptureKit/Adaptive QOI at 30 fps, it was
118.44–227.29 ms, median 138.60 ms. The first cycle was slower in both modes;
the remaining nine ranged 69.99–92.18 ms for H.264 and 118.44–211.82 ms
for QOI. This includes host input handling, app redraw, capture, compression,
network delivery, and client decode; it excludes viewer display scanout and
physical monitor response. The frame-request barrier can conservatively add
queued-frame delay. The target app and captures were removed, and the Mac mini
host was restored to H.264 at 60 fps.

A longer Mac mini H.264 LAN session decoded 5,000/5,000 frames without a
disconnect at 37.33 average fps. Capture p50/p95 stayed 0.01/0.03 ms,
encoding was 21.34/22.34 ms, frame interval 24.57/40.65 ms, and
request-to-receive 40.30/62.37 ms. Sampled host resident memory remained
roughly 39–41 MiB; process CPU time rose by about 9 seconds over roughly
90 seconds of active streaming, though this is a coarse process sample.
The longer run's throughput was lower than the short run, so the benchmark
now reports both halves separately. A follow-up 2,400-frame run delivered
32.24 fps in its first half and 33.64 fps in its second, arguing against a
simple monotonic warmup or thermal slowdown in that session. It had a
52.84 ms frame-interval p95 and a 432.75 ms maximum, so tail pacing still
needs work. A 1,200-frame within-session change from 20 to 8 Mbit/s target
reduced payload from 232.55 to 93.06 kbit/frame, but half-rate throughput
changed only from 39.11 to 39.66 fps. Bitrate alone was not the limiting
factor in that run. Desktop activity was uncontrolled across these runs.

Direct Mac mini loopback with the same installed host, authenticated client
identity, H.264, and 2,400 frames delivered 56.69 fps, with stable 56.42 and
56.96 fps halves. Encode p50/p95 was 13.72/17.04 ms and request-to-receive
25.16/30.29 ms. The LAN client's comparable run delivered 32.93 fps with
nearly identical payload size per frame. Both computers used Wi-Fi; 30 ICMP
pings had 0% loss but 9.91/23.54/120.95 ms minimum/average/maximum RTT and
26.10 ms standard deviation. This isolates much of the gap to the real
Mac-to-Mac path, though it does not identify the access point or radio cause.

The original H.264 adaptation policy assumed repeated slow requests meant
bitrate reduction would improve delivery. On this LAN it cut its target from
20 Mbit/s to 0.5 Mbit/s and settled near 1 Mbit/s, while delivering about
39.91 fps. A first quality-preserving revision instead kept 20 Mbit/s but
repeatedly halved cadence, ending at a 10 fps target and only 16.16 delivered
fps. Neither response matched the evidence. The policy now makes a bounded
bitrate probe, checks whether both payload and latency improve, then makes
one cadence probe if bitrate did not help. If neither helps, it restores the
initial quality and cadence rather than repeating ineffective reductions.
On the same real LAN, a 1,200-frame run briefly tested 10 Mbit/s and 45 fps,
then restored 20 Mbit/s and 60 fps; it delivered 34.81 fps with a 51.52 ms
frame-interval p95. This preserves quality but does not solve Wi-Fi jitter or
the remaining gap to loopback performance. The installed Mac mini host binary
was not changed for this client-side policy test.

The viewer previously waited to decode and draw a received frame before
requesting its replacement, leaving a two-request H.264 pipeline partly idle.
On 2026-09-24, a 1,200-frame Wi-Fi A/B/A benchmark of requesting immediately
after validating the received frame measured 38.74, 36.12, and 43.34 fps.
The latter two runs had nearly identical payload size per frame (233 kbit in
the first half and 331 kbit in the second) and encode p50 around 21.3 ms.
Their frame-interval p95 improved from 46.65 to 33.47 ms and socket-wait p95
from 34.37 to 24.06 ms. The viewer now replenishes before decode and drawing
for normal viewing. Automation retains its previous request ordering to
preserve input-to-capture barriers. Wi-Fi conditions were not controlled,
so the throughput difference is evidence for the change, not an isolated
measure of its benefit.

The packaged early-request client also completed a 1,200-frame adaptive Wi-Fi
run at 42.40 fps with a 34.31 ms interval p95. It briefly probed 10 Mbit/s and
45 fps, then restored 20 Mbit/s and 60 fps, preserving visual quality targets.
Five subsequent authenticated 120-frame sessions all completed, at 49.27–50.91
fps and 25.26–26.65 ms interval p95. The Mac mini host retained its original
PID, remained listening, and had 38,752 KiB RSS after those sessions. These
repeated connection trials support session stability; they do not cover an
unattended host restart or long-run resource growth.

The installed Mac mini host app also returned `login_item_registered: true`
from its macOS Login Item registration command while the same host PID remained
listening. This confirms the registration call succeeded without interrupting
the active session. A logout/login or reboot recovery check is still required
to establish unattended startup; `sfltool dumpbtm` could not inspect the item
over SSH because macOS denied the interactive administrator authorization.

The packaged normal macOS viewer (`connect`, without the automation driver)
was then run against the Mac mini host. It rendered H.264 at roughly 41–54
polls/s before the host was sent SIGTERM. The viewer reported the reset,
retried during a refused-connection interval, performed a new authenticated
H.264 session after the host app was reopened, and resumed 37–52 polls/s in
the same process and window. Its target returned to 20 Mbit/s and 60 fps after
the bounded adaptation probes. The reopened host remained listening at PID
95548 with 39,472 KiB RSS after the viewer was stopped. This tests an active
host-process interruption and recovery, not boot-time Login Item activation.

A later SIGKILL of the installed Mac mini host showed a remaining unattended
failure: the main-app Login Item did not relaunch the host within five seconds.
The host was manually reopened and resumed listening at PID 95867. Apple's
Service Management model launches a registered main app at login, while a
managed launch agent can supervise its process. A candidate host bundle now
contains a `KeepAlive` LaunchAgent and registers it through `SMAppService`.
On the local Mac, registration reported enabled and `launchctl` showed the
managed job running twice after the intentionally unconfigured host exited;
`launchctl kickstart -k` also started the managed job, and unregistration
removed it. This checks supervision mechanics, not
Mac mini permissions or authenticated recovery with the candidate. The active
Mac mini host remains the prior working bundle pending a controlled cutover.

A reversible Mac mini cutover trial then installed the signed candidate at the
stable host-app path, registered its LaunchAgent, and observed status `enabled`.
The candidate did not open its listener; a direct `doctor host` invocation
reported that macOS denied display capture. The trial restored the prior app,
re-registered its Login Item, and reopened the host. A fresh authenticated
120-frame H.264 stream decoded every frame at 42.06 fps after rollback. The
temporary test identity copy and failed candidate app were removed; the verified
candidate remains staged. The remaining step is a person regranting Screen &
System Audio Recording and Accessibility to the updated host app during a
planned cutover, then testing its automatic restart and authenticated stream.

After the owner enabled macOS privacy permissions for the installed supervised
candidate, launchd reported its managed agent running, and an authenticated
180-frame H.264 connection decoded every frame. A separate `doctor host`
process launched over SSH still reported display-capture denial; the live agent
stream is stronger evidence that its process has capture permission. The owner
asked that the installed app and process not be repeatedly replaced during
regrant, so no deliberate crash/restart test was run on this installed agent.

Current Mac-to-Mac delivery varied substantially without a host change. A
1,200-frame Wi-Fi run delivered 27.54 fps with 104.29 ms frame-interval p95,
while the same host over loopback delivered 43.99 fps with 39.19 ms p95 and
nearly identical payload size in both halves. Host capture remained near
0.01 ms p50 and encode near 21 ms p50 on the LAN run. Thirty pings from the
viewer to the host averaged 62.65 ms with 172.12 ms maximum; host-to-viewer
pings averaged 77.61 ms with 220.84 ms maximum. Both active routes are Wi-Fi,
802.11ax channel 40 at 5 GHz; the Mac mini's Ethernet interface is inactive.
Signal/noise readings were -53/-93 dBm at the viewer and -36/-87 dBm at the
host. This implicates transient Wi-Fi path delay but does not identify the
radio, access point, or competing traffic as its cause.

Two within-session bitrate reversals avoided mistaking a coincident network
recovery for an encoder win. A 20→8 Mbit/s run changed half-rate delivery from
14.90 to 40.36 fps, but its first half included a 6.16-second stall. An 8→20
Mbit/s run also improved in its second half, from 23.37 to 37.88 fps. A later
30-ping sample averaged 20.15 ms with a 119.02 ms maximum. These observations
do not justify permanently reducing image quality. The agent remained running
with about 39 MiB RSS after the tests.

The `doctor host` capture check runs in its own process. On the Mac mini over
SSH it was denied by macOS privacy controls even while the installed LaunchAgent
streamed successfully, so the diagnostic error now names that process scope and
explicitly avoids treating its result as the installed agent's permission
state. A temporary ARM release binary produced the clarified error on the Mac
mini, was removed, and left the installed listener running. Full workspace
tests and strict Clippy passed for the diagnostic change.

The installed supervised Mac mini host then completed a 5,000-frame
authenticated H.264 Wi-Fi stream with no decode failure, disconnect, or host
PID change. Delivery averaged 20.88 fps and fell from 26.09 fps in the first
half to 17.41 fps in the second. Frame-interval p50/p95/max was
28.47/141.99/2838.17 ms; request-to-receive p50/p95 was 57.38/249.72 ms,
and socket-wait p50/p95 was 17.52/128.38 ms. Capture p50/p95 remained
0.01/0.03 ms and encode p50/p95 remained 21.41/22.55 ms. Payload size rose
from 277.22 to 312.42 kbit/frame between halves, which alone does not
explain the delivery decline. Host RSS was 39,808 KiB before, 40,128 KiB
during, and 41,296 KiB afterward. The agent stayed registered, running, and
listening. A post-run 30-ping sample had 0% loss and 10.12/27.45/105.36 ms
minimum/average/maximum RTT. This establishes long-session correctness and
a serious live frame-pacing gap; it does not isolate whether the worst stalls
were radio contention, access-point behavior, or another network delay.
