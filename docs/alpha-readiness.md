# Alpha readiness

This checklist evaluates the personal-access alpha outcome. It does not claim
publication readiness, signed distribution, a security audit, headless display
synthesis, or Moonlight performance parity on every platform.

## Technical acceptance evidence

| Requirement | Evidence | Status |
| --- | --- | --- |
| Explicit authorization without a vendor account | Noise XX mutual identities, pinned host keys, named host allowlist; unauthorized and revoked identities rejected on real Linux and Windows hosts | Proven |
| Physical-console viewing | Authenticated macOS, Linux, and Windows host/viewer combinations exercised against real consoles | Proven |
| Keyboard and pointer management | Windows Notepad launched and edited; Windows viewer touch input moved the Linux pointer; focus loss and disconnect release held state | Proven |
| Routine text transfer | Protocol-v5 bounded manual clipboard paste delivered exact UTF-8 from macOS to Windows Notepad and Linux Mousepad | Proven |
| Unattended host supervision where the OS permits it | Linux systemd user host installed, enabled, upgraded, restarted, and active; Windows least-privilege interactive-logon task recovered a force-terminated host without intervention | Proven within logged-in physical-console sessions |
| Link interruption recovery | Existing macOS viewer recovered after Linux and Windows host restarts; cold-start viewer connected when the unavailable Windows host later started | Proven |
| Constrained-link adaptation | Opaque loopback throttle exercised multiplicative bitrate/cadence reduction and bounded recovery without reconnecting | Proven diagnostic policy; wider real-network tuning remains ongoing |
| Credible high-frame-rate path | AC-powered Windows DXGI/GPU conversion/Media Foundation H.264 path delivered about 55 decoded 1080p full-motion frames/s at a 2 Mbit/s target | Proven path; not yet universal parity |
| Installable/testable cross-platform builds | Per-user host/client installers and atomic upgrades exercised; locked native test, strict Clippy, and release builds pass on macOS, Debian, and Windows MSVC | Proven |
| Replaceable boundaries | Capture, input, media encode/decode, session transport, adaptation, and presentation remain separate crates/traits or application boundaries | Proven by current source structure |
| Reference-project independence | Moonlight Qt and RustDesk revisions and architectural lessons are documented; neither checkout participates in Ascry's build or repository | Proven |

## Remaining alpha release decision

The repository has no license file. Source availability alone grants no general
right to use, modify, or redistribute the project, so Ascry cannot truthfully be
called open source or free for personal use until its owner chooses and commits
an OSI-approved license.

## Post-alpha / publication work

- Signed/notarized installers and durable release artifacts.
- Credential-store integration beyond owner-only key files.
- Independent security review, session rekeying, and denial-of-service controls.
- Pre-login and monitor-free physical-console support.
- Native fast capture/encode/decode paths on macOS and Linux where hardware permits.
- Recorded-game quality testing and live-game GPU-contention measurements.
- Broader impaired-network and elevated-window acceptance coverage.
