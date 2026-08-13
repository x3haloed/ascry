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

The `ascry-media` crate now owns `VideoEncoder` and `VideoDecoder` boundaries,
with transport-independent raw, encoded, and decoded update types. The adaptive
QOI compatibility implementation moved behind those traits; the application
only schedules capture and presents explicit full/region updates. Native
hardware codecs can therefore replace media representation without taking a
dependency on the Noise session or minifb viewer.

### Adaptation

Moonlight tracks recent and peak bandwidth in time buckets. RustDesk's
`VideoQoS` adjusts frame rate and quality from recent delay, RTT, display
activity, and encoder support. Both avoid treating one fixed bitrate as
universally correct.

Ascry's receiver-driven requests already provide hard backpressure. Future
adaptation should add recent RTT/throughput and content activity, controlling
frame cadence and codec quality independently.

### Input safety

Moonlight's input boundary explicitly handles focus gain/loss, capture state,
pointer-region locking, and releasing all keys. RustDesk separates input into a
service rather than embedding injection in video capture.

Ascry must make input a separate bidirectional protocol capability. A client
disconnect, focus loss, or revoked authorization must release every remotely
held key and button at the host.

### Platform specialization

Both projects isolate native capture, hardware decode, and input injection.
Their high-performance paths are platform-specific even when policy and wire
semantics are shared.

Ascry should not seek one lowest-common-denominator backend. Shared traits and
messages should express capabilities while macOS, Windows, X11, Wayland, and
headless implementations remain replaceable.
