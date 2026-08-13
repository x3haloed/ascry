# Reference architecture evidence

Ascry uses local checkouts of Moonlight Qt and RustDesk as behavioral evidence.
Their source is not part of Ascry's build or repository. Moonlight Qt is GPLv3
and RustDesk is AGPLv3, so implementation is original unless Ascry later adopts
compatible licensing and deliberately incorporates attributed code.

Reference revisions inspected on 2026-08-13:

- Moonlight Qt: `2e13ed9977bc31c73caf8428f08f58d793313ece`
- RustDesk: `d829d1410a49123fcf4209496a4788f4cc02eec5`

## Durable lessons

### Media pipeline boundaries

Moonlight's `IVideoDecoder` keeps decode submission, hardware capability,
colorspace, window changes, and main-thread rendering distinct. Its video
statistics distinguish receive, decode, pacing, and render time. RustDesk's
`scrap` library similarly separates platform capture from common codecs and
hardware-codec selection.

Ascry should preserve independent capture, representation, transport, decode,
and presentation boundaries. End-to-end latency alone is insufficient for
diagnosis; each boundary must expose timing and drop data.

Capture is a long-lived `CaptureSource`, not a per-frame free function. The
host opens one source after authentication and media negotiation and retains
its native connection, device, and surfaces for the session. One-shot capture
and benchmark commands use the same source abstraction. This lifetime is
required by Desktop Duplication and ScreenCaptureKit and also avoids repeatedly
opening X11 connections or recreating GDI objects in compatibility backends.

The `ascry-media` crate now owns `VideoEncoder` and `VideoDecoder` boundaries,
with transport-independent raw, encoded, and decoded update types. The adaptive
QOI compatibility implementation moved behind those traits; the application
only schedules capture and presents explicit full/region updates. Native
hardware codecs can therefore replace media representation without taking a
dependency on the Noise session or minifb viewer.

Every authenticated protocol-v4 session begins with a receiver media offer
and a host selection. The offer bounds resolution and cadence and independently
advertises adaptive QOI, H.264, HEVC, and AV1 families. The host must select
inside those bounds before it may accept frame or input traffic; invalid mode
bits, limits, repeated negotiation, and reserved fields are rejected. Adaptive
QOI and H.264 are implemented and advertised today; HEVC and AV1 retain stable
family IDs for future negotiated additions rather than flags inferred from a
platform or incompatible replacements of the desktop fallback.

### Windows compatibility path

The Windows compatibility fallback uses the documented GDI desktop-capture path:
`BitBlt` copies the virtual desktop, including layered windows via `CAPTUREBLT`,
into a top-down 32-bit DIB. This is an intentionally broad compatibility
fallback analogous to X11 `GetImage`.

The preferred Windows source now uses DXGI Desktop Duplication with a retained
D3D11 device, duplication session, and staging texture; GDI is selected
automatically when initialization is unavailable. After the initial frame,
acquisition is nonblocking so an unchanged desktop reuses the latest pixels
instead of spending most of a frame interval waiting for a new compositor
update. The compatibility media representation reads the texture back, converts
BGRA to owned RGB, and clones unchanged frames. The Windows H.264 source instead
keeps capture, color conversion, and encoding on the retained D3D11 device.

Each Windows video-worker session holds a thread-scoped
[`ES_DISPLAY_REQUIRED`](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-setthreadexecutionstate)
execution-state request. This wakes and retains the physical display while an
authorized viewer needs Desktop Duplication, then clears the request when that
session ends. It does not alter the owner's global power plan or request away
mode/system wakefulness. The client-side `remote-capture` diagnostic applies
up to two seconds of full and incremental updates because the display and DWM
can redraw after the first stale black surface.

Windows hardware encoders are discovered through `MFTEnumEx` with an NV12 input,
H.264 output, and `MFT_ENUM_FLAG_HARDWARE`. A candidate is suitable for the
zero-copy direction only when its transform reports `MF_SA_D3D11_AWARE`; Ascry
must then associate the capture device through `IMFDXGIDeviceManager`. This is a
runtime capability decision rather than an AMD-specific compile-time dependency.
The approach follows Microsoft's [hardware MFT enumeration](https://learn.microsoft.com/en-us/windows/win32/api/mfapi/nf-mfapi-mftenumex),
[D3D11-aware transform](https://learn.microsoft.com/en-us/windows/win32/medfound/direct3d-aware-mfts),
and [DXGI device manager](https://learn.microsoft.com/en-us/windows/win32/api/mfobjects/nn-mfobjects-imfdxgidevicemanager)
contracts.

The production Windows H.264 backend owns capture, D3D11 video processing, a
rotating NV12 surface pool, and the Media Foundation transform behind the same
host-video-source boundary used by CPU codecs. Authenticated transport sees
only `EncodedUpdate`; it has no D3D11 or Media Foundation dependency. Fresh
sessions are primed to an Annex-B SPS/PPS/IDR random-access point because vendor
MFT activations can otherwise begin with a non-IDR access unit. The output uses
Baseline profile for compatibility with Ascry's portable OpenH264 decoder. The
GOP and forced-keyframe properties use Microsoft's documented `VT_UI4`
contract, and each activation is explicitly shut down when its session ends.

The executable hardware benchmark exercises the complete asynchronous contract:
unlock, device-manager association, full media types, begin/start notifications,
need-input/have-output events, a four-surface in-flight ceiling, timestamps, and
drain completion. NV12 textures are initialized with explicit planar pitch data
at creation time; the AMD driver terminated 1080p `UpdateSubresource` uploads,
while `D3D11_SUBRESOURCE_DATA` was stable. That probe established the contract
later used by the production GPU color-conversion and capture-surface path.

Desktop Duplication is session-scoped on the Windows test system. A probe
launched through OpenSSH under the same owner account returns
`DXGI_ERROR_NOT_CURRENTLY_AVAILABLE`; stopping the interactive Ascry task does
not change that result. The interactive-logon scheduled task can acquire and
stream the same console. Consequently, live native-capture verification belongs
inside the installed interactive host, while SSH remains suitable for builds,
configuration, logs, and session-independent codec probes.

Input uses `SendInput` with USB HID usages mapped to Set 1 scan codes and
normalized virtual-desktop pointer coordinates. Microsoft documents that
`SendInput` is constrained by User Interface Privilege Isolation, so an
ordinary Ascry host cannot inject into applications running at a higher
integrity level. See [Microsoft's GDI capture example](https://learn.microsoft.com/en-us/windows/win32/gdi/capturing-an-image)
and [`SendInput` reference](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-sendinput).

### Adaptation

Moonlight tracks recent and peak bandwidth in time buckets. RustDesk's
`VideoQoS` adjusts frame rate and quality from recent delay, RTT, display
activity, and encoder support. Both avoid treating one fixed bitrate as
universally correct.

Ascry's receiver-driven requests provide hard backpressure. The
`ascry-adaptation` crate turns observed request-to-render time, changed content,
and payload presence into bounded cadence and bitrate targets. Every protocol-v4
frame request carries a validated 2–240 fps ceiling and 250–100,000 kbit/s
target; the host applies its own cadence and 20,000 kbit/s ceilings. Sustained
slow changed frames reduce both targets multiplicatively to 2 fps/500 kbit/s
floors, while responsive delivery recovers them additively. For video, confirmed
congestion lowers bitrate before cadence unless delay is severe; recovery raises
bitrate before cadence. After any target change, one bounded request window is
excluded so already-queued frames from the old setting cannot cause a cascade.
Thresholds are relative to the requested frame interval rather than fixed
millisecond floors. This depends on neither transport nor codecs. Adaptive QOI
ignores the video bitrate. Hardware H.264 updates its running rate control,
while the software fallback recreates an encoder and emits a new random-access
stream.

Request depth is codec-sensitive. Adaptive QOI permits exactly one outstanding
frame, preserving minimum latency and memory on constrained links. H.264 permits
two: while the host produces the already-queued frame, the client can decode and
present the prior inter-frame. The interactive viewer sends input before it
replenishes this bounded window, so control does not sit behind an avoidable new
request. Adaptation divides request age by the bounded depth to recover per-frame
service latency and ignores the initial window fill; otherwise intentional
queueing and H.264 keyframe priming look like a congested link. Measurements show
the window removes a real stop-and-wait ceiling, but also show that deeper queues
would trade input latency for headline frame rate.

The authenticated Noise transport now becomes a sole ordered sender and sole
ordered receiver after media negotiation. Each direction retains its own
monotonic nonce and cloned TCP handle around one shared stateless transport key
set. The receive loop validates and applies input while a bounded worker owns
capture and encode; the worker remains the only application-message sender.
This makes media production and control consumption concurrent without a
second port or security authority. A live Windows diagnostic observed the real
pointer while two H.264 requests were still in flight. The next throughput
boundary is client decode/presentation and response transmission, not host
control dispatch.

### Session recovery

Routine connection recovery belongs outside a single authenticated media
session. Each attempt performs a fresh Noise handshake and verifies the pinned
host identity; reconnect never resumes cipher state or weakens authorization.
TCP reads and writes use a bounded liveness deadline, while a profile supplies
the total outage window. Rendering one authenticated frame resets that window.
An orderly window close is represented separately and exits without retrying.

### Input safety

Moonlight's input boundary explicitly handles focus gain/loss, capture state,
pointer-region locking, and releasing all keys. RustDesk separates input into a
service rather than embedding injection in video capture.

Ascry must make input a separate bidirectional protocol capability. A client
disconnect, focus loss, or revoked authorization must release every remotely
held key and button at the host.

The protocol now makes intentional session termination explicit. A viewer sends
`ReleaseAll` and then a fixed-size authenticated disconnect message; the host
releases once more and returns a clean session result. Transport EOF remains an
error signal, preserving the ability to diagnose crashes and link failures
without coupling that policy to the Noise channel implementation.

### Platform specialization

Both projects isolate native capture, hardware decode, and input injection.
Their high-performance paths are platform-specific even when policy and wire
semantics are shared.

Ascry should not seek one lowest-common-denominator backend. Shared traits and
messages should express capabilities while macOS, Windows, X11, Wayland, and
headless implementations remain replaceable.

The current alpha presenter likewise owns its window independently of any one
transport attempt or remote framebuffer size. It can expose connection state
before a session exists, retain user-selected sizing across frame and session
changes, and hand decoded pixels to the minifb implementation. A future native
UI can replace that presenter without changing authentication, transport,
codec, capture, or input authorities.
